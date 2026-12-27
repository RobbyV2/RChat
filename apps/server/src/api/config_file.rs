//! The operator's access file. All changes share the startup settings transaction.
//! Reload and check derive secrets before reserving the writer. Only a committed
//! apply can publish changes or replace the report of the last successful apply.

mod accounts;
mod codes;
mod export;
mod parse;
mod profiles;
#[cfg(test)]
mod tests;
mod web;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use rchat_access_policy::Rows;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::controls::{Control, ControlSeeds, ROWS_SQL};
use super::sso_rules;
use super::two_factor::requirements;
use super::{ApiError, Settings, SettingsExt, access_profiles, instance_audit, site_admins};
use crate::db::{self, ConfigStart, Db, DbOptions};
use crate::limits::Limits;
use crate::sso::config::SsoConfig;
use crate::state::AppState;
use crate::ws::WsEvent;
pub(crate) use export::setting as export_value;
use parse::{File, Notes};
pub(crate) use parse::{Source, setting};
pub(crate) use web::*;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct Changes {
    pub(crate) domains: bool,
    at: Option<i64>,
    warnings: Vec<String>,
    bindings: Vec<ConfigBinding>,
    revoked: Vec<(i64, String, bool)>,
    policy: Vec<(i64, String, bool, Option<String>)>,
    profiles: Vec<(i64, bool)>,
}

impl Changes {
    pub(crate) fn log(&self) {
        for warning in &self.warnings {
            tracing::warn!("{warning}");
        }
        for b in &self.bindings {
            tracing::info!("config file: {b}");
        }
    }

    fn events(self) -> impl Iterator<Item = WsEvent> {
        use super::access_profiles::events;
        let shared = if self.profiles.iter().any(|(_, default)| *default) {
            vec![events::all()]
        } else {
            self.profiles
                .into_iter()
                .map(|(id, default)| events::profile(id, default))
                .collect()
        };
        self.policy
            .into_iter()
            .flat_map(|(uid, username, restricted, next)| {
                [
                    events::account(uid, &username),
                    WsEvent::ProtectionsChanged {
                        username,
                        restricted,
                        next,
                    },
                ]
            })
            .chain(self.revoked.into_iter().flat_map(|(uid, username, admin)| {
                [
                    events::admin(uid, &username, admin),
                    WsEvent::TokensRevoked { username },
                ]
            }))
            .chain(shared)
    }

    pub(crate) fn notify(self, state: &AppState) {
        for event in self.events() {
            state.hub.broadcast(event);
        }
    }
}

/// An account newly matched to a username in the access configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConfigBinding {
    /// Username in the configuration's users table.
    username: String,
    /// Permanent account number. A replacement account with the same name gets a different number.
    uid: i64,
    /// When this account was created, in Unix seconds.
    created_at: i64,
}

impl std::fmt::Display for ConfigBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let created = time::OffsetDateTime::from_unix_timestamp(self.created_at)
            .map(|t| t.date().to_string())
            .unwrap_or_else(|_| self.created_at.to_string());
        write!(
            f,
            "{} -> uid {}, created {created}",
            self.username, self.uid
        )
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    source: Source,
    seeds: ControlSeeds,
    status: Mutex<Status>,
}

#[derive(Default)]
struct Status {
    success: Changes,
    errors: Vec<String>,
}

impl Runtime {
    pub(crate) fn new(opts: &DbOptions, result: &Changes) -> Self {
        Self {
            source: opts.config_file.clone(),
            seeds: opts.controls.clone().unwrap_or_default(),
            status: Mutex::new(Status {
                success: result.clone(),
                errors: vec![],
            }),
        }
    }
}

/// Also called on starts without a file. Only a good versioned file may
/// release an existing lock, so absence must stay distinct from an empty file.
pub(crate) async fn start(
    conn: &mut AnyConnection,
    seeds: &ControlSeeds,
    opts: &DbOptions,
) -> anyhow::Result<ConfigStart> {
    let file = if opts.config_file.configured() {
        let mut file = opts.config_file.read(seeds, &opts.limits).await?;
        if !file.codes.is_empty() {
            let pepper = match &opts.pepper {
                Some(value) => Zeroizing::new(value.expose().as_bytes().to_vec()),
                None => {
                    use crate::crypt::secrets::{PEPPER, stored_secret_on};
                    let ring = opts.ring.clone().unwrap_or_default();
                    let value = stored_secret_on(conn, &ring, PEPPER)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("missing registration pepper"))?;
                    Zeroizing::new(value.as_bytes().to_vec())
                }
            };
            file.derive(pepper).await?;
        }
        Some(file)
    } else {
        None
    };
    apply(conn, seeds, &opts.limits, &opts.sso, file, None).await
}

/// Synthetic keys for site-created rows must fit the same 40-byte limit
/// as file keys, even if an operator already chose a colliding name.
fn export_key(prefix: &str, id: i64, taken: &mut BTreeSet<String>) -> String {
    let base = format!("{prefix}-{id}");
    let mut key = base.clone();
    let mut suffix = 0_usize;
    while !taken.insert(key.clone()) {
        suffix += 1;
        key = format!("{base}-{suffix}");
    }
    key
}

pub(crate) async fn account_locked(conn: &mut AnyConnection, username: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM users WHERE username=$1 AND (policy_locked<>0 OR site_admin_locked<>0)",
    )
    .bind(username)
    .fetch_optional(conn)
    .await?
    .is_some())
}

async fn hold(conn: &mut AnyConnection, file: bool) -> anyhow::Result<()> {
    requirements::hold_site_admins(conn)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query(
            "SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended('config-apply', 0))",
        )
        .execute(&mut *conn)
        .await?;
    }
    if file {
        access_profiles::lock_profiles(conn).await?;
        if conn.backend_name() == "PostgreSQL" {
            sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended('registration-codes', 0))")
                .execute(&mut *conn).await?;
        }
    }
    Ok(())
}

pub(crate) async fn set(conn: &mut AnyConnection, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings(key,value,source) VALUES($1,$2,'file') ON CONFLICT(key) DO UPDATE SET value=excluded.value,source='file' WHERE settings.value<>excluded.value OR COALESCE(settings.source,'')<>'file'")
        .bind(key).bind(value).execute(conn).await?;
    Ok(())
}

async fn overrides(conn: &mut AnyConnection, file: &File) -> anyhow::Result<()> {
    for (key, value) in [
        ("site_admins_min", file.admins.min.map(|n| n.to_string())),
        (
            "site_admins_exclusive",
            file.admins.exclusive.map(|v| i64::from(v).to_string()),
        ),
    ] {
        match value {
            Some(v) => set(conn, key, &v).await?,
            None => {
                sqlx::query("UPDATE settings SET source=NULL WHERE key=$1 AND source='file'")
                    .bind(key)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    Ok(())
}

async fn usable(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    current: &Settings,
) -> anyhow::Result<usize> {
    site_admins::usable_count(conn, sso, current)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// The caller owns the transaction. A failed lockout check rolls back the
/// environment records too, so a retry sees the same last good configuration.
async fn apply(
    conn: &mut AnyConnection,
    seeds: &ControlSeeds,
    limits: &Limits,
    sso: &SsoConfig,
    mut file: Option<File>,
    actor: Option<&db::User>,
) -> anyhow::Result<ConfigStart> {
    hold(conn, file.is_some()).await?;
    if let Some(user) = actor {
        ensure_admin(conn, user)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let before = site_admins::settings_on(conn).await?;
    let old_count = usable(conn, sso, &before).await?;
    let now = db::now();
    if let Some(f) = &mut file {
        profiles::servers(conn, f).await?;
    }
    // The parser folds [sso].group_profiles into the file controls too. A
    // single merge records the env and sets or releases source='file'.
    let mut out = db::apply_controls(conn, seeds, file.as_ref().map(|f| &f.settings)).await?;
    let current = site_admins::settings_on(conn).await?;
    if let Some(mut f) = file {
        validate_settings(conn, &mut f.notes, limits).await?;
        overrides(conn, &f).await?;
        let ids = profiles::reconcile(conn, &mut f, &current, limits, now, &mut out.access).await?;
        out.access.domains = crate::infrastructure::domains::apply_file(
            conn,
            &f.domains,
            &ids,
            now,
            f.domain_primary.as_deref(),
        )
        .await?;
        out.access.domains |= crate::infrastructure::domains::handoff::apply_file(
            conn,
            &f.handoff,
            now,
            f.domain_primary.as_deref(),
        )
        .await?;
        crate::infrastructure::placement::live::apply_file(conn, &f.placement, now).await?;
        codes::reconcile(conn, &mut f, &ids, limits, now).await?;
        accounts::reconcile(conn, &mut f, &ids, &current, now, &mut out.access).await?;
        f.notes.check()?;
        out.access.at = Some(now);
        out.access.warnings = std::mem::take(&mut f.notes.warnings);
        check_usable(conn, sso, &current, old_count, limits.site_admins_min)
            .await
            .map_err(|e| f.notes.failure("site_admins", "min", e))?;
    } else if !out.changes.is_empty() {
        check_usable(conn, sso, &current, old_count, limits.site_admins_min).await?;
    }
    crate::infrastructure::domains::providers::validate(conn, sso).await?;
    requirements::check_start(conn).await?;
    super::sessions::apply_address_policy(conn).await?;
    Ok(out)
}

async fn check_usable(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    current: &Settings,
    old_count: usize,
    minimum: i64,
) -> anyhow::Result<()> {
    if old_count == 0 || usable(conn, sso, current).await? > 0 {
        return Ok(());
    }
    let (min, _) = site_admins::policy(conn, minimum)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    // Zero permits removing every admin deliberately. It must not turn a
    // settings change into an accidental lockout of an existing admin.
    let none_left = sqlx::query("SELECT 1 FROM users WHERE is_site_admin=1 LIMIT 1")
        .fetch_optional(conn)
        .await?
        .is_none();
    anyhow::ensure!(
        none_left && min == 0,
        "This would leave no site admin who can sign in and meet the required protections. Set them up on an admin account first."
    );
    Ok(())
}

async fn validate_settings(
    conn: &mut AnyConnection,
    notes: &mut Notes,
    limits: &Limits,
) -> anyhow::Result<()> {
    let mut stored: HashMap<String, String> = HashMap::new();
    for row in sqlx::query(sqlx::AssertSqlSafe(ROWS_SQL.as_str()))
        .fetch_all(&mut *conn)
        .await?
    {
        stored.insert(row.try_get(0)?, row.try_get(1)?);
    }
    use super::trust::settings::{Cross, PowSettings};
    if let Err(wrong) = PowSettings::read(&|key| stored.get(key).cloned(), limits, Cross::Refuse) {
        notes.error("settings", wrong.key, wrong);
    }
    if let Some(refusal) =
        rchat_identity::protections::check_controls(&requirements::controls_of_rows(&stored), None)
    {
        notes.error("settings", refusal.field, refusal.text);
    }
    notes.check()
}

/// Re-read the caller after taking the same lock as a change in admin status.
async fn ensure_admin(conn: &mut AnyConnection, user: &db::User) -> Result<(), ApiError> {
    if sqlx::query("SELECT 1 FROM users WHERE username=$1 AND uid=$2 AND is_site_admin=1 AND suspended_at IS NULL AND password_hash<>'!purging'")
        .bind(&user.username).bind(user.uid).fetch_optional(conn).await?.is_none() {
        return Err(super::access::not_found());
    }
    Ok(())
}

async fn run(
    db: &Db,
    source: &Source,
    seeds: &ControlSeeds,
    limits: &Limits,
    sso: &SsoConfig,
    action: Action<'_>,
) -> anyhow::Result<ConfigStart> {
    let mut file = source.read(seeds, limits).await?;
    if !file.codes.is_empty() {
        file.derive(Zeroizing::new(db::pepper(db).await?)).await?;
    }
    let mut tx = db::begin_write(db).await?;
    let actor = match &action {
        Action::Reload(user, _) => Some(*user),
        Action::Check(user) => *user,
        Action::Apply => None,
    };
    let changes = apply(&mut tx, seeds, limits, sso, Some(file), actor).await?;
    match action {
        Action::Check(_) => tx.rollback().await?,
        Action::Reload(_, bindings) if bindings != changes.access.bindings => {
            tx.rollback().await?;
            anyhow::bail!(
                "The account bindings changed. Check the file and confirm the new bindings."
            );
        }
        Action::Reload(_, _) | Action::Apply => {
            tx.commit().await?;
            changes.access.log();
        }
    }
    Ok(changes)
}

enum Action<'a> {
    Check(Option<&'a db::User>),
    Reload(&'a db::User, &'a [ConfigBinding]),
    Apply,
}

pub(crate) async fn command(
    config: &crate::config::AppConfig,
    action: crate::config::effective::ConfigCommand,
) -> anyhow::Result<String> {
    use crate::config::effective::ConfigCommand;
    use crate::db::cli::{Keys, with_db};
    let (path, commit) = match action {
        ConfigCommand::Explain { name } => return crate::config::effective::explain(&name),
        ConfigCommand::Export { users } => {
            return with_db(config, Keys::Load, async |db| {
                let mut tx = export::snapshot(db).await?;
                let text = export::write(&mut tx, users).await?;
                tx.commit().await?;
                Ok(text)
            })
            .await;
        }
        ConfigCommand::Check { file } => (file, false),
        ConfigCommand::Apply { file } => (file, true),
    };
    let source = config.config_file.clone().with_path(path);
    crate::api::auth::configure(&config.limits);
    with_db(config, Keys::Load, async |db| {
        let action = if commit {
            Action::Apply
        } else {
            Action::Check(None)
        };
        let result = run(
            db,
            &source,
            &config.controls,
            &config.limits,
            &config.sso,
            action,
        )
        .await?;
        let mut lines = vec![
            if commit {
                "Applied config file."
            } else {
                "Config file is valid."
            }
            .to_owned(),
        ];
        lines.extend(
            result
                .access
                .warnings
                .iter()
                .map(|w| format!("Warning: {w}")),
        );
        lines.extend(result.access.bindings.iter().map(ToString::to_string));
        if commit {
            if let Some(cap) = result
                .changes
                .iter()
                .find(|c| c.key == super::upload_expiry::CAP_KEY)
                && let Err(e) = super::upload_expiry::retime_from_config(db, &cap.to).await
            {
                lines.push(format!(
                    "Warning: could not update upload expiry times: {e}"
                ));
            }
            if let Err(e) = publish(config, db, result).await {
                lines.push(format!(
                    "Warning: configuration applied, but realtime notification failed: {e}"
                ));
            }
        }
        Ok(lines.join("\n"))
    })
    .await
}

/// A short-lived host command has no server event loop to drain an unconfirmed
/// publish. Wait for the hub to see its entries before stopping its workers.
async fn publish(
    config: &crate::config::AppConfig,
    db: &Db,
    changes: ConfigStart,
) -> anyhow::Result<()> {
    use crate::api::{PublicSettings, PublicSettingsExt as _};
    let domains = changes.access.domains;
    let mut events = changes.access.events().collect::<Vec<_>>();
    if domains || !changes.changes.is_empty() {
        events.push(WsEvent::SettingsChanged {
            settings: PublicSettings::load(db).await,
        });
    }
    if domains {
        events.push(WsEvent::BrandChanged {
            brand: crate::api::policy::Policy::cached(db).await.brand.view(),
        });
    }
    publish_events(config, db, events).await
}

pub(super) async fn publish_events(
    config: &crate::config::AppConfig,
    db: &Db,
    events: Vec<WsEvent>,
) -> anyhow::Result<()> {
    let Some(client) = &config.bus else {
        return Ok(());
    };
    if events.is_empty() {
        return Ok(());
    }
    let (hub, bus) = crate::bus::connect_client(
        client.expose().clone(),
        &config.redis_prefix,
        config.limits.redis_hub_maxlen,
        crate::config::Roles::NONE,
        Arc::new(crate::crypt::frames::Frames::new(db::ring(db), db.clone())),
    )
    .await?;
    for event in events {
        if !hub.broadcast_confirmed(event).await {
            bus.stop();
            anyhow::bail!("the realtime bus did not confirm delivery");
        }
    }
    bus.stop();
    Ok(())
}
