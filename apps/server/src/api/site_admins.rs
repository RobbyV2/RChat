//! Changes to instance authority are serialized with changes to sign-in requirements.
//! Session proofs and file bindings identify accounts by their non-reusable number.

use super::access::not_found;
use super::admin::SiteAdmin;
use super::admin_users::protections::check_admin;
use super::reauth::{self, AuthedSession, Purpose, ReAuth, ReAuthBody, Session};
use super::two_factor::requirements;
use super::{ApiError, ApiErrorBody, OkResp, Settings, SettingsExt as _, auth, instance_audit, ok};
use crate::db::{self, Db};
use crate::sso::config::SsoConfig;
use crate::state::AppState;
use crate::ws::WsEvent;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_identity::protections::usable_admin;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, Row};
use std::collections::HashSet;
use utoipa::ToSchema;

pub(crate) mod actions;
#[cfg(test)]
mod tests;

const LAST: &str = "There must be at least one site admin who can sign in. Add another first.";

/// An administrator's account, appointment and eligibility for the minimum administrator count.
#[derive(Serialize, ToSchema)]
pub struct SiteAdminEntry {
    /// Account name used in administration requests.
    pub username: String,
    /// Current display name of the account.
    pub display_name: String,
    /// Permanent account number used to bind a confirmation to this account.
    pub uid: i64,
    /// When the role was granted, in Unix seconds.
    pub since: i64,
    /// Username of the granting administrator, or null if no granting account is recorded.
    pub added_by: Option<String>,
    /// How the role was granted. Values are `first`, `site`, `file` and `console`.
    pub source: String,
    /// Whether the account can sign in and meets the required protections.
    pub usable: bool,
    /// Whether the configuration file controls this account's administrator role.
    pub locked: bool,
}

/// Current administrator roster and the rules for granting or revoking administration.
#[derive(Serialize, ToSchema)]
pub struct SiteAdmins {
    /// Administrators in username order, including accounts currently unable to sign in.
    pub admins: Vec<SiteAdminEntry>,
    /// Minimum number of usable administrators that must remain after revocation.
    pub minimum: i64,
    /// True when the configuration file alone determines who can hold the role.
    pub exclusive: bool,
}

/// Confirmation to grant site administration to an existing account.
#[derive(Deserialize, ToSchema)]
pub struct GrantSiteAdmin {
    /// Case-insensitive username of the account to promote.
    pub username: String,
    /// The caller's proof. A phrase proof uses purpose `site_admins` and the target uid as context.
    pub reauth: ReAuthBody,
}

/// Confirmation to remove site administration from the account named in the path.
#[derive(Deserialize, ToSchema)]
pub struct RevokeSiteAdmin {
    /// The caller's proof. A phrase proof uses purpose `site_admins` and the target uid as context.
    pub reauth: ReAuthBody,
    /// Required to leave no usable administrators when the configured minimum is zero.
    #[serde(default)]
    pub confirm_last: bool,
}

pub(crate) async fn policy(
    conn: &mut AnyConnection,
    fallback: i64,
) -> Result<(i64, bool), ApiError> {
    let mut min = fallback;
    let mut exclusive = false;
    for row in sqlx::query("SELECT key,value FROM settings WHERE source='file' AND key IN ('site_admins_min','site_admins_exclusive')")
        .fetch_all(&mut *conn).await? {
        let value: String = row.try_get("value")?;
        match row.try_get::<String,_>("key")?.as_str() {
            "site_admins_min" => min = i64::from(value != "0"),
            "site_admins_exclusive" => exclusive = !matches!(value.as_str(), "0"|"false"|"off"),
            _ => {}
        }
    }
    Ok((min, exclusive))
}

async fn usable(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    settings: &Settings,
) -> Result<HashSet<i64>, ApiError> {
    let rules = requirements::controls(settings);
    Ok(
        requirements::admin_facts(conn, settings.password_login, sso)
            .await?
            .into_iter()
            .filter(|facts| usable_admin(&rules, facts, &[]))
            .map(|facts| facts.account.uid)
            .collect(),
    )
}

pub(crate) async fn settings_on(conn: &mut AnyConnection) -> sqlx::Result<Settings> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(super::controls::ROWS_SQL.as_str()))
        .fetch_all(conn)
        .await?;
    Ok(Settings::read_rows(&rows))
}

/// Called with the site-admin lock held, before a deletion or suspension.
pub(crate) async fn can_remove(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    uid: i64,
    minimum: i64,
) -> Result<bool, ApiError> {
    if policy(conn, minimum).await?.0 == 0 {
        return Ok(true);
    }
    let settings = settings_on(conn).await?;
    Ok(usable(conn, sso, &settings)
        .await?
        .into_iter()
        .any(|other| other != uid))
}

/// Ordinary account-management handlers do not carry the proof required for
/// another administrator. Check the role under the same lock as the mutation.
pub(crate) async fn ordinary_target(conn: &mut AnyConnection, name: &str) -> Result<(), ApiError> {
    requirements::hold_site_admins(conn).await?;
    if sqlx::query(
        "SELECT 1 FROM users WHERE username=$1 AND is_site_admin<>0 AND password_hash<>'!purging'",
    )
    .bind(name)
    .fetch_optional(conn)
    .await?
    .is_some()
    {
        return Err(ApiError::invalid(
            "Confirm this change in Site admins.",
            "reauth",
        ));
    }
    Ok(())
}

pub(crate) async fn usable_count(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    settings: &Settings,
) -> Result<usize, ApiError> {
    Ok(usable(conn, sso, settings).await?.len())
}

/// Compare before and after a policy edit, even when an operator opts in to
/// explicit removal of the last administrator. Do both reads under the lock.
pub(crate) async fn guard_requirement_change(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
) -> Result<bool, ApiError> {
    let settings = settings_on(conn).await?;
    Ok(usable_count(conn, sso, &settings).await? > 0)
}

pub(crate) async fn check_minimum(
    conn: &mut AnyConnection,
    state: &AppState,
) -> Result<(), ApiError> {
    let (min, _) = policy(conn, state.limits.site_admins_min).await?;
    if min > 0 {
        let settings = settings_on(conn).await?;
        if usable_count(conn, &state.sso.config, &settings).await? == 0 {
            return Err(ApiError::conflict(StatusCode::CONFLICT, LAST));
        }
    }
    Ok(())
}

pub(crate) async fn confirm(
    state: &AppState,
    session: &Session,
    name: &str,
    body: ReAuthBody,
) -> Result<i64, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let user = db::get_user(&state.db, name).await?.ok_or_else(not_found)?;
    let purpose = Purpose::SiteAdmins {
        target: user.uid.to_string(),
    };
    reauth::check_at(
        state,
        session,
        ReAuth::try_from(body)?,
        purpose,
        state.clock.unix(),
    )
    .await?;
    Ok(user.uid)
}

/// List site administrators
///
/// Returns the current appointments, which accounts can sign in and meet the required
/// protections, and whether the configuration file restricts changes to the roster.
#[utoipa::path(get,path="/api/v1/admin/site_admins",tag="Admin",operation_id="site_admins",
    responses((status=200,description="Current administrators",body=SiteAdmins),
    (status=404,description="Not available",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<SiteAdmins>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = state.db.begin().await?;
    check_admin(&mut tx, &session).await?;
    let settings = settings_on(&mut tx).await?;
    let admins = entries(
        &mut tx,
        &state.sso.config,
        &settings,
        state.limits.site_admins_min,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(admins))
}

async fn entries(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    settings: &Settings,
    fallback: i64,
) -> Result<SiteAdmins, ApiError> {
    let (minimum, exclusive) = policy(conn, fallback).await?;
    let active = usable(conn, sso, settings).await?;
    let rows=sqlx::query("SELECT username, display_name, uid, COALESCE(site_admin_at,created_at) AS since, site_admin_by, COALESCE(site_admin_source,'first') AS origin, site_admin_locked FROM users WHERE is_site_admin <> 0 AND password_hash <> '!purging' ORDER BY username")
        .fetch_all(conn).await?;
    let mut admins = Vec::with_capacity(rows.len());
    for row in rows {
        let uid = row.try_get("uid")?;
        admins.push(SiteAdminEntry {
            uid,
            username: row.try_get("username")?,
            display_name: row.try_get("display_name")?,
            since: row.try_get("since")?,
            added_by: row.try_get("site_admin_by")?,
            source: row.try_get("origin")?,
            usable: active.contains(&uid),
            locked: row.try_get::<i64, _>("site_admin_locked")? != 0,
        });
    }
    Ok(SiteAdmins {
        admins,
        minimum,
        exclusive,
    })
}

/// Grant site administration
///
/// Re-authenticate to promote an existing account. Suspended accounts and accounts
/// awaiting deletion cannot be promoted. A new grant ends the target's existing sessions.
#[utoipa::path(post,path="/api/v1/admin/site_admins",tag="Admin",operation_id="grant_site_admin",
    request_body=GrantSiteAdmin,responses((status=200,description="Granted",body=OkResp),
    (status=400,description="Cannot grant administration",body=ApiErrorBody),
    (status=404,description="Not available",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn grant(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(input): Json<GrantSiteAdmin>,
) -> Result<Json<OkResp>, ApiError> {
    update(state, session, input.username, input.reauth, true, false).await
}

/// Revoke site administration
///
/// Re-authenticate to remove the role from another account or your own. A revocation
/// ends the target's sessions. Removing the last usable administrator requires both
/// a configured minimum of zero and `confirm_last` set to true.
#[utoipa::path(post,path="/api/v1/admin/site_admins/{username}/revoke",tag="Admin",operation_id="revoke_site_admin",
    params(("username"=String,Path,description="Case-insensitive username of the administrator whose role will be revoked")),request_body=RevokeSiteAdmin,
    responses((status=200,description="Revoked",body=OkResp),
    (status=409,description="The site needs another usable administrator",body=ApiErrorBody),
    (status=404,description="Not available",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn revoke(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(input): Json<RevokeSiteAdmin>,
) -> Result<Json<OkResp>, ApiError> {
    update(
        state,
        session,
        name,
        input.reauth,
        false,
        input.confirm_last,
    )
    .await
}

async fn update(
    state: AppState,
    session: Session,
    name: String,
    body: ReAuthBody,
    grant: bool,
    confirm_last: bool,
) -> Result<Json<OkResp>, ApiError> {
    let name = name.to_lowercase();
    let uid = confirm(&state, &session, &name, body).await?;
    let change = Change {
        name: &name,
        actor: Some((&session, uid)),
        grant,
        confirm_last,
        minimum: state.limits.site_admins_min,
        at: state.clock.unix(),
    };
    if change.commit(&state.db, &state.sso.config).await? {
        state.protection_counts.invalidate().await;
        state
            .hub
            .broadcast(super::access_profiles::events::admin(uid, &name, grant));
        state
            .hub
            .broadcast(WsEvent::TokensRevoked { username: name });
    }
    Ok(ok())
}

struct Change<'a> {
    name: &'a str,
    actor: Option<(&'a Session, i64)>,
    grant: bool,
    confirm_last: bool,
    minimum: i64,
    at: i64,
}

impl Change<'_> {
    async fn commit(self, db: &Db, sso: &SsoConfig) -> Result<bool, ApiError> {
        Ok(self.commit_uid(db, sso).await?.is_some())
    }

    async fn commit_uid(self, db: &Db, sso: &SsoConfig) -> Result<Option<i64>, ApiError> {
        let mut tx = db::begin_write(db).await?;
        requirements::hold_site_admins(&mut tx).await?;
        if let Some((actor, _)) = self.actor {
            check_admin(&mut tx, actor).await?;
            if db::temp_password(&mut *tx, &actor.user.username)
                .await?
                .is_some()
            {
                return Err(not_found());
            }
        }
        let name = self.name;
        let (min, exclusive) = policy(&mut tx, self.minimum).await?;
        let row=sqlx::query("SELECT uid,is_site_admin,site_admin_locked,suspended_at FROM users WHERE username=$1 AND password_hash<>'!purging'")
            .bind(name).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
        let uid: i64 = row.try_get("uid")?;
        if self.actor.is_some_and(|(_, id)| id != uid)
            || (self.grant
                && (row.try_get::<Option<i64>, _>("suspended_at")?.is_some()
                    || db::accounts::deletion_asked(&mut *tx, name)
                        .await?
                        .is_some()))
        {
            return Err(not_found());
        }
        let locked = row.try_get::<i64, _>("site_admin_locked")? != 0;
        if locked || (self.grant && exclusive) {
            return Err(ApiError::invalid("Set in the config file", "username"));
        }
        if (row.try_get::<i64, _>("is_site_admin")? != 0) == self.grant {
            return Ok(None);
        }
        let at = self.at;
        let actor = self
            .actor
            .map(|(session, _)| session.user.username.as_str());
        let via = if actor.is_some() { "site" } else { "console" };
        let changed=sqlx::query("UPDATE users SET is_site_admin=$1,site_admin_at=$2,site_admin_by=$3,site_admin_source=$4 WHERE username=$5 AND uid=$6")
            .bind(i64::from(self.grant)).bind(self.grant.then_some(at)).bind(actor.filter(|_|self.grant))
            .bind(self.grant.then_some(via)).bind(name).bind(uid).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(not_found());
        }
        let settings = settings_on(&mut tx).await?;
        if !self.grant && usable_count(&mut tx, sso, &settings).await? == 0 {
            if min > 0 {
                return Err(ApiError::conflict(StatusCode::CONFLICT, LAST));
            }
            if !self.confirm_last {
                return Err(ApiError::conflict(
                    StatusCode::CONFLICT,
                    "Confirm removing the last administrator. Host access will be required to restore administration.",
                ));
            }
        }
        let action = if self.grant {
            "site_admin.grant"
        } else {
            "site_admin.revoke"
        };
        let detail = json!({"uid":uid,"via":via});
        if let Some(actor) = actor {
            instance_audit::record_in(&mut tx, actor, action, Some(name), detail, at).await?;
        } else {
            instance_audit::record_cli(&mut tx, action, Some(name), detail, at).await?;
        }
        auth::end_sessions(&mut tx, name, None, at).await?;
        let _ = super::two_factor::notices::write(
            &mut tx,
            name,
            super::two_factor::notices::Security::SiteAdminChanged(self.grant),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(uid))
    }
}

#[derive(Debug, clap::Subcommand)]
pub enum AdminCommand {
    /// List administrators, account numbers and sign-in availability as JSON.
    List,
    /// Give an existing account administration.
    Grant { name: String },
    /// Remove an administrator. Zero administrators must be allowed in configuration.
    Revoke {
        name: String,
        #[arg(long)]
        confirm_last: bool,
    },
}

pub async fn run(
    config: &crate::config::AppConfig,
    command: AdminCommand,
) -> anyhow::Result<String> {
    use db::cli::{Keys, with_db};
    let (name, grant, confirm_last) = match command {
        AdminCommand::List => {
            return with_db(config, Keys::Load, async |db| {
                let mut tx = db.begin().await?;
                let settings = settings_on(&mut tx).await?;
                let admins = entries(
                    &mut tx,
                    &config.sso,
                    &settings,
                    config.limits.site_admins_min,
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
                tx.commit().await?;
                Ok(serde_json::to_string(&admins)?)
            })
            .await;
        }
        AdminCommand::Grant { name } => (name, true, false),
        AdminCommand::Revoke { name, confirm_last } => (name, false, confirm_last),
    };
    let name = name.to_lowercase();
    with_db(config, Keys::Load, async |db| {
        let change = Change {
            name: &name,
            grant,
            confirm_last,
            actor: None,
            minimum: config.limits.site_admins_min,
            at: db::now(),
        };
        let changed = change
            .commit_uid(db, &config.sso)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let Some(uid) = changed else {
            return Ok("No change.".to_owned());
        };
        let events = vec![
            super::access_profiles::events::admin(uid, &name, grant),
            WsEvent::TokensRevoked {
                username: name.clone(),
            },
        ];
        if let Err(e) = super::config_file::publish_events(config, db, events).await {
            return Ok(format!(
                "Updated site administrators. Warning: realtime notification failed: {e}"
            ));
        }
        Ok("Updated site administrators.".to_owned())
    })
    .await
}
