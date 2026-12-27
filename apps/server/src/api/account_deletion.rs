use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::reauth::{AuthedSession, Purpose, ReAuth, ReAuthBody, Session, check_at};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, ok, unauthorized};
use crate::db::{Db, User, accounts};
use crate::sso::config::SsoConfig;
use crate::state::AppState;
use crate::ws::WsEvent;

/// How long an account waits between asking to be deleted and its deletion.
pub const GRACE_SECS: i64 = 14 * 86400;

/// The one answer to an account that may not delete itself.
pub(crate) const REFUSED: &str = "This account can't be deleted on this site";

/// The confirmation of an account deletion.
#[derive(Deserialize, ToSchema)]
pub struct DeleteAccount {
    /// How you confirm.
    reauth: ReAuthBody,
}

/// An account that waits to be deleted.
#[derive(Serialize, ToSchema)]
pub struct DeletionPending {
    /// When the account is deleted (Unix seconds).
    delete_at: i64,
}

fn refusal() -> ApiError {
    ApiError::conflict(StatusCode::FORBIDDEN, REFUSED)
}

/// Whether `user` may not delete itself: it is the only site admin that stays, or a sign-in
/// provider that creates accounts manages it.
pub(crate) async fn refused(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    sso: &SsoConfig,
    user: &User,
    minimum: i64,
) -> Result<bool, ApiError> {
    // Also checked at the end of the grace period, since the operator can
    // have put this account under file management since it asked to leave.
    if super::config_file::account_locked(tx, &user.username).await? {
        return Ok(true);
    }
    if user.staff().is_some() && !super::site_admins::can_remove(tx, sso, user.uid, minimum).await?
    {
        return Ok(true);
    }
    let directory = accounts::directory_entries(tx, &user.username).await?;
    if directory > 0 {
        return Ok(true);
    }
    let links = accounts::linked_providers(tx, &user.username).await?;
    for provider in links {
        if provisions(sso, &provider) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the provider `id` creates accounts here, at sign-in or through its directory.
fn provisions(sso: &SsoConfig, id: &str) -> bool {
    let directory = sso
        .scim
        .as_ref()
        .is_some_and(|scim| scim.provider.as_deref() == Some(id));
    directory || sso.providers.iter().any(|p| p.id == id && p.auto_create)
}

/// Calls off the deletion the account `key` asked for. `false` when none was waiting.
pub(crate) async fn cancel_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
) -> sqlx::Result<bool> {
    accounts::cancel_deletion(tx, key).await
}

/// When the account `key` is deleted at its own request, or `None` when it did not ask.
pub(crate) async fn due(db: &Db, key: &str) -> sqlx::Result<Option<i64>> {
    let asked = accounts::deletion_asked(db, key).await?;
    Ok(asked.map(|at| at.saturating_add(GRACE_SECS)))
}

/// Delete your account
///
/// Schedules the deletion of the calling account for 14 days later and signs it out
/// everywhere: every session of the account is revoked, this one too, and its WebSocket
/// connections close. Until then the account stays as it is. Signing in again with the
/// password or a provider keeps the account; so does `DELETE /api/v1/me/delete` from a session
/// opened another way. After the 14 days the account, its messages, its direct messages and
/// the P2P backups and P2P identities this instance holds for it are deleted. Confirm with the
/// account password or words, a fresh confirmation from a linked provider, or a `phrase` proof
/// (purpose `delete_account`, empty context) over a challenge from
/// `POST /api/v1/auth/recovery/challenge`; `fresh_session` is refused. Password and phrase
/// tries share the pace of password changes. Some accounts can't be deleted this way; they get
/// one answer that does not say why. Requires a bearer token. Strict and general rate-limit
/// buckets.
#[utoipa::path(post, path = "/api/v1/me/delete", tag = "Account", request_body = DeleteAccount, responses((status = 200, description = "The deletion is scheduled and every session of the account is revoked", body = DeletionPending), (status = 400, description = "Not exactly one way to confirm in `reauth`. Malformed JSON or a missing `Content-Type` give a plain-text 400/415 instead", body = ApiErrorBody), (status = 401, description = "Missing, unknown or just revoked bearer token (`Unauthorized`), `Wrong password`, `Wrong backup phrase`, `Change your temporary password first`, or `Confirm with your password` (`fresh_session`)", body = ApiErrorBody), (status = 403, description = "`This account can't be deleted on this site`", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "Less than 3 seconds since this session's last try (JSON `Wait 3 seconds between attempts`), or too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "The token could not be checked (the database is unavailable). The session is not ended; retry later", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn request(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<DeleteAccount>,
) -> Result<Json<DeletionPending>, ApiError> {
    request_at(&state, session, req, state.clock.unix()).await
}

pub(crate) async fn request_at(
    state: &AppState,
    session: Session,
    req: DeleteAccount,
    t: i64,
) -> Result<Json<DeletionPending>, ApiError> {
    let DeleteAccount { reauth } = req;
    let reauth = ReAuth::try_from(reauth)?;
    check_at(state, &session, reauth, Purpose::DeleteAccount, t).await?;
    let Session {
        user,
        token: _,
        created_at: _,
    } = session;
    let mut tx = state.db.begin().await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    let held = accounts::hold_password(&mut tx, &user.username, &user.password_hash).await?;
    if held != 1 {
        return Err(unauthorized());
    }
    let current = crate::db::get_user(&mut *tx, &user.username)
        .await?
        .filter(|u| u.uid == user.uid)
        .ok_or_else(unauthorized)?;
    let delete_at = schedule(
        &mut tx,
        &state.sso.config,
        &current,
        state.limits.site_admins_min,
        t,
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::TokensRevoked {
        username: user.username,
    });
    Ok(Json(DeletionPending { delete_at }))
}

pub(crate) async fn schedule(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    sso: &SsoConfig,
    user: &User,
    minimum: i64,
    t: i64,
) -> Result<i64, ApiError> {
    if refused(tx, sso, user, minimum).await? {
        return Err(refusal());
    }
    accounts::ask_deletion(tx, &user.username, t).await?;
    let asked = accounts::deletion_asked(&mut **tx, &user.username)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    accounts::end_all_sessions(tx, &user.username).await?;
    Ok(asked.saturating_add(GRACE_SECS))
}

/// Keep your account
///
/// Calls off the deletion the calling account asked for with `POST /api/v1/me/delete`.
/// Succeeds when none was waiting. Requires a bearer token. Strict and general rate-limit
/// buckets.
#[utoipa::path(delete, path = "/api/v1/me/delete", tag = "Account", responses((status = 200, description = "The account is not waiting to be deleted", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "The token could not be checked (the database is unavailable). The session is not ended; retry later", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn cancel(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = state.db.begin().await?;
    cancel_in(&mut tx, &user.username).await?;
    tx.commit().await?;
    Ok(ok())
}

#[cfg(test)]
mod tests;
