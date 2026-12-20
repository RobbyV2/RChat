//! The credential a browser carries in a cookie to load a session's files, preview pictures and
//! API docs directly: not the session's bearer token, and good for nothing else.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, header};
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha2::Sha256;
use utoipa::ToSchema;

use crate::api::reauth::AuthedSession;
use crate::api::{ApiError, ApiErrorBody, bearer_token, user_for_handle, user_for_token};
use crate::db::{Db, User, secret_key};
use crate::state::AppState;

/// The cookie's name.
pub const COOKIE: &str = "rchat_media";
/// Days a credential stays good. It is made for the day it is asked, so the tabs of one session
/// get the same one.
const DAYS: i64 = 7;

/// A credential for one session.
#[derive(Serialize, ToSchema)]
pub struct MediaCookie {
    /// The cookie's value: `m1.<session handle>.<until>.<MAC>`.
    pub credential: String,
    /// When it stops working, in Unix seconds.
    pub expires_at: i64,
}

async fn mac(db: &Db, handle: &str, until: i64) -> Result<String, ApiError> {
    let pepper = crate::db::pepper(db).await?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&pepper).map_err(ApiError::internal)?;
    mac.update(format!("media-cookie\n{handle}\n{until}").as_bytes());
    Ok(hex::encode(&mac.finalize().into_bytes()[..16]))
}

/// The session handle a good credential `value` names at `now`.
async fn handle_of(db: &Db, value: &str, now: i64) -> Result<Option<String>, ApiError> {
    let mut parts = value.split('.');
    let (Some("m1"), Some(handle), Some(until), Some(tag), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Ok(None);
    };
    let Ok(until) = until.parse::<i64>() else {
        return Ok(None);
    };
    let want = mac(db, handle, until).await?;
    let same: bool = subtle::ConstantTimeEq::ct_eq(want.as_bytes(), tag.as_bytes()).into();
    Ok((same && until >= now).then(|| handle.to_owned()))
}

/// The account a request to a file, a preview picture or the API docs comes from: the bearer
/// token when it carries one, else the media credential in its cookie, else none.
pub(crate) async fn reader(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<User>, ApiError> {
    if let Some(token) = bearer_token(headers) {
        if let Some(kind) = crate::api::oauth::principal::kind(token) {
            let resolved = crate::api::oauth::principal::resolve(state, token, kind)
                .await?
                .ok_or_else(crate::api::unauthorized)?;
            return Ok(Some(resolved.user));
        }
        return user_for_token(state, token).await;
    }
    let Some(value) = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|part| {
            part.trim()
                .strip_prefix(COOKIE)
                .and_then(|v| v.strip_prefix('='))
        })
    else {
        return Ok(None);
    };
    match handle_of(&state.db, value, state.clock.unix()).await? {
        Some(handle) => user_for_handle(state, &handle).await,
        None => Ok(None),
    }
}

/// Get a media credential
///
/// A credential for this session that the web app keeps in a cookie named `rchat_media`, so the
/// browser loads this account's files (`GET /api/v1/media/{id}`), preview pictures and the API
/// docs without the session token. It opens nothing else, ends with the session, and is good for
/// up to 8 days; the tabs of one session asking on one day get the same one. Requires a bearer
/// token. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/me/media_cookie", tag = "Account", responses((status = 200, description = "The credential and when it ends", body = MediaCookie), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn media_cookie(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<MediaCookie>, ApiError> {
    let handle: Option<String> =
        sqlx::query_scalar("SELECT session_id FROM tokens WHERE token = $1")
            .bind(secret_key(&session.token))
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let handle = handle.ok_or_else(crate::api::unauthorized)?;
    let until = (state.clock.unix().div_euclid(86_400) + DAYS + 1) * 86_400;
    let tag = mac(&state.db, &handle, until).await?;
    Ok(Json(MediaCookie {
        credential: format!("m1.{handle}.{until}.{tag}"),
        expires_at: until,
    }))
}

#[cfg(test)]
mod tests;
