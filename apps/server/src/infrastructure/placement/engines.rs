//! The primary stores each app's permanent engine key and file store.
//! Labels only select candidates for new installs. The Apps layer opens
//! the configured pools and guards access to an installation's data.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, ensure};
use sha2::{Digest, Sha256};
use sqlx::{Any, Transaction};

use super::{Config, Runtime};
use crate::api::{ApiError, placeholders};
use crate::config::storage::postgres;
use crate::secret::Secret;

const MAX_ENGINES: usize = 64;
const PRIMARY: &str = "primary";
const SQL: &str = "sql";

#[derive(Clone, Debug)]
struct Target {
    label: Option<String>,
    /// None uses the primary, including legacy named primary engines.
    url: Option<Secret>,
}

/// Several keys can share one label. Unlabelled shards are eligible only
/// when the place has no label requirement.
/// Sorting by key makes ties independent of the order in the environment.
#[derive(Clone, Debug)]
pub(crate) struct Engines {
    targets: Arc<BTreeMap<String, Target>>,
    partitions: u32,
}

impl Default for Engines {
    fn default() -> Self {
        let primary = Target {
            label: Some(PRIMARY.into()),
            url: None,
        };
        Self {
            targets: Arc::new(BTreeMap::from([(SQL.into(), primary)])),
            partitions: 0,
        }
    }
}

impl Config {
    pub(crate) fn with_engines(mut self, raw: Option<&str>) -> anyhow::Result<Self> {
        self.engines.targets = Engines::parse(raw)?.targets;
        Ok(self)
    }

    /// The APPS_PARTITIONS choice is validated by the settings registry.
    pub(crate) fn with_app_partitions(mut self, n: u32) -> Self {
        self.engines.partitions = n;
        self
    }

    pub(crate) fn with_app_tls(mut self, remote: bool, ca: Option<&str>) -> anyhow::Result<Self> {
        for target in Arc::make_mut(&mut self.engines.targets).values_mut() {
            let Some(url) = &mut target.url else {
                continue;
            };
            if url.expose().starts_with("sqlite:") {
                ensure!(!remote, "RCHAT_REMOTE needs Postgres app databases");
            } else {
                let checked = postgres(url.expose(), "APPS_DATABASE_URL", ca, remote)?;
                *url = Secret::new(checked.to_string());
            }
        }
        Ok(self)
    }
}

impl Runtime {
    pub(crate) fn app_engines(&self) -> Engines {
        self.view
            .read()
            .unwrap()
            .config
            .as_ref()
            .map(|c| c.engines.clone())
            .unwrap_or_default()
    }
}

/// Persist both values in the new installation before committing. An existing
/// app always uses its saved values, including a null (default) file store.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub(crate) engine: String,
    pub(crate) store: Option<String>,
}

fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn validate_label(label: Option<&str>) -> Result<(), ApiError> {
    if label.is_some_and(|name| !valid_name(name)) {
        return Err(ApiError::invalid(
            "Use 1 to 32 lowercase letters, digits or dashes for the app engine label.",
            "apps_db",
        ));
    }
    Ok(())
}

/// Keep a separate namespace for physical stores. Only the location enters
/// the identifier, so changing a label, login, or TLS options preserves it.
fn physical(address: &str) -> anyhow::Result<(String, Secret)> {
    let mut identity = Sha256::new();
    let url = if address.starts_with("postgres://") || address.starts_with("postgresql://") {
        let url = postgres(address, "APPS_DATABASE_URL", None, false)?;
        let host = url
            .host_str()
            .context("APPS_DATABASE_URL needs a Postgres host")?;
        ensure!(
            url.path()
                .strip_prefix('/')
                .is_some_and(|db| !db.is_empty() && !db.contains('/'))
                && url.fragment().is_none(),
            "APPS_DATABASE_URL needs an explicit Postgres database name"
        );
        // Neither connection options nor query overrides may redirect a
        // checkout to a different database or schema under the same key.
        ensure!(
            !url.query_pairs().any(|(key, _)| {
                let key = key.to_ascii_lowercase();
                matches!(
                    key.as_str(),
                    "host"
                        | "hostaddr"
                        | "port"
                        | "dbname"
                        | "database"
                        | "service"
                        | "options"
                        | "search_path"
                        | "schema"
                        | "currentschema"
                ) || key.starts_with("options[")
            }),
            "APPS_DATABASE_URL cannot override a Postgres destination in the query"
        );
        identity.update(b"postgres\0");
        identity.update(host.to_ascii_lowercase().as_bytes());
        identity.update([0]);
        identity.update(url.port().unwrap_or(5432).to_be_bytes());
        identity.update(url.path().as_bytes());
        url.to_string()
    } else {
        let url = if address.starts_with("sqlite:") {
            address.to_owned()
        } else {
            ensure!(
                !address.is_empty() && !address.contains([':', '=', '?', '#', '@']),
                "APPS_DATABASE_URL expects a SQLite file or Postgres URL"
            );
            format!("sqlite://{address}?mode=rwc")
        };
        let file = crate::db::sqlite_file(Some(&url))
            .filter(|file| file.file_name().is_some())
            .context("APPS_DATABASE_URL needs a persistent SQLite file")?;
        identity.update(b"sqlite\0");
        identity.update(file.as_os_str().as_encoded_bytes());
        url
    };
    let key = format!("sql:db:{}", hex::encode(identity.finalize()));
    Ok((key, Secret::new(url)))
}

fn entry(raw: &str) -> anyhow::Result<(String, Target)> {
    ensure!(
        !raw.chars().any(char::is_control),
        "APPS_DATABASE_URL contains an invalid entry"
    );
    // An unlabelled URI may itself contain '=' in credentials or a query.
    let (label, address) = match raw.split_once('=') {
        Some((label, address)) if valid_name(label) => (Some(label), address),
        _ => (None, raw),
    };
    if address == PRIMARY || address.starts_with("primary:") {
        let name = address.strip_prefix("primary:").or(label);
        ensure!(
            name.is_none_or(valid_name),
            "APPS_DATABASE_URL contains an invalid primary name"
        );
        let key = name.map_or_else(|| SQL.to_owned(), |n| format!("sql:{n}"));
        return Ok((
            key,
            Target {
                label: Some(label.unwrap_or(PRIMARY).to_owned()),
                url: None,
            },
        ));
    }
    let (key, url) = physical(address)?;
    Ok((
        key,
        Target {
            label: label.map(str::to_owned),
            url: Some(url),
        },
    ))
}

impl Engines {
    /// `APPS_DATABASE_URL` lists comma-separated `[label=]destination` entries.
    /// A destination is a Postgres URL, SQLite file or `primary[:name]`.
    /// Never include the input in diagnostics.
    pub(crate) fn parse(raw: Option<&str>) -> anyhow::Result<Self> {
        let Some(raw) = raw else {
            return Ok(Self::default());
        };
        let mut targets = BTreeMap::new();
        for raw in raw.split(',').map(str::trim) {
            ensure!(
                targets.len() < MAX_ENGINES,
                "APPS_DATABASE_URL accepts at most {MAX_ENGINES} engines."
            );
            let (key, target) = entry(raw)?;
            ensure!(
                targets.insert(key, target).is_none(),
                "APPS_DATABASE_URL must name each app engine only once."
            );
        }
        Ok(Self {
            targets: Arc::new(targets),
            partitions: 0,
        })
    }

    /// For pool initialization only. Keep these connection strings out of
    /// copy announcements, operator responses and database error messages.
    pub(crate) fn external(&self) -> impl Iterator<Item = (&str, &str)> {
        self.targets.iter().filter_map(|(key, target)| {
            let url = target.url.as_ref()?;
            Some((key.as_str(), url.expose().as_str()))
        })
    }

    pub(crate) fn partitions(&self) -> u32 {
        self.partitions
    }

    pub(crate) fn labels(&self) -> Vec<String> {
        let mut labels: Vec<_> = self
            .targets
            .values()
            .filter_map(|t| t.label.clone())
            .collect();
        labels.sort_unstable();
        labels.dedup();
        labels
    }

    /// Group edits and startup validate against this copy's configured set.
    pub(crate) fn validate(&self, label: Option<&str>) -> Result<(), ApiError> {
        validate_label(label)?;
        if let Some(label) = label
            && !self
                .targets
                .values()
                .any(|t| t.label.as_deref() == Some(label))
        {
            return Err(ApiError::invalid(
                "This copy has no app engine with that label.",
                "apps_db",
            ));
        }
        Ok(())
    }

    /// Check the persisted key on access. A label is only a choice for new
    /// installations. Removing a name must never redirect an existing app.
    pub(crate) fn require(&self, engine: &str) -> Result<(), ApiError> {
        if engine == SQL || self.targets.contains_key(engine) {
            Ok(())
        } else {
            Err(unavailable())
        }
    }

    /// The installer has already authorized the member and locked the place.
    /// Read its current policy on the writer, even on a stale gateway.
    pub(crate) async fn allocate(
        &self,
        tx: &mut Transaction<'_, Any>,
        server: Option<&str>,
    ) -> Result<Allocation, ApiError> {
        // Unrestricted installs can compete with any label. Serialize the
        // decision through INSERT and commit across copies. Use a separate
        // lock from placement_revision, which moves take before the server
        // lock. SQLite already reserved its writer in begin_write.
        if self.targets.len() > 1 && tx.backend_name() == "PostgreSQL" {
            sqlx::query(
                "SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended('app-engine-allocation', 0))",
            )
            .execute(&mut **tx)
            .await?;
        }
        let (label, store): (Option<String>, Option<String>) = match server {
            Some(server) => sqlx::query_as(
                "SELECT g.apps_db,g.store FROM placement_servers s
                 JOIN placement_groups g ON g.key=s.group_key WHERE s.server=$1",
            )
            .bind(server)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default(),
            None => (None, None),
        };
        let candidates: Vec<_> = self
            .targets
            .iter()
            .filter(|(_, target)| label.is_none() || label == target.label)
            .map(|(key, _)| key.as_str())
            .collect();
        let engine = match candidates.as_slice() {
            [] => return Err(unavailable()),
            [only] => *only,
            _ => {
                // Paused and recoverable apps occupy space until purged.
                let sql = format!(
                    "SELECT engine,COUNT(*) FROM installed_apps WHERE engine IN ({}) GROUP BY engine",
                    placeholders(1, candidates.len())
                );
                let mut query = sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(sql));
                for &key in &candidates {
                    query = query.bind(key);
                }
                let counts: BTreeMap<_, _> =
                    query.fetch_all(&mut **tx).await?.into_iter().collect();
                candidates
                    .into_iter()
                    .min_by_key(|key| counts.get(*key).copied().unwrap_or(0))
                    .ok_or_else(unavailable)?
            }
        };
        Ok(Allocation {
            engine: engine.to_owned(),
            store,
        })
    }
}

fn unavailable() -> ApiError {
    ApiError::unavailable("The app storage engine is unavailable on this copy.", None)
}

#[cfg(test)]
mod physical_tests {
    use super::*;

    fn config(raw: &str) -> Config {
        Config::parse("", false, None)
            .unwrap()
            .with_engines(Some(raw))
            .unwrap()
    }

    #[tokio::test]
    async fn repeated_labels_balance_physical_keys_without_opening_a_shard() {
        use sqlx::{AnyConnection, Connection};
        sqlx::any::install_default_drivers();
        let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
        for sql in [
            "CREATE VIEW placement_servers AS SELECT 'club' AS server,'g' AS group_key",
            "CREATE VIEW placement_groups AS SELECT 'g' AS key,'eu' AS apps_db,'archive' AS store",
            "CREATE TABLE installed_apps(engine TEXT NOT NULL)",
        ] {
            sqlx::query(sql).execute(&mut conn).await.unwrap();
        }
        let engines = config("eu=postgres://db.internal/work,primary,eu=/private/a.db").engines;
        let mut tx = conn.begin().await.unwrap();
        for (key, _) in engines.external() {
            let route = engines.allocate(&mut tx, Some("club")).await.unwrap();
            assert_eq!(route.engine, key);
            assert_eq!(route.store.as_deref(), Some("archive"));
            sqlx::query("INSERT INTO installed_apps(engine) VALUES($1)")
                .bind(route.engine)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let dm = engines.allocate(&mut tx, None).await.unwrap();
        assert_eq!(dm.engine, "sql");
        assert_eq!(dm.store, None);
    }

    #[test]
    fn locations_survive_credential_rotation_reordering_and_label_changes() {
        let before = config(
            "eu=postgres://alice:sensitive@db.internal/work?sslmode=require,eu=/private/a.db,primary",
        );
        let after = config(
            "primary,west=sqlite:///private/a.db?mode=rwc,west=postgresql://bob:p%40ss@db.internal:5432/work?sslmode=verify-full",
        );
        let keys = |c: &Config| {
            c.engines
                .external()
                .map(|(key, _)| key.to_owned())
                .collect::<Vec<_>>()
        };
        let ids = keys(&before);
        assert_eq!(ids.len(), 2);
        // A previously persisted PostgreSQL assignment must remain reachable
        // when the parser or config representation changes.
        before
            .engines
            .require("sql:db:e64157b48b567ebf80c0f8f7a04fd6e20942c0a372e53a54618025a05a282a18")
            .unwrap();
        assert_eq!(ids, keys(&after));
        assert_eq!(before.engines.labels(), ["eu", "primary"]);
        assert_eq!(after.engines.labels(), ["primary", "west"]);
        let changed = config("eu=postgres://db.internal/other,eu=/private/b.db");
        for id in ids {
            assert!(id.starts_with("sql:db:"));
            after.engines.require(&id).unwrap();
            assert!(changed.engines.require(&id).is_err());
            assert!(Engines::default().require(&id).is_err());
        }
        let debug = format!("{before:?}");
        for value in ["db.internal", "alice", "sensitive", "private", "sslmode"] {
            assert!(!debug.contains(value));
        }
        assert!(before.engines.require("sql:eu").is_err());
        assert_eq!(Engines::default().external().count(), 0);
    }

    #[test]
    fn unlabelled_urls_keep_their_queries_and_use_the_instance_tls_policy() {
        let remote = config("postgres://alice:p=ss@db.internal/work?sslmode=require")
            .with_app_tls(true, None)
            .unwrap();
        assert!(remote.engines.labels().is_empty());
        let (_, url) = remote.engines.external().next().unwrap();
        assert!(url.ends_with("/work?sslmode=require"));
        assert!(
            config("sqlite:///private/a.db")
                .with_app_tls(true, None)
                .is_err()
        );
        let insecure = config("east=postgres://db.internal/work");
        assert!(insecure.clone().with_app_tls(true, None).is_err());
        let secure = insecure
            .with_app_tls(true, Some("/private/root.pem"))
            .unwrap();
        let (_, url) = secure.engines.external().next().unwrap();
        assert!(url.contains("sslmode=verify-full") && url.contains("sslrootcert="));
        assert!(!format!("{secure:?}").contains("root.pem"));
    }

    #[test]
    fn reject_ambiguous_or_ephemeral_databases_without_printing_urls() {
        for raw in [
            "a=postgres://user:private@db.internal/work,b=postgresql://db.internal:5432/work",
            "a=/private/file.db,b=sqlite:///private/file.db?mode=rwc",
            "a=postgres://user:private@db.internal/",
            "postgres://user:private@db.internal/work?host=other",
            "postgres://user:private@db.internal/work?options=-csearch_path%3Dother",
            "postgres://user:private@db.internal/work?options%5Bsearch_path%5D=other",
            "postgres://user:private@db.internal/work?search_path=other",
            "a=postgres://user:private@db.internal/work?sslmode=no-such-mode",
            "a=sqlite::memory:",
            "a=sqlite:///private/file.db?mode=memory",
            "a=mysql://user:private@db.internal/work",
        ] {
            let error = Engines::parse(Some(raw)).unwrap_err();
            let detail = format!("{error:#}");
            assert!(detail.contains("APPS_DATABASE_URL"));
            assert!(!detail.contains("private") && !detail.contains("db.internal"));
        }
    }

    #[test]
    fn only_the_five_partition_choices_reach_the_pool_opener() {
        use rchat_settings::{Env, items::APPS_PARTITIONS};
        let parse = |raw: &str| Env::new(&|_| Some(raw.to_owned())).choice(&APPS_PARTITIONS);
        assert_eq!(Engines::default().partitions(), 0);
        for n in [0, 8, 16, 32, 64] {
            let value = parse(&n.to_string()).unwrap().parse::<u32>().unwrap();
            let settings = config("a=postgres://db/work").with_app_partitions(value);
            assert_eq!(settings.engines.partitions(), n);
        }
        for raw in ["-1", "1", "4", "7", "128", "anything"] {
            assert!(parse(raw).is_err());
        }
    }
}
