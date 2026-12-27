//! The REST side of end-to-end encryption: accounts, devices and KeyPackages.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::api::{ApiError, Authed, bearer_token, unauthorized};
use crate::db::{Db, secret_key};
use crate::state::AppState;

pub mod annotations;
pub mod applications;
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
mod application_tests;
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

/// The site's `e2ee` switch, on. Only `E2eeOn::of` makes one, and every end-to-end encryption
/// route takes one (or an `E2eeDevice`, which holds one), so while the switch is off they all
/// answer the gate's uniform 404.
#[derive(Clone, Copy)]
pub struct E2eeOn(());

impl E2eeOn {
    pub(crate) async fn of(db: &Db) -> Result<E2eeOn, ApiError> {
        crate::e2ee::require_on(db).await.map(|()| E2eeOn(()))
    }
}

impl FromRequestParts<AppState> for E2eeOn {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<E2eeOn, ApiError> {
        let on = E2eeOn::of(&state.db).await?;
        crate::infrastructure::domains::caps::encryption_request(state, &parts.headers).await?;
        Ok(on)
    }
}

/// The encryption device the request's session is bound to, while the site's `e2ee` switch is
/// on. Only its row makes one, for a session `Authed` lets through.
pub struct E2eeDevice {
    pub id: String,
    pub username: String,
    pub state: String,
    application: Option<crate::e2ee::application::Access>,
    _on: E2eeOn,
}

impl E2eeDevice {
    fn from_grant(user: &crate::db::User, on: E2eeOn) -> Result<Self, ApiError> {
        let access = user
            .principal
            .grant()
            .and_then(|g| g.encryption.as_ref())
            .ok_or_else(|| ApiError::insufficient_scope("encrypted.read"))?;
        Ok(Self {
            id: access.device().to_owned(),
            username: user.username.clone(),
            state: "active".into(),
            application: Some(access.clone()),
            _on: on,
        })
    }

    pub(crate) async fn sender(
        db: &Db,
        user: &crate::db::User,
        token: &str,
    ) -> Result<Self, ApiError> {
        let on = E2eeOn::of(db).await?;
        crate::infrastructure::domains::caps::encryption(db, &user.username).await?;
        if let Some(grant) = user.principal.grant() {
            if !grant.scopes.contains("encrypted.send") {
                return Err(ApiError::insufficient_scope("encrypted.send"));
            }
            return Self::from_grant(user, on);
        }
        bound_device(db, on, token)
            .await?
            .filter(|d| d.username == user.username)
            .ok_or_else(|| ApiError::invalid(REGISTER_FIRST, "device"))
    }

    /// The switch this device was made under.
    pub(crate) fn on(&self) -> E2eeOn {
        self._on
    }

    /// The compliance member's own device, which no session holds.
    pub(crate) fn compliance(on: E2eeOn, id: String) -> E2eeDevice {
        E2eeDevice {
            id,
            username: "-".to_string(),
            state: "active".to_string(),
            application: None,
            _on: on,
        }
    }
}

impl FromRequestParts<AppState> for E2eeDevice {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<E2eeDevice, ApiError> {
        let on = E2eeOn::of(&state.db).await?;
        let Authed(user) = Authed::from_request_parts(parts, state).await?;
        crate::infrastructure::domains::caps::encryption(&state.db, &user.username).await?;
        if user.principal.grant().is_some() {
            let device = Self::from_grant(&user, on)?;
            let axum::extract::Path(params) = axum::extract::Path::<
                std::collections::HashMap<String, String>,
            >::from_request_parts(parts, state)
            .await
            .map_err(|_| crate::api::access::not_found())?;
            if let Some(gid) = params.get("gid")
                && !device.application.as_ref().is_some_and(|a| a.lists(gid))
            {
                return Err(crate::api::access::not_found());
            }
            return Ok(device);
        }
        let token = bearer_token(&parts.headers).ok_or_else(unauthorized)?;
        bound_device(&state.db, on, token)
            .await?
            .filter(|device| device.username == user.username)
            .ok_or_else(|| ApiError::invalid(REGISTER_FIRST, "device"))
    }
}

/// The id, account and state of the live device bound to the session of `token`.
async fn device_row(db: &Db, token: &str) -> sqlx::Result<Option<(String, String, String)>> {
    sqlx::query_as(
        "SELECT id, username, state FROM e2ee_devices WHERE session = $1 AND app_id IS NULL AND state <> 'revoked'",
    )
    .bind(secret_key(token))
    .fetch_optional(db)
    .await
}

/// The live device bound to the session of `token`.
pub(crate) async fn bound_device(
    db: &Db,
    on: E2eeOn,
    token: &str,
) -> sqlx::Result<Option<E2eeDevice>> {
    Ok(device_row(db, token)
        .await?
        .map(|(id, username, state)| E2eeDevice {
            id,
            username,
            state,
            application: None,
            _on: on,
        }))
}

/// The id of the live device bound to the session of `token`, whatever the switch: signing out
/// ends it either way.
pub(crate) async fn device_of_token(db: &Db, token: &str) -> sqlx::Result<Option<String>> {
    Ok(device_row(db, token).await?.map(|(id, _, _)| id))
}

/// A 32-byte key or signature half given as base64url without padding.
pub(crate) fn key32(text: &str, field: &str) -> Result<[u8; 32], ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| ApiError::invalid(format!("{field} must be a base64url key"), field))
}

/// A signature key of the encryption profile's suite, given as base64url without padding: a
/// device's, an account's or the service's.
pub(crate) struct SigKey {
    key: rchat_crypto::sig::VerifyingKey,
    bytes: Vec<u8>,
}

/// The text a signature that does not verify answers.
pub(crate) const BAD_SIG: &str = "That signature doesn't verify";

pub(crate) fn sig_key(text: &str, field: &str) -> Result<SigKey, ApiError> {
    let bytes = URL_SAFE_NO_PAD.decode(text).ok();
    let key = bytes
        .as_deref()
        .and_then(|b| rchat_e2ee::profile::key_of(b).ok());
    match (bytes, key) {
        (Some(bytes), Some(key)) => Ok(SigKey { key, bytes }),
        _ => Err(ApiError::invalid(
            format!("{field} must be a base64url key"),
            field,
        )),
    }
}

impl SigKey {
    /// The key with its suite id.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Checks that `sig` (base64url) is this key's signature over `msg`. Refusals name `field`.
    pub(crate) fn check(&self, msg: &[u8], sig: &str, field: &str) -> Result<(), ApiError> {
        let sig = URL_SAFE_NO_PAD
            .decode(sig)
            .ok()
            .and_then(|s| rchat_crypto::sig::Signature::decode(&s).ok())
            .ok_or_else(|| {
                ApiError::invalid(format!("{field} must be a base64url signature"), field)
            })?;
        match self.key.verify(msg, &sig) {
            Ok(_) => Ok(()),
            Err(_) => Err(ApiError::invalid(BAD_SIG, field)),
        }
    }
}

/// A key a device is sealed to, of the encryption profile's suite, given as base64url without
/// padding. Answers it with its suite id.
pub(crate) fn kem_key(text: &str, field: &str) -> Result<Vec<u8>, ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .filter(|b| {
            rchat_crypto::kem::EncapsulationKey::decode(b)
                .is_ok_and(|k| k.suite() == rchat_e2ee::profile::KEY_SUITE)
        })
        .ok_or_else(|| ApiError::invalid(format!("{field} must be a base64url key"), field))
}

/// Whether `text` is a device id: 32 lowercase hex characters.
pub(crate) fn device_id_ok(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}
