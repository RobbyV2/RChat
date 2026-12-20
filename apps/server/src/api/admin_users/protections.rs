//! Account recovery from a site admin's session or the host console. Both clear the same
//! account state, including proofs waiting for a second step, under the same account lock.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use rchat_identity::protections::{self, Key, MAX_GRACE_HOURS, State as KeyState};
use serde::Deserialize;
use serde_json::json;
use sqlx::AnyConnection;
use utoipa::ToSchema;

use crate::api::access::not_found;
use crate::api::admin::SiteAdmin;
use crate::api::reauth::{AuthedSession, Purpose, ReAuth, ReAuthBody, Session, check_at};
use crate::api::two_factor::{self, notices, requirements};
use crate::api::{ApiError, ApiErrorBody, OkResp, Settings, auth, instance_audit, ok, recovery};
use crate::db::{self, Db, User};
use crate::state::AppState;
use crate::ws::WsEvent;

async fn account(conn: &mut AnyConnection, name: &str) -> Result<User, ApiError> {
    let mut user = db::get_user(&mut *conn, name)
        .await?
        .ok_or_else(not_found)?;
    user.temp = db::temp_password(conn, &user.username).await?;
    Ok(user)
}

pub(crate) async fn hold(conn: &mut AnyConnection, name: &str) -> Result<User, ApiError> {
    requirements::hold_site_admins(conn).await?;
    // Like two_factor::Held, make the first SQLite statement a write. A suspended account
    // can be recovered by an operator, without changing the suspension.
    sqlx::query(
        "UPDATE users SET username = username WHERE username = $1 AND password_hash <> '!purging'",
    )
    .bind(name)
    .execute(&mut *conn)
    .await?;
    account(conn, name).await
}

async fn check_admin(conn: &mut AnyConnection, session: &Session) -> Result<(), ApiError> {
    let user = &session.user;
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT uid FROM users WHERE username = $1 AND is_site_admin <> 0 AND suspended_at IS NULL AND password_hash <> '!purging'",
    ).bind(&user.username).fetch_optional(&mut *conn).await?;
    if active != Some(user.uid)
        || !db::accounts::holds_session(conn, &db::secret_key(&session.token), &user.username)
            .await?
    {
        return Err(not_found());
    }
    Ok(())
}

/// The console is the escape hatch even if the last admin has lost their authenticator.
/// An admin acting through the API must keep a usable admin if there was one.
async fn keep_admin(
    conn: &mut AnyConnection,
    sso: &crate::sso::config::SsoConfig,
    settings: &Settings,
    target: &User,
) -> Result<(), ApiError> {
    if target.staff().is_none() || !requirements::requires(settings, Key::Totp, target) {
        return Ok(());
    }
    let rules = requirements::controls(settings);
    let admins = requirements::admin_facts(conn, settings.password_login, sso).await?;
    let mut usable = admins
        .iter()
        .filter(|f| protections::usable_admin(&rules, f, &[]));
    if usable.next().is_some_and(|a| a.account.uid == target.uid) && usable.next().is_none() {
        return Err(ApiError::invalid(protections::NO_ADMIN_LEFT, "username"));
    }
    Ok(())
}

/// Restart the cleared keys only. Reading this account from the console must never start a
/// grace period for an unrelated key the owner has yet to see.
async fn clear(
    conn: &mut AnyConnection,
    settings: &Settings,
    user: &User,
    all: bool,
    t: i64,
) -> Result<protections::Cleared, ApiError> {
    let change = protections::clear_protections(&requirements::account_of(user), t, all);
    two_factor::clear_totp(conn, user.uid).await?;
    if change.cleared.contains(&Key::BackupPhrase) {
        recovery::clear_phrase(conn, &user.username, recovery::Clearing::Live).await?;
    }
    let rules = requirements::controls(settings);
    for &key in &change.cleared {
        if protections::instance_requires(&rules, key, &change.account) {
            sqlx::query("INSERT INTO protection_grace(uid, key, required_since) VALUES($1, $2, $3)
                         ON CONFLICT(uid, key) DO UPDATE SET required_since = excluded.required_since,
                         grace_until = NULL, notified_at = NULL")
                .bind(user.uid).bind(key.name()).bind(t).execute(&mut *conn).await?;
        } else {
            sqlx::query("DELETE FROM protection_grace WHERE uid = $1 AND key = $2")
                .bind(user.uid)
                .bind(key.name())
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(change)
}

pub(crate) async fn clear_at_console(
    db: &Db,
    settings: &Settings,
    name: &str,
    all: bool,
    keep_sessions: bool,
    t: i64,
) -> Result<String, ApiError> {
    let mut tx = db.begin().await?;
    let user = hold(&mut tx, name).await?;
    let change = clear(&mut tx, settings, &user, all, t).await?;
    if !change.cleared.is_empty() {
        crate::automations::members::rights_of_account(&mut tx, &user.username).await?;
    }
    let sessions = if keep_sessions {
        "Existing sessions were kept.".to_string()
    } else {
        let count = auth::end_sessions(&mut tx, name, None, t).await?;
        format!(
            "Signed out {count} {}.",
            if count == 1 { "session" } else { "sessions" }
        )
    };
    let keys: Vec<_> = change.cleared.iter().map(|k| k.name()).collect();
    instance_audit::record_cli(
        &mut tx,
        change.audit,
        Some(name),
        json!({"via":"console","keys":keys,"keep_sessions":keep_sessions}),
        t,
    )
    .await?;
    tx.commit().await?;
    let phrase = if all {
        "Cleared the backup phrase."
    } else {
        "Kept the backup phrase setting."
    };
    let mut lines = vec![
        format!("Cleared authenticator codes, recovery codes and remembered devices for {name}."),
        format!("{phrase} {sessions}"),
    ];
    let rules = requirements::controls(settings);
    let restarted: Vec<_> = change
        .cleared
        .iter()
        .filter(|&&key| protections::instance_requires(&rules, key, &change.account))
        .map(|key| key.name())
        .collect();
    if !restarted.is_empty() {
        lines.push(format!(
            "Restarted the setup period for {}.",
            restarted.join(", ")
        ));
    }
    Ok(lines.join("\n"))
}

pub(crate) async fn show_at_console(
    db: &Db,
    sso: &crate::sso::config::SsoConfig,
    settings: &Settings,
    name: &str,
    t: i64,
) -> Result<String, ApiError> {
    let mut conn = db.acquire().await?;
    let user = account(&mut conn, name).await?;
    let grace = requirements::grace_rows(&mut conn, user.uid).await?;
    let (evaluation, _) = requirements::assess_account(&mut conn, sso, settings, &user, t).await?;
    let status = requirements::ProtectionStatus::of(&evaluation);
    if status.required.is_empty() {
        return Ok(format!("No protections are required for {name}."));
    }
    let mut lines = vec![format!("Required protections for {name}")];
    for step in status.required {
        let due = match step.deadline {
            Some(deadline)
                if grace.keys().any(|k| k.name() == step.key) || step.key == "new_password" =>
            {
                format!(" until {deadline} (Unix seconds)")
            }
            Some(_) => " (starts at the next sign-in or request)".to_string(),
            None => String::new(),
        };
        lines.push(format!("{} is {}{due}.", step.key, step.state));
    }
    Ok(lines.join("\n"))
}

/// Confirmation for resetting an account's two-factor.
#[derive(Deserialize, ToSchema)]
pub struct AdminResetTwoFactor {
    /// Proofs from the acting administrator. Phrase purpose `admin_two_factor`, context the
    /// lowercase username of the account to reset.
    reauth: ReAuthBody,
}

/// Reset an account's two-factor
///
/// Removes the authenticator, recovery codes and remembered devices, ends the account's
/// sessions and restarts any required setup period. Tells the account through a security notice.
/// Requires the acting administrator's confirmation, including two proofs when they have codes.
/// Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/admin/users/{username}/two_factor/reset", tag = "Admin", operation_id = "admin_reset_two_factor", params(("username" = String, Path, description = "Username, case-insensitive")), request_body = AdminResetTwoFactor, responses((status = 200, description = "Two-factor reset", body = OkResp), (status = 400, description = "Invalid proof, own account or last usable site admin", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or confirmation failed", body = ApiErrorBody), (status = 404, description = "Not a site administrator or no such account", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_two_factor(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(username): Path<String>,
    Json(req): Json<AdminResetTwoFactor>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let name = username.to_lowercase();
    if name == session.user.username {
        return Err(ApiError::invalid(
            "Use Settings to change your own two-factor",
            "username",
        ));
    }
    let t = state.clock.unix();
    let purpose = Purpose::AdminResetTwoFactor {
        target: name.clone(),
    };
    check_at(&state, &session, ReAuth::try_from(req.reauth)?, purpose, t).await?;
    let settings = Settings::cached(&state.db).await;
    let mut tx = state.db.begin().await?;
    let user = hold(&mut tx, &name).await?;
    check_admin(&mut tx, &session).await?;
    keep_admin(&mut tx, &state.sso.config, &settings, &user).await?;
    let change = clear(&mut tx, &settings, &user, false, t).await?;
    if !change.cleared.is_empty() {
        crate::automations::members::rights_of_account(&mut tx, &user.username).await?;
    }
    auth::end_sessions(&mut tx, &name, None, t).await?;
    let told = notices::write(&mut tx, &name, notices::Security::AdminTwoFactorReset).await?;
    instance_audit::record_in(
        &mut tx,
        &session.user.username,
        "user.two_factor_reset",
        Some(&name),
        json!({}),
        t,
    )
    .await?;
    tx.commit().await?;
    state.protection_counts.invalidate().await;
    told.send(&state);
    two_factor::changed(&state, &name, false);
    state
        .hub
        .broadcast(WsEvent::TokensRevoked { username: name });
    Ok(ok())
}

/// A new deadline for setting up a required protection.
#[derive(Deserialize, ToSchema)]
pub struct MoreTime {
    /// `totp` or `backup_phrase`.
    key: String,
    /// The later deadline, at most 30 days from now, in Unix seconds.
    until: i64,
    /// Proofs from the acting administrator. Phrase purpose `admin_more_time`, context
    /// `<lowercase username>:<key>:<until>`.
    reauth: ReAuthBody,
}

/// Give more time to set up a protection
///
/// Extends the deadline of a required protection the account has yet to set up. A temporary
/// password keeps its own expiry. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/admin/users/{username}/protections/more_time", tag = "Admin", operation_id = "admin_more_time", params(("username" = String, Path, description = "Username, case-insensitive")), request_body = MoreTime, responses((status = 200, description = "Deadline extended", body = OkResp), (status = 400, description = "Invalid proof, protection or deadline", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or confirmation failed", body = ApiErrorBody), (status = 404, description = "Not a site administrator or no such account", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn more_time(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(username): Path<String>,
    Json(req): Json<MoreTime>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let name = username.to_lowercase();
    let t = state.clock.unix();
    let MoreTime { key, until, reauth } = req;
    let Some(key @ (Key::Totp | Key::BackupPhrase)) = Key::parse(&key) else {
        return Err(ApiError::invalid(
            "Choose authenticator codes or a backup phrase",
            "key",
        ));
    };
    if until <= t || until > t.saturating_add(MAX_GRACE_HOURS * 3600) {
        return Err(ApiError::invalid(
            "Choose a future deadline within 30 days",
            "until",
        ));
    }
    let purpose = Purpose::AdminMoreTime {
        extension: format!("{name}:{}:{until}", key.name()),
    };
    check_at(&state, &session, ReAuth::try_from(reauth)?, purpose, t).await?;
    let settings = Settings::cached(&state.db).await;
    let mut tx = state.db.begin().await?;
    let user = hold(&mut tx, &name).await?;
    check_admin(&mut tx, &session).await?;
    let (evaluated, _) =
        requirements::assess_account(&mut tx, &state.sso.config, &settings, &user, t).await?;
    match evaluated
        .states
        .iter()
        .find(|s| s.key == key)
        .map(|s| s.state)
    {
        Some(KeyState::Overdue) => {}
        Some(KeyState::Grace {
            deadline: Some(end),
        }) if until > end => {}
        Some(KeyState::Grace { .. }) => {
            return Err(ApiError::invalid("Choose a later deadline", "until"));
        }
        Some(KeyState::Met) | None => {
            return Err(ApiError::invalid(
                "This account has no setup due for that protection",
                "key",
            ));
        }
    }
    sqlx::query("INSERT INTO protection_grace(uid, key, required_since, grace_until) VALUES($1, $2, $3, $4)
                 ON CONFLICT(uid, key) DO UPDATE SET grace_until = excluded.grace_until, notified_at = NULL")
        .bind(user.uid).bind(key.name()).bind(t).bind(until).execute(&mut *tx).await?;
    instance_audit::record_in(
        &mut tx,
        &session.user.username,
        "protection.more_time",
        Some(&name),
        json!({"key":key.name(),"until":until}),
        t,
    )
    .await?;
    let event = requirements::changed(&mut tx, &settings, &name, t).await?;
    tx.commit().await?;
    state.protection_counts.invalidate().await;
    state.hub.broadcast(event);
    Ok(ok())
}
