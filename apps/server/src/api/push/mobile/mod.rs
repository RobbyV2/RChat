//! Device tokens from the operator's own Android and iOS applications.
pub(super) mod provider;
use super::{
    device_key,
    policy::Options,
    subscriptions::{self, Device, Registration},
};
use crate::{
    api::{ApiError, reauth::AuthedSession},
    crypt,
    state::AppState,
};
use axum::{Json, extract::State};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
pub(crate) use provider::Providers;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

/// Native service used by a mobile application for remote notifications.
#[derive(Deserialize, Serialize, ToSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum MobileTransport {
    /// Apple Push Notification service on iOS.
    Apns,
    /// Firebase Cloud Messaging on Android.
    Fcm,
}
impl MobileTransport {
    fn name(self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
        }
    }
}

/// Application identifiers accepted by this site's configured mobile push services.
#[derive(Serialize, ToSchema, Default)]
pub struct MobileApplications {
    /// Apple bundle identifier accepted by the site, when iOS delivery is enabled.
    pub apns: Option<String>,
    /// Firebase project identifier accepted by the site, when Android delivery is enabled.
    pub fcm: Option<String>,
}
impl Providers {
    pub(crate) fn applications(&self, enabled: bool) -> MobileApplications {
        if !enabled {
            return MobileApplications::default();
        }
        MobileApplications {
            apns: self.application("apns").map(str::to_owned),
            fcm: self.application("fcm").map(str::to_owned),
        }
    }
}

/// Registration returned by the notification service for an opted-in mobile application.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterMobile {
    /// Random handle for this account and installation.
    pub device: String,
    /// Device name shown in the signed-in account's notification settings.
    pub label: String,
    /// Service that issued this application's device token.
    pub provider: MobileTransport,
    /// Apple bundle identifier or Firebase project identifier of the installed application.
    pub application: String,
    /// APNs device token or registered Firebase installation ID. The site never returns this value.
    pub token: String,
    /// Allow message previews on this device when the site permits them.
    #[serde(default)]
    pub previews: bool,
    /// Allow audible notifications on this device.
    #[serde(default = "subscriptions::sound_on")]
    pub sound: bool,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Credential {
    application: String,
    token: String,
}
impl Credential {
    fn aad(owner: &str, device: &str) -> Vec<u8> {
        crypt::row_aad(
            "push_subscriptions",
            "mobile_attachment",
            &format!("{owner}/{device}"),
            1,
        )
    }
    pub(super) fn open(key: &crypt::Key, owner: &str, device: &str, bytes: &[u8]) -> Option<Self> {
        let plain =
            zeroize::Zeroizing::new(crypt::open(key, &Self::aad(owner, device), bytes).ok()?);
        serde_json::from_slice(&plain).ok()
    }
    pub(super) async fn deliver(
        &self,
        providers: &Providers,
        transport: &str,
        notice: provider::Notice<'_>,
        options: provider::SendOptions,
    ) -> provider::Sent {
        if providers.application(transport) != Some(&self.application) {
            return provider::Sent::Drop;
        }
        providers
            .send(transport, &self.token, notice, options)
            .await
    }
}

/// Register a mobile push device
///
/// Attaches the opted-in application to this sign-in. Re-register its handle after the operating system rotates the device token.
#[utoipa::path(post,path="/api/v1/me/push/mobile",tag="Push",operation_id="register_mobile_push",request_body=RegisterMobile,responses((status=200,description="Registered or refreshed mobile device",body=Device),(status=400,description="Invalid device, token or application identifier",body=crate::api::ApiErrorBody),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=403,description="The site has not enabled this application",body=crate::api::ApiErrorBody),(status=409,description="Account device limit reached",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn register_mobile(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<RegisterMobile>,
) -> Result<Json<Device>, ApiError> {
    let options = Options::load(&state.db).await?;
    options.require()?;
    let provider = req.provider.name();
    if !options.mobile || state.push.mobile.application(provider) != Some(req.application.as_str())
    {
        return Err(ApiError::off_site(
            axum::http::StatusCode::FORBIDDEN,
            "This site has not enabled notifications for this application",
            &rchat_settings::items::PUSH_MOBILE,
        ));
    }
    if !provider::device_token(provider, &req.token) {
        return Err(ApiError::invalid(
            "Invalid application device token",
            "token",
        ));
    }
    let hash = B64.encode(Sha256::digest(format!(
        "{provider}\0{}\0{}",
        req.application, req.token
    )));
    let service = match req.provider {
        MobileTransport::Apns => "APNs",
        MobileTransport::Fcm => "FCM",
    };
    let bytes = zeroize::Zeroizing::new(
        serde_json::to_vec(&Credential {
            application: req.application,
            token: req.token,
        })
        .expect("mobile registration"),
    );
    let sealed = crypt::seal(
        1,
        &device_key(&state.db).await?,
        &Credential::aad(&session.user.username, &req.device),
        &bytes,
    );
    subscriptions::store(
        &state,
        session,
        &options,
        Registration {
            device: req.device,
            label: req.label,
            transport: provider,
            service: service.to_owned(),
            hash,
            attachment: sealed,
            previews: req.previews,
            sound: req.sound,
            expires_at: None,
        },
    )
    .await
    .map(Json)
}
