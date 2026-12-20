//! `server db ...`: commands on the instance's database.

use std::path::{Path, PathBuf};

use clap::Subcommand;

use crate::config::AppConfig;
use crate::crypt::ring::Ring;
use crate::db::{Db, DbOptions};

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum DbCommand {
    /// Apply database migrations without starting a server or changing site settings.
    Migrate {
        /// List pending changes without writing. Exit with status 3 when changes are pending.
        #[arg(long)]
        check: bool,
    },
    /// Show the stored and built schema versions, database size and pending indexes.
    Status,
    /// Copy the stopped instance to an empty database on the other backend.
    Move {
        /// A Postgres URL or SQLite file.
        #[arg(long)]
        to: String,
    },
    /// Rewrite the SQLite database so the pages deleted or rewritten text left behind are gone
    /// from the file. Stop the server first. Postgres: run VACUUM FULL (or pg_repack) instead.
    Compact,
    /// Write an encrypted backup of the SQLite database to PATH, for age recipients
    /// (--recipient or BACKUP_RECIPIENTS). The root keys are left out unless --with-keys.
    /// Postgres: use pg_dump.
    Backup {
        path: PathBuf,
        /// An age X25519 recipient (age1...); give it more than once for several.
        #[arg(long = "recipient")]
        recipients: Vec<String>,
        /// Put the root keys inside the encrypted backup too.
        #[arg(long)]
        with_keys: bool,
    },
    /// Check a backup: that it is one, and with --identity that it opens and every file matches
    /// its manifest.
    Verify {
        path: PathBuf,
        /// An age identity file (AGE-SECRET-KEY-1...).
        #[arg(long)]
        identity: Option<PathBuf>,
    },
    /// Restore a backup into the folder --to: the database, and the root keys when it holds
    /// them. It checks that every key the data needs is at hand.
    Restore {
        path: PathBuf,
        /// An age identity file (AGE-SECRET-KEY-1...).
        #[arg(long)]
        identity: PathBuf,
        /// A folder to write into; files there are never written over.
        #[arg(long)]
        to: PathBuf,
    },
}

pub async fn run(config: &AppConfig, command: DbCommand) -> anyhow::Result<String> {
    Ok(execute(config, command).await?.0)
}

pub(crate) async fn snapshot<T>(
    config: &AppConfig,
    read: impl AsyncFnOnce(&mut sqlx::AnyConnection, bool) -> anyhow::Result<T>,
) -> anyhow::Result<Option<T>> {
    use sqlx::Connection;
    let Some((mut conn, sqlite)) = super::pool::read_only(config.database_url()).await? else {
        return Ok(None);
    };
    let mut tx = conn.begin().await?;
    if !sqlite {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
    }
    let result = read(&mut tx, sqlite).await;
    tx.rollback().await?;
    conn.close().await?;
    result.map(Some)
}

async fn inspect(config: &AppConfig, check: bool) -> anyhow::Result<(String, u8)> {
    use super::migrate::plan::Plan;
    let (plan, backend, size) = snapshot(config, async |conn, sqlite| {
        let plan = Plan::read(conn, sqlite).await?;
        let (backend, size) = if sqlite {
            let file = super::sqlite_file(config.database_url())
                .ok_or_else(|| anyhow::anyhow!("Expected a SQLite file"))?;
            ("SQLite connected", i64::try_from(file.metadata()?.len())?)
        } else {
            let bytes: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
                .fetch_one(&mut *conn)
                .await?;
            ("PostgreSQL connected", bytes)
        };
        Ok((plan, backend, size))
    })
    .await?
    .unwrap_or_else(|| (Plan::empty_sqlite(), "SQLite file absent", 0));
    let (mut text, pending) = plan.report(backend, size);
    if check {
        plan.compatible()?;
    } else if let Err(error) = plan.compatible() {
        text.push_str(&format!("\nIncompatible: {error}"));
    }
    let code = if check && pending { 3 } else { 0 };
    Ok((text, code))
}

pub async fn execute(config: &AppConfig, command: DbCommand) -> anyhow::Result<(String, u8)> {
    let message = match command {
        DbCommand::Migrate { check: true } => return inspect(config, true).await,
        DbCommand::Status => return inspect(config, false).await,
        DbCommand::Migrate { check: false } => {
            with_db(config, Keys::Load, async |db| {
                super::build_online(db, &config.limits).await?;
                Ok(format!(
                    "Database schema {} is ready.",
                    super::SCHEMA_VERSION
                ))
            })
            .await
        }
        DbCommand::Move { to } => super::transfer::run(config, &to).await,
        DbCommand::Compact => compact(config).await,
        DbCommand::Backup {
            path,
            recipients,
            with_keys,
        } => backed_up(config, &path, &recipients, with_keys).await,
        DbCommand::Verify { path, identity } => verified(&path, identity.as_deref()),
        DbCommand::Restore { path, identity, to } => restored(config, &path, &identity, &to),
    }?;
    Ok((message, 0))
}

/// Commands which inspect key status or reclaim free pages must also work when
/// the decryption key is missing. Everything else opens the configured key ring.
pub(crate) enum Keys {
    Load,
    Skip,
}

/// Command-line tools never apply the server's environment as a change to the stored
/// controls. Always release per-database caches and the pool, including on command errors.
pub(crate) async fn with_db<T>(
    config: &AppConfig,
    keys: Keys,
    action: impl AsyncFnOnce(&Db) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let url = config.database_url();
    let ring = match keys {
        Keys::Load => Some(std::sync::Arc::new(Ring::load(&config.encryption, url)?)),
        Keys::Skip => None,
    };
    let opts = DbOptions {
        controls: None,
        ring,
        ..config.db_options()
    };
    let db = super::open_with(url, &opts).await?;
    let result = action(&db).await;
    super::close(&db).await;
    result
}

fn read(path: &Path, what: &str) -> anyhow::Result<String> {
    std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("the {what} {} can't be read: {e}", path.display()))
}

async fn backed_up(
    config: &AppConfig,
    path: &Path,
    given: &[String],
    with_keys: bool,
) -> anyhow::Result<String> {
    let Some(file) = crate::db::sqlite_file(config.database_url()) else {
        anyhow::bail!(
            "db backup works on a SQLite database file. On Postgres use pg_dump: what the database stores encrypted stays encrypted in its dump"
        );
    };
    let named = match given.is_empty() {
        true => config.backup_recipients.to_vec(),
        false => given.to_vec(),
    };
    let recipients = super::backup::recipients(&named)?;
    let keys = match with_keys {
        true => {
            let ring = Ring::load(&config.encryption, config.database_url())?;
            let why = match ring.kms_only() {
                true => "--with-keys: the key service holds the root key, so no key can go inside",
                false => "--with-keys: no root key is set here",
            };
            Some(ring.export().ok_or_else(|| anyhow::anyhow!(why))?)
        }
        false => None,
    };
    let made = super::backup::backup(
        &file,
        path,
        &recipients,
        keys.as_deref().map(|k| k.as_str()),
    )
    .await?;
    let inside: Vec<String> = match &keys {
        Some(text) => crate::crypt::parse_keys(text)
            .map_err(|e| anyhow::anyhow!("the root keys can't be read: {e}"))?
            .into_iter()
            .map(|k| k.id)
            .collect(),
        None => Vec::new(),
    };
    let keep: Vec<&str> = made
        .sealed
        .key_ids
        .iter()
        .map(String::as_str)
        .filter(|id| *id != crate::crypt::ring::DATABASE_KEK && !inside.iter().any(|k| k == id))
        .collect();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut said = format!(
        "Wrote {}: {size} bytes, encrypted to {}.",
        path.display(),
        match recipients.len() {
            1 => "1 recipient".to_owned(),
            n => format!("{n} recipients"),
        }
    );
    if !inside.is_empty() {
        said.push_str(&format!(" Root keys inside: {}.", inside.join(", ")));
    }
    if !keep.is_empty() {
        said.push_str(&format!(
            " Keep these root keys to restore it: {}.",
            keep.join(", ")
        ));
    }
    Ok(said)
}

fn verified(path: &Path, identity: Option<&Path>) -> anyhow::Result<String> {
    let Some(identity) = identity else {
        super::backup::is_age(path)?;
        return Ok(format!(
            "{} is an age-encrypted file. Add --identity to check that it is a backup and what it holds.",
            path.display()
        ));
    };
    let identities = super::backup::identities(&read(identity, "identity file")?)?;
    let manifest = super::backup::open(path, &identities, None, &[])?;
    let keys = match manifest.files.iter().any(|f| f.path == super::backup::KEYS) {
        true => ", with the root keys",
        false => "",
    };
    let made = time::OffsetDateTime::from_unix_timestamp(manifest.created_at)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(|| manifest.created_at.to_string());
    Ok(format!(
        "{} opens and every file matches its manifest: made {made}, schema {}{keys}.",
        path.display(),
        manifest.schema_version
    ))
}

fn restored(config: &AppConfig, path: &Path, identity: &Path, to: &Path) -> anyhow::Result<String> {
    let identities = super::backup::identities(&read(identity, "identity file")?)?;
    std::fs::create_dir_all(to)
        .map_err(|e| anyhow::anyhow!("{} can't be made: {e}", to.display()))?;
    let database = to.join(super::backup::DATABASE);
    let held = Ring::load(&config.encryption, database.to_str())?.held_ids();
    let manifest = super::backup::open(path, &identities, Some(to), &held)?;
    let names: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    Ok(format!(
        "Restored {} into {}. Start the server with DATABASE_URL={}.",
        names.join(" and "),
        to.display(),
        database.display()
    ))
}

async fn compact(config: &AppConfig) -> anyhow::Result<String> {
    let Some(file) = crate::db::sqlite_file(config.database_url()) else {
        anyhow::bail!(
            "db compact works on SQLite. On Postgres run VACUUM FULL (or pg_repack) on the database instead"
        );
    };
    let size = |path: &std::path::Path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let before = size(&file);
    with_db(config, Keys::Skip, async |db| {
        for statement in [
            "PRAGMA wal_checkpoint(TRUNCATE)",
            "VACUUM",
            "PRAGMA wal_checkpoint(TRUNCATE)",
        ] {
            sqlx::query(statement).execute(db).await?;
        }
        Ok(())
    })
    .await?;
    Ok(format!(
        "Compacted {}: {} bytes before, {} now.",
        file.display(),
        before,
        size(&file)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `body` on a fresh SQLite file and, when `TEST_POSTGRES_URL` is set, on a fresh
    /// Postgres database.
    async fn on_each_database(tag: &str, body: impl AsyncFn(AppConfig)) {
        let config = |url: &str| {
            AppConfig::from_map(&[
                ("DATABASE_URL", url),
                ("INSTANCE_NAME", "From the environment"),
            ])
            .unwrap()
        };
        let path = crate::db::temp_db_path(tag);
        body(config(path.to_str().unwrap())).await;
        if let Some(pg) = crate::api::test_util::pg_temp(tag).await {
            body(config(&pg.url)).await;
        }
    }

    async fn stored(config: &AppConfig) -> Option<i64> {
        crate::db::stored_schema_version(config.database_url())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn schema_checks_read_the_same_plan_without_applying_it() {
        on_each_database("migrate_check", async |config| {
            let check = || execute(&config, DbCommand::Migrate { check: true });
            let (empty, code) = check().await.unwrap();
            assert_eq!(code, 3);
            assert!(empty.contains("Create table users"), "{empty}");
            assert!(empty.contains("Install database triggers"));
            assert!(empty.contains("Seed instance_id"));
            assert_eq!(stored(&config).await, None);
            if let Some(file) = crate::db::sqlite_file(config.database_url()) {
                assert!(!file.exists());
            }
            run(&config, DbCommand::Migrate { check: false })
                .await
                .unwrap();
            let (ready, code) = check().await.unwrap();
            assert_eq!(code, 0, "{ready}");
            assert!(ready.contains("No changes pending."));
            with_db(&config, Keys::Load, async |db| {
                sqlx::query("DROP INDEX idx_users_uid").execute(db).await?;
                sqlx::query("DELETE FROM settings WHERE key='restrict_backfill_v1'")
                    .execute(db)
                    .await?;
                Ok(())
            })
            .await
            .unwrap();
            for _ in 0..2 {
                let (changes, code) = check().await.unwrap();
                assert_eq!(code, 3);
                assert!(changes.contains("Create index idx_users_uid"), "{changes}");
                assert!(changes.contains("Seed restrict_backfill_v1"));
                let (status, code) = execute(&config, DbCommand::Status).await.unwrap();
                assert_eq!(code, 0);
                assert!(status.contains("connected") && status.contains("bytes"));
                assert!(status.contains("Create index idx_users_uid"));
            }
            run(&config, DbCommand::Migrate { check: false })
                .await
                .unwrap();
            assert_eq!(check().await.unwrap().1, 0);
        })
        .await;
    }

    #[tokio::test]
    async fn repeating_migrate_preserves_site_configuration() {
        on_each_database("migrate_command", async |config| {
            assert_eq!(
                run(&config, DbCommand::Migrate {check: false}).await.unwrap(),
                format!("Database schema {} is ready.", crate::db::SCHEMA_VERSION)
            );
            with_db(&config, Keys::Load, async |db| {
                sqlx::query("INSERT INTO settings(key, value) VALUES('instance_name', 'From admin') ON CONFLICT(key) DO UPDATE SET value = excluded.value")
                    .execute(db).await?;
                Ok(())
            }).await.unwrap();
            run(&config, DbCommand::Migrate {check: false}).await.unwrap();
            assert_eq!(stored(&config).await, Some(crate::db::SCHEMA_VERSION));
            with_db(&config, Keys::Load, async |db| {
                let value: String =
                    sqlx::query_scalar("SELECT value FROM settings WHERE key = 'instance_name'")
                        .fetch_one(db)
                        .await?;
                assert_eq!(value, "From admin");
                Ok(())
            })
            .await
            .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn migrate_brings_an_older_schema_up_and_refuses_a_newer_one() {
        on_each_database("migrate_versions", async |config| {
            run(&config, DbCommand::Migrate { check: false })
                .await
                .unwrap();
            let mark = async |version: i64| {
                with_db(&config, Keys::Load, async |db| {
                    sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
                        .bind(version.to_string())
                        .execute(db)
                        .await?;
                    Ok(())
                })
                .await
                .unwrap();
            };
            mark(crate::db::SCHEMA_VERSION - 1).await;
            let (_, code) = execute(&config, DbCommand::Migrate { check: true })
                .await
                .unwrap();
            assert_eq!(code, 3);
            assert_eq!(stored(&config).await, Some(crate::db::SCHEMA_VERSION - 1));
            run(&config, DbCommand::Migrate { check: false })
                .await
                .unwrap();
            assert_eq!(stored(&config).await, Some(crate::db::SCHEMA_VERSION));
            mark(crate::db::SCHEMA_VERSION + 1).await;
            assert!(
                execute(&config, DbCommand::Migrate { check: true })
                    .await
                    .is_err()
            );
            let status = run(&config, DbCommand::Status).await.unwrap();
            assert!(status.contains("Incompatible"));
            let refused = run(&config, DbCommand::Migrate { check: false })
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("newer release"), "{refused}");
            assert_eq!(stored(&config).await, Some(crate::db::SCHEMA_VERSION + 1));
        })
        .await;
    }

    #[tokio::test]
    async fn migrate_fails_when_the_database_cannot_be_opened() {
        let config = AppConfig::from_map(&[(
            "DATABASE_URL",
            "postgres://nobody@127.0.0.1:1/absent?connect_timeout=1",
        )])
        .unwrap();
        assert!(
            run(&config, DbCommand::Migrate { check: false })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_failed_command_releases_the_pool() {
        let path = crate::db::temp_db_path("tool_close");
        let config = AppConfig::from_map(&[("DATABASE_URL", path.to_str().unwrap())]).unwrap();
        let mut held = None;
        let result: anyhow::Result<()> = with_db(&config, Keys::Load, async |db| {
            held = Some(db.clone());
            anyhow::bail!("command failed")
        })
        .await;
        assert!(result.is_err());
        assert!(held.unwrap().is_closed());
    }
}
