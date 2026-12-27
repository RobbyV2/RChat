//! File-managed domains share the access file's writer and profile lock. A
//! missing file never calls apply_file, so it cannot release existing locks.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, ensure};
use serde::Deserialize;
use sqlx::{AnyConnection, Row};

use crate::api::{brand, config_file, controls::Control, instance_audit};

use super::{MAX, address::Address};

/// The site address pins of this configuration, including for a check or
/// reload. Reject conflicting file input before the transaction can commit.
#[derive(Clone, Default)]
pub(crate) struct FileAddresses {
    primary: Option<String>,
    pinned: bool,
    seeds: Option<String>,
}

impl FileAddresses {
    pub(crate) fn authority(&self) -> Option<String> {
        let url = url::Url::parse(self.primary.as_deref()?.trim()).ok()?;
        Some(Address::from_url(&url)?.authority())
    }

    pub(crate) fn from_env(env: &rchat_settings::Env<'_>) -> Self {
        use rchat_settings::items as st;
        Self {
            seeds: env.value(&st::SITE_DOMAINS),
            primary: env
                .value(&st::PUBLIC_URL)
                .filter(|raw| !raw.trim().is_empty()),
            pinned: [
                &st::PUBLIC_API_URL,
                &st::PUBLIC_WS_URL,
                &st::PUBLIC_PEERJS_URL,
            ]
            .into_iter()
            .any(|item| env.value(item).is_some_and(|raw| !raw.trim().is_empty())),
        }
    }

    pub(crate) fn validate(&self, domains: &BTreeMap<String, DomainConfig>) -> anyhow::Result<()> {
        let seeds = super::address::seeds(self.seeds.as_deref())?;
        if domains.is_empty() && seeds.is_empty() {
            return Ok(());
        }
        ensure!(!self.pinned, super::store::PINNED);
        let raw = self
            .primary
            .as_deref()
            .context(super::store::NEED_PRIMARY)?;
        let url = crate::instance::origin_url(raw, "PUBLIC_URL", &["https"])?;
        ensure!(
            url.path() == "/",
            "PUBLIC_URL must be an origin without a path"
        );
        let primary =
            Address::from_url(&url).context("Site aliases require a DNS name in PUBLIC_URL")?;
        ensure!(
            !seeds.contains(&primary),
            "SITE_DOMAINS cannot name the primary domain"
        );
        let mut names: BTreeSet<Address> = seeds.into_iter().collect();
        for input in domains.values() {
            let addr =
                Address::parse(&input.host).context("Expected a DNS name with an optional port")?;
            ensure!(addr != primary, "The file cannot name the primary domain");
            names.insert(addr);
        }
        ensure!(names.len() < MAX, "Too many site domains");
        Ok(())
    }
}

#[derive(Deserialize)]
pub(crate) struct DomainConfig {
    host: String,
    listed: Option<bool>,
    label: Option<String>,
    signup_profile: Option<String>,
    pub(crate) cap_profile: Option<String>,
    #[serde(default)]
    signin_rule: Rule,
    #[serde(default)]
    settings: BTreeMap<String, toml::Value>,
    #[serde(flatten)]
    inline: BTreeMap<String, toml::Value>,
}

#[derive(Default, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Rule {
    #[default]
    Any,
    MadeHere,
    Profiles {
        profiles: Vec<String>,
    },
}

/// The allowlist is also applied to stored rows. Never silently ignore an
/// unsupported control in a domain's policy.
pub(super) fn control(key: &str) -> anyhow::Result<&'static Control> {
    let control = Control::find(key).context("Unknown domain setting")?;
    ensure!(
        brand::KEYS.contains(&key)
            || matches!(
                key,
                "registration"
                    | "password_login"
                    | "default_servers"
                    | "guests_enabled"
                    | "public_reading"
                    | "onboarding"
                    | "client_other_instances"
            ),
        "This setting is the same on every domain."
    );
    Ok(control)
}

impl DomainConfig {
    /// Participate in the same server-key lookup as the site's defaults.
    /// An explicitly empty list continues to override the site.
    pub(crate) fn defaults(&self) -> anyhow::Result<Option<Vec<String>>> {
        Ok(self.values()?.get("default_servers").map(|raw| {
            raw.split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        }))
    }

    pub(crate) fn set_defaults(&mut self, names: Vec<String>) {
        self.inline.remove("default_servers");
        self.settings.insert(
            "default_servers".into(),
            toml::Value::Array(names.into_iter().map(toml::Value::String).collect()),
        );
    }

    fn values(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let mut values = BTreeMap::new();
        for (key, input) in self.inline.iter().chain(&self.settings) {
            ensure!(!values.contains_key(key), "Duplicate domain setting {key}");
            if key == "sso_providers" {
                values.insert(key.clone(), super::providers::setting(input)?);
                continue;
            }
            let target =
                control(key).with_context(|| format!("{key} is not a supported domain setting"))?;
            let value =
                config_file::setting(target, input).map_err(|e| anyhow::anyhow!("{key}: {e}"))?;
            values.insert(key.clone(), value);
        }
        Ok(values)
    }
}

#[derive(PartialEq, Eq)]
struct Applied {
    key: String,
    listed: bool,
    label: Option<String>,
    signup: Option<i64>,
    cap: Option<i64>,
    rule: String,
    allowed: Vec<i64>,
    values: BTreeMap<String, String>,
}

/// Read only active file rows. Never interpret an env seed or a manually
/// managed alias as a file lock that an empty file should release.
async fn stored(conn: &mut AnyConnection) -> anyhow::Result<BTreeMap<Address, (i64, Applied)>> {
    let mut out = BTreeMap::new();
    let mut settings: BTreeMap<i64, BTreeMap<String, String>> = BTreeMap::new();
    for (id, key, value) in sqlx::query_as::<_, (i64,String,String)>(
        "SELECT s.domain_id,s.key,s.value FROM domain_settings s JOIN site_domains d ON d.id=s.domain_id
         WHERE d.state='active' AND d.source='file' AND s.source='file'")
        .fetch_all(&mut *conn).await? {
        settings.entry(id).or_default().insert(key,value);
    }
    for row in sqlx::query(
        "SELECT id,host,port,config_key,listed,label,signup_profile_id,cap_profile_id,signin_rule,signin_profiles
        FROM site_domains WHERE is_primary=0 AND state='active' AND source='file'",
    )
    .fetch_all(conn)
    .await?
    {
        let addr = Address {
            host: row.try_get("host")?,
            port: row.try_get::<i64, _>("port")?.try_into()?,
        };
        let id = row.try_get("id")?;
        out.insert(
            addr,
            (
                id,
                Applied {
                    key: row.try_get("config_key")?,
                    listed: row.try_get::<i64, _>("listed")? != 0,
                    label: row.try_get("label")?,
                    signup: row.try_get("signup_profile_id")?,
                    cap: row.try_get("cap_profile_id")?,
                    rule: row.try_get("signin_rule")?,
                    allowed: serde_json::from_str(&row.try_get::<String, _>("signin_profiles")?)?,
                    values: settings.remove(&id).unwrap_or_default(),
                },
            ),
        );
    }
    Ok(out)
}

fn valid_key(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && key != "primary"
}

/// Only round-trip the file's active aliases. Environment seeds and disabled
/// rows must not become file-owned by exporting and reapplying the result.
pub(crate) async fn export_file(
    conn: &mut AnyConnection,
    keys: &BTreeMap<i64, String>,
    out: &mut String,
) -> anyhow::Result<()> {
    use std::fmt::Write;
    use toml::Value as Toml;
    let profile = |id: i64| keys.get(&id).cloned().context("Unknown domain profile");
    for (addr, (_, row)) in stored(conn).await? {
        ensure!(valid_key(&row.key), "Invalid stored domain key");
        writeln!(out, "\n[domains.{}]", row.key)?;
        writeln!(out, "host = {}", Toml::String(addr.authority()))?;
        writeln!(out, "listed = {}", row.listed)?;
        if let Some(label) = row.label {
            writeln!(out, "label = {}", Toml::String(label))?;
        }
        if let Some(id) = row.signup {
            writeln!(out, "signup_profile = {}", Toml::String(profile(id)?))?;
        }
        if let Some(id) = row.cap {
            writeln!(out, "cap_profile = {}", Toml::String(profile(id)?))?;
        }
        let rule = match row.rule.as_str() {
            "any" => Rule::Any,
            "made_here" => Rule::MadeHere,
            "profiles" => Rule::Profiles {
                profiles: row
                    .allowed
                    .into_iter()
                    .map(profile)
                    .collect::<anyhow::Result<_>>()?,
            },
            _ => anyhow::bail!("Invalid domain sign-in rule"),
        };
        writeln!(out, "signin_rule = {}", Toml::try_from(rule)?)?;
        if !row.values.is_empty() {
            writeln!(out, "[domains.{}.settings]", row.key)?;
            for (key, value) in row.values {
                let exported = if key == "sso_providers" {
                    super::providers::export(&value)?
                } else {
                    config_file::export_value(control(&key)?, &value)?
                };
                writeln!(out, "{key} = {exported}")?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn apply_file(
    conn: &mut AnyConnection,
    domains: &BTreeMap<String, DomainConfig>,
    profiles: &BTreeMap<String, i64>,
    now: i64,
    primary: Option<&str>,
) -> anyhow::Result<bool> {
    ensure!(domains.len() < MAX, "Too many site domains");
    let mut seen = BTreeSet::new();
    let mut old = stored(conn).await?;
    super::store::reset_checks(conn, false).await?;
    let mut changed = false;
    for (key, input) in domains {
        ensure!(valid_key(key), "Invalid domain key");
        let addr = Address::parse(&input.host).with_context(|| {
            format!("domains.{key}.host must be a DNS name with an optional port")
        })?;
        ensure!(
            seen.insert(addr.clone()),
            "Duplicate domain address at domains.{key}"
        );
        let profile = |name: &str| {
            profiles
                .get(name)
                .copied()
                .with_context(|| format!("domains.{key}: unknown profile"))
        };
        let signup = input
            .signup_profile
            .as_deref()
            .filter(|n| *n != "default")
            .map(profile)
            .transpose()?;
        let cap = input.cap_profile.as_deref().map(profile).transpose()?;
        if let Some(id) = cap {
            super::caps::validate_profile(conn, id)
                .await
                .with_context(|| format!("domains.{key}: invalid or retired cap_profile"))?;
        }
        let (rule, allowed) = match &input.signin_rule {
            Rule::Any => ("any", vec![]),
            Rule::MadeHere => ("made_here", vec![]),
            Rule::Profiles { profiles } => {
                ensure!(
                    !profiles.is_empty(),
                    "domains.{key}.signin_rule needs at least one profile"
                );
                (
                    "profiles",
                    profiles
                        .iter()
                        .map(|name| profile(name))
                        .collect::<anyhow::Result<Vec<_>>>()?,
                )
            }
        };
        for id in signup.iter().chain(&allowed) {
            ensure!(
                sqlx::query("SELECT id FROM profiles WHERE id=$1 AND archived_at IS NULL")
                    .bind(id)
                    .fetch_optional(&mut *conn)
                    .await?
                    .is_some(),
                "domains.{key} references a retired profile"
            );
        }
        let label = input
            .label
            .as_deref()
            .map(|s| brand::clean_text(s, 0, 100, false))
            .transpose()
            .map_err(|e| anyhow::anyhow!("domains.{key}.label: {e}"))?;
        let values = input
            .values()
            .map_err(|e| anyhow::anyhow!("domains.{key}: {e}"))?;
        let next = Applied {
            key: key.clone(),
            listed: input.listed.unwrap_or(true),
            label,
            signup,
            cap,
            rule: rule.to_owned(),
            allowed,
            values,
        };
        let previous = old.remove(&addr);
        if let Some((_, prior)) = &previous
            && prior == &next
        {
            continue;
        }
        changed = true;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO site_domains(host,port,listed,label,state,source,config_key,created_at,signup_profile_id,signin_rule,signin_profiles,cap_profile_id)
             VALUES($1,$2,$3,$4,'active','file',$5,$6,$7,$8,$9,$10)
             ON CONFLICT(host,port) DO UPDATE SET listed=excluded.listed,label=excluded.label,
               state='active',source='file',config_key=excluded.config_key,
               signup_profile_id=excluded.signup_profile_id,signin_rule=excluded.signin_rule,signin_profiles=excluded.signin_profiles,
               cap_profile_id=excluded.cap_profile_id
             WHERE site_domains.is_primary=0 RETURNING id")
            .bind(&addr.host).bind(i64::from(addr.port)).bind(i64::from(next.listed))
            .bind(&next.label).bind(key).bind(now).bind(signup).bind(rule).bind(serde_json::to_string(&next.allowed)?).bind(cap)
            .fetch_optional(&mut *conn).await?.context("The file cannot name the primary domain")?;
        sqlx::query("DELETE FROM domain_settings WHERE domain_id=$1 AND source='file'")
            .bind(id)
            .execute(&mut *conn)
            .await?;
        for (name, value) in next.values {
            sqlx::query(
                "INSERT INTO domain_settings(domain_id,key,value,source,updated_at)
                VALUES($1,$2,$3,'file',$4) ON CONFLICT(domain_id,key) DO UPDATE
                SET value=excluded.value,source='file',updated_at=excluded.updated_at",
            )
            .bind(id)
            .bind(name)
            .bind(value)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        let action = if previous.is_some() {
            "domain.change"
        } else {
            "domain.add"
        };
        instance_audit::record_config(conn, action, None, serde_json::json!({"domain_id":id}), now)
            .await?;
    }
    // Retain tombstones for old addresses even if a file key is later reused.
    for (address, (id, _)) in old {
        changed = true;
        if primary == Some(address.authority().as_str()) {
            // Promotion at the following start retains both the account and
            // session bindings. Do not retire this address in the interim.
            super::store::reset_checks(conn, true).await?;
            sqlx::query("UPDATE site_domains SET source='site',config_key=NULL WHERE id=$1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            continue;
        }
        sqlx::query("UPDATE site_domains SET state='disabled',config_key=NULL WHERE id=$1 AND source='file' AND is_primary=0")
            .bind(id).execute(&mut *conn).await?;
        instance_audit::record_config(
            conn,
            "domain.disable",
            None,
            serde_json::json!({"domain_id":id}),
            now,
        )
        .await?;
    }
    super::store::check_count(conn).await?;
    // A former alias can remain active after it becomes the primary. Its
    // profile must not be retired indirectly by a later file reconciliation.
    ensure!(
        sqlx::query(
            "SELECT d.id FROM site_domains d LEFT JOIN profiles p ON p.id=d.cap_profile_id
                     WHERE d.state='active' AND d.cap_profile_id IS NOT NULL
                     AND (p.id IS NULL OR p.archived_at IS NOT NULL) LIMIT 1"
        )
        .fetch_optional(&mut *conn)
        .await?
        .is_none(),
        "A site address still uses the retired cap profile"
    );
    if changed {
        super::store::end_disabled_sessions(conn).await?;
    }
    Ok(changed)
}
