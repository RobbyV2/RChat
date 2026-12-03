//! The REST side of end-to-end encryption: accounts, devices and KeyPackages.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::Row;

use crate::api::{ApiError, Authed, bearer_token, unauthorized};
use crate::db::{Db, secret_key};
use crate::state::AppState;

pub mod annotations;
pub mod backup;
pub mod compliance;
pub mod devices;
pub mod external;
pub mod groups;
pub mod send;
pub mod spaces;
pub mod upkeep;
pub mod welcomes;

#[cfg(test)]
mod annotation_tests;
#[cfg(test)]
mod approval_tests;
#[cfg(test)]
mod backup_tests;
#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod compliance_tests;
#[cfg(test)]
mod deletion_tests;
#[cfg(test)]
mod driver_tests;
#[cfg(test)]
mod external_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod frank_tests;
#[cfg(test)]
mod group_tests;
#[cfg(test)]
mod load_tests;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
mod send_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod upkeep_tests;
#[cfg(test)]
mod welcome_tests;

const REGISTER_FIRST: &str = "Register this device first";

/// The encryption device the request's session is bound to. Only its row makes one, for a
/// session `Authed` lets through.
pub struct E2eeDevice {
    pub id: String,
    pub username: String,
    pub state: String,
}

impl FromRequestParts<AppState> for E2eeDevice {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<E2eeDevice, ApiError> {
        let Authed(user) = Authed::from_request_parts(parts, state).await?;
        let token = bearer_token(&parts.headers).ok_or_else(unauthorized)?;
        bound_device(&state.db, token)
            .await?
            .filter(|device| device.username == user.username)
            .ok_or_else(|| ApiError::invalid(REGISTER_FIRST, "device"))
    }
}

/// The live device bound to the session of `token`.
pub(crate) async fn bound_device(db: &Db, token: &str) -> sqlx::Result<Option<E2eeDevice>> {
    sqlx::query(
        "SELECT id, username, state FROM e2ee_devices WHERE session = $1 AND state <> 'revoked'",
    )
    .bind(secret_key(token))
    .fetch_optional(db)
    .await?
    .map(|r| {
        Ok(E2eeDevice {
            id: r.try_get(0)?,
            username: r.try_get(1)?,
            state: r.try_get(2)?,
        })
    })
    .transpose()
}

/// The id of the live device bound to the session of `token`.
pub(crate) async fn device_of_token(db: &Db, token: &str) -> sqlx::Result<Option<String>> {
    Ok(bound_device(db, token).await?.map(|d| d.id))
}

/// A 32-byte key or signature half given as base64url without padding.
pub(crate) fn key32(text: &str, field: &str) -> Result<[u8; 32], ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| ApiError::invalid(format!("{field} must be a base64url key"), field))
}

/// A 64-byte Ed25519 signature given as base64url without padding.
pub(crate) fn sig64(text: &str, field: &str) -> Result<[u8; 64], ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|b| <[u8; 64]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| ApiError::invalid(format!("{field} must be a base64url signature"), field))
}

/// Whether `text` is a device id: 32 lowercase hex characters.
pub(crate) fn device_id_ok(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}
