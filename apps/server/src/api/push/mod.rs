//! Account-owned device registrations, notification rules and background delivery.
mod crypto;
mod delivery;
pub(crate) mod mobile;
mod retry;
pub use mobile::{MobileApplications, MobileTransport, RegisterMobile, register_mobile};
pub(crate) mod peer_wake;
pub(super) mod policy;
pub(super) mod subscriptions;
pub(crate) use delivery::{call, friend, message, reaction, work};

use crate::{api::ApiError, crypt, db::Db, state::AppState};
use axum::{Json, extract::State};
pub use policy::{PushDocument, PushKinds, QuietHours, RulesResponse, UpdateRules};
use serde::Serialize;
pub use subscriptions::{Device, RegisterDevice};
use utoipa::ToSchema;

pub(crate) fn new_vapid_key() -> anyhow::Result<String> {
    crypto::Vapid::generate()
        .ok_or_else(|| anyhow::anyhow!("Could not generate a Web Push signing key"))
}

#[derive(Default)]
pub(crate) struct Runtime {
    pub(crate) configured_key: Option<crate::secret::Secret>,
    pub(crate) mobile: mobile::Providers,
    pub(super) wake: tokio::sync::Notify,
    #[cfg(test)]
    pub(super) receiver: Option<crate::net_guard::AllowedHost>,
}

impl Runtime {
    pub(crate) fn with_key(key: crate::secret::Secret) -> anyhow::Result<Self> {
        anyhow::ensure!(
            crypto::Vapid::read(key.expose()).is_some(),
            "PUSH_VAPID_KEY must be a base64url P-256 private key in PKCS8 DER"
        );
        Ok(Self {
            configured_key: Some(key),
            ..Default::default()
        })
    }
}

async fn vapid(state: &AppState) -> Result<crypto::Vapid, ApiError> {
    let stored;
    let key = match &state.push.configured_key {
        Some(key) => key.expose().as_str(),
        None => {
            stored = crypt::secrets::secret_setting(&state.db, crypt::secrets::PUSH_VAPID).await?;
            &stored
        }
    };
    crypto::Vapid::read(key)
        .ok_or_else(|| ApiError::unavailable("The site push signing key is unavailable", None))
}

async fn device_key(db: &Db) -> Result<crypt::Key, ApiError> {
    let value = crypt::secrets::secret_setting(db, crypt::secrets::PUSH_DEVICES).await?;
    let mut key = crypt::Key::new([0; 32]);
    hex::decode_to_slice(value.as_str(), key.as_mut())
        .map_err(|_| ApiError::unavailable("The device registration key is unavailable", None))?;
    Ok(key)
}

/// Public Web Push settings for a site.
#[derive(Serialize, ToSchema)]
pub struct PushConfig {
    /// Site background notification switch.
    pub enabled: bool,
    /// Whether this site permits a device to opt into text previews.
    pub previews_allowed: bool,
    /// Whether this site can seal a browser preview to the device's registered key.
    #[serde(default)]
    pub sealed_previews: bool,
    /// Base64url uncompressed P-256 public key to pass as applicationServerKey when subscribing.
    pub public_key: Option<String>,
    /// Supported mobile application identifiers for this site. An unavailable provider has no identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile: Option<MobileApplications>,
}

/// Read site push configuration
///
/// Returns the site policy and the application server public key used to subscribe a browser.
#[utoipa::path(get, path="/api/v1/push/config", tag="Push", operation_id="push_config", responses((status=200, description="Site choices and browser application server key", body=PushConfig), (status=503, description="Signing key unavailable", body=super::ApiErrorBody)))]
pub async fn config(State(state): State<AppState>) -> Result<Json<PushConfig>, ApiError> {
    let options = policy::Options::load(&state.db).await?;
    let public_key = if options.enabled {
        Some(vapid(&state).await?.public())
    } else {
        None
    };
    Ok(Json(PushConfig {
        enabled: options.enabled,
        previews_allowed: options.previews,
        sealed_previews: true,
        public_key,
        mobile: Some(
            state
                .push
                .mobile
                .applications(options.enabled && options.mobile),
        ),
    }))
}

pub use policy::{get_rules, put_rules};
pub use subscriptions::{list_devices, register_device, remove_device};

#[cfg(test)]
mod tests;
