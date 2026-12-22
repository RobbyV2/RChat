//! Remembered devices: after a sign-in with a code that asked to remember the device, the
//! device's secret skips the code next to the right password, for `two_factor_remember_days`
//! from then. Never for re-auth, recovery or a provider sign-in.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use rchat_identity::codes::{self, SecretKind, TokenKind};
use serde::Serialize;
use sqlx::Row;
use utoipa::ToSchema;

use super::Held;
use crate::api::reauth::AuthedSession;
use crate::api::{ApiError, ApiErrorBody, Settings, sessions};
use crate::db::{User, secret_key};
use crate::state::AppState;

/// The most devices an account remembers; the oldest goes.
pub const DEVICES_MAX: i64 = 20;

/// A device that skips the authenticator code.
#[derive(Serialize, Debug, PartialEq, Eq, ToSchema)]
pub struct TrustedDevice {
    /// The handle to forget it with.
    pub id: String,
    /// What the client called itself when it was remembered.
    pub label: String,
    /// When it was remembered (unix seconds).
    pub created_at: i64,
    /// When it last skipped the code (unix seconds); null before that.
    pub last_used_at: Option<i64>,
    /// When it stops skipping the code (unix seconds).
    pub expires_at: i64,
}

fn stored(secret: &str) -> Option<String> {
    (codes::secret_kind_of(secret) == Some(TokenKind::Secret(SecretKind::Trusted)))
        .then(|| secret_key(secret))
}

/// The stored key of `secret` when it is a live remembered device of `user`, who has codes on,
/// at `t`. Anything else is ignored: the sign-in goes on as if none was sent.
pub(crate) async fn remembered(
    state: &AppState,
    user: &User,
    secret: &str,
    t: i64,
) -> Result<Option<String>, ApiError> {
    let Some(key) = stored(secret) else {
        return Ok(None);
    };
    if user.totp_at.is_none() || Settings::cached(&state.db).await.two_factor_remember_days == 0 {
        return Ok(None);
    }
    let found: Option<String> = sqlx::query_scalar(
        "SELECT key FROM trusted_devices WHERE uid = $1 AND key = $2 AND expires_at > $3",
    )
    .bind(user.uid)
    .bind(&key)
    .bind(t)
    .fetch_optional(&state.db)
    .await?;
    Ok(found)
}

/// Marks the remembered device `key` of `uid` used at `t`; whether it still was one.
pub(crate) async fn used(
    conn: &mut sqlx::AnyConnection,
    uid: i64,
    key: &str,
    t: i64,
) -> Result<bool, ApiError> {
    let done = sqlx::query(
        "UPDATE trusted_devices SET last_used_at = $1 WHERE uid = $2 AND key = $3 AND expires_at > $1",
    )
    .bind(t)
    .bind(uid)
    .bind(key)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(done == 1)
}

/// Remembers this device for `uid` for `days` from `t`: its secret, shown once. The oldest go
/// past `DEVICES_MAX`.
pub(crate) async fn remember(
    conn: &mut sqlx::AnyConnection,
    uid: i64,
    days: i64,
    t: i64,
) -> Result<String, ApiError> {
    sqlx::query("DELETE FROM trusted_devices WHERE uid = $1 AND (expires_at <= $2 OR id NOT IN (SELECT id FROM trusted_devices WHERE uid = $1 AND expires_at > $2 ORDER BY created_at DESC, id DESC LIMIT $3))")
        .bind(uid)
        .bind(t)
        .bind(DEVICES_MAX - 1)
        .execute(&mut *conn)
        .await?;
    let secret = codes::new_secret(SecretKind::Trusted);
    sqlx::query("INSERT INTO trusted_devices(id, uid, key, label, created_at, expires_at) VALUES($1, $2, $3, $4, $5, $6)")
        .bind(crate::identity::random_id())
        .bind(uid)
        .bind(secret_key(&secret))
        .bind(sessions::RequestClient::label())
        .bind(t)
        .bind(t + days * 86400)
        .execute(&mut *conn)
        .await?;
    Ok(secret)
}

/// Forgets every remembered device of `uid`.
pub(crate) async fn forget_all(conn: &mut sqlx::AnyConnection, uid: i64) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM trusted_devices WHERE uid = $1")
        .bind(uid)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The live remembered devices of `uid` at `t`, newest first.
pub(crate) async fn count(
    conn: &mut sqlx::AnyConnection,
    uid: i64,
    t: i64,
) -> Result<i64, ApiError> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM trusted_devices WHERE uid = $1 AND expires_at > $2",
    )
    .bind(uid)
    .bind(t)
    .fetch_one(&mut *conn)
    .await?)
}

/// List remembered devices
///
/// The account's devices that skip the authenticator code next to the password, newest first.
/// Requires a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/me/trusted_devices", tag = "Account", operation_id = "trusted_devices_list", responses((status = 200, description = "The remembered devices", body = Vec<TrustedDevice>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "The token could not be checked (the database is unavailable). The session is not ended; retry later", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<Vec<TrustedDevice>>, ApiError> {
    let t = state.clock.unix();
    let mut held = Held::open(&state, &session).await?;
    let rows = sqlx::query("SELECT id, label, created_at, last_used_at, expires_at FROM trusted_devices WHERE uid = $1 AND expires_at > $2 ORDER BY created_at DESC, id DESC LIMIT $3")
        .bind(held.uid)
        .bind(t)
        .bind(DEVICES_MAX)
        .fetch_all(&mut *held.tx)
        .await?;
    let devices = rows
        .iter()
        .map(|row| {
            Ok(TrustedDevice {
                id: row.try_get(0)?,
                label: row.try_get(1)?,
                created_at: row.try_get(2)?,
                last_used_at: row.try_get(3)?,
                expires_at: row.try_get(4)?,
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    held.tx.commit().await?;
    Ok(Json(devices))
}

/// Forget every remembered device
///
/// Every device of the account asks for the authenticator code again. Requires a bearer token.
/// General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/me/trusted_devices", tag = "Account", responses((status = 200, description = "No device skips the code now", body = crate::api::OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "The database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn forget_every(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<crate::api::OkResp>, ApiError> {
    let mut held = Held::open(&state, &session).await?;
    forget_all(&mut held.tx, held.uid).await?;
    held.tx.commit().await?;
    Ok(crate::api::ok())
}

/// Forget a remembered device
///
/// The device `id` asks for the authenticator code again. An id that is not one of the account's
/// devices changes nothing. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/me/trusted_devices/{id}", tag = "Account", params(("id" = String, Path, description = "The device's handle")), responses((status = 200, description = "The device asks for the code again", body = crate::api::OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "The database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn forget_one(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<crate::api::OkResp>, ApiError> {
    let mut held = Held::open(&state, &session).await?;
    sqlx::query("DELETE FROM trusted_devices WHERE uid = $1 AND id = $2")
        .bind(held.uid)
        .bind(&id)
        .execute(&mut *held.tx)
        .await?;
    held.tx.commit().await?;
    Ok(crate::api::ok())
}
