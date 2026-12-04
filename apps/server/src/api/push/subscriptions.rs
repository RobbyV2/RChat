use super::{crypto::Keys, device_key, policy::Options};
use crate::{
    api::{ApiError, Authed, OkResp, access, ok},
    crypt, net_guard,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_crypto::kem::EncapsulationKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::time::Duration;
use url::Url;
use utoipa::ToSchema;

/// Browser subscription and local choices for a device owned by the signed-in account.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterDevice {
    /// Random device handle stored by the browser for this account and site (8 to 80 ASCII letters, digits, dashes or underscores).
    pub device: String,
    /// Device name shown to the signed-in account.
    pub label: String,
    /// HTTPS browser push service capability URL.
    pub endpoint: String,
    /// Browser subscription keys as unpadded base64url.
    pub p256dh: String,
    /// Base64url authentication secret from the browser subscription.
    pub auth: String,
    #[serde(default)]
    /// Allow visible message previews on this device when site policy permits them.
    pub previews: bool,
    #[serde(default = "sound_on")]
    /// Allow audible notifications on this device.
    pub sound: bool,
    /// Browser subscription expiration in Unix seconds, if supplied by the browser.
    pub expires_at: Option<i64>,
    /// Key this device's message previews are sealed to: an `h1` encapsulation key with its suite id, as unpadded base64url. A device without one gets notices without previews.
    #[serde(default)]
    pub kem: Option<String>,
}
pub(super) fn sound_on() -> bool {
    true
}

/// Public details of one of the account's registered devices.
#[derive(Serialize, ToSchema)]
#[schema(as = PushDevice)]
pub struct Device {
    /// Account-local public handle. DELETE this handle to stop this device.
    pub id: String,
    /// Device name shown to the signed-in account.
    pub label: String,
    /// Relay origin. The private endpoint path and keys are never returned.
    pub service: String,
    /// Allow visible message previews on this device when site policy permits them.
    pub previews: bool,
    /// Allow audible notifications on this device.
    pub sound: bool,
    /// Unix time in seconds when the device first registered.
    pub created_at: i64,
    /// Unix time in seconds of the last delivery accepted by this relay.
    pub last_ok: Option<i64>,
    /// Optional Unix time in seconds when the browser subscription expires.
    pub expires_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Attachment {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem: Option<String>,
}

impl Attachment {
    /// The key the device's previews are sealed to, if it gave one.
    pub(super) fn preview_key(&self) -> Option<EncapsulationKey> {
        let raw = B64.decode(self.kem.as_deref()?).ok()?;
        EncapsulationKey::decode(&raw)
            .ok()
            .filter(|k| k.suite() == rchat_e2ee::profile::KEY_SUITE)
    }
    fn seal(&self, key: &crypt::Key, owner: &str, device: &str) -> Vec<u8> {
        let aad = crypt::row_aad(
            "push_subscriptions",
            "attachment",
            &format!("{owner}/{device}"),
            1,
        );
        crypt::seal(
            1,
            key,
            &aad,
            &serde_json::to_vec(self).expect("push endpoint"),
        )
    }
    pub(super) fn open(key: &crypt::Key, owner: &str, device: &str, bytes: &[u8]) -> Option<Self> {
        let aad = crypt::row_aad(
            "push_subscriptions",
            "attachment",
            &format!("{owner}/{device}"),
            1,
        );
        let plain = zeroize::Zeroizing::new(crypt::open(key, &aad, bytes).ok()?);
        serde_json::from_slice(&plain).ok()
    }
}

pub(super) async fn checked(
    state: &AppState,
    options: &Options,
    endpoint: &str,
) -> Result<(Url, net_guard::Checked), ApiError> {
    let invalid = || ApiError::invalid("Invalid push service endpoint", "endpoint");
    if endpoint.len() > 2048 {
        return Err(invalid());
    }
    let url = Url::parse(endpoint).map_err(|_| invalid())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
    {
        return Err(invalid());
    }
    let host = url.host_str().ok_or_else(invalid)?;
    if !options.services.is_empty()
        && !options
            .services
            .iter()
            .any(|s| s == host || s == url.origin().ascii_serialization().as_str())
    {
        return Err(ApiError::invalid(
            "Your site does not allow this push service",
            "endpoint",
        ));
    }
    let mut policy = crate::api::webhooks::previews_policy();
    policy.http = net_guard::Http::Never;
    for own in [
        &state.instance.public_url,
        &state.instance.api_url,
        &state.instance.ws_url,
    ]
    .into_iter()
    .flatten()
    {
        if let Some(host) = own.host_str() {
            policy
                .own_hosts
                .push(host.to_ascii_lowercase().trim_end_matches('.').to_owned());
        }
        if let Some(url::Host::Ipv4(ip)) = own.host() {
            policy.own.push(ip.into());
        }
        if let Some(url::Host::Ipv6(ip)) = own.host() {
            policy.own.push(ip.into());
        }
    }
    #[cfg(test)]
    if let Some(host) = &state.push.receiver {
        policy.http = net_guard::Http::AllowedHostsOnly;
        policy.web_ports_only = false;
        policy.allowed.push(host.clone());
    }
    let lookup = || ApiError::unavailable("The push service could not be resolved", None);
    let checked = tokio::time::timeout(Duration::from_secs(4), net_guard::check(&url, &policy))
        .await
        .map_err(|_| lookup())?
        .map_err(|e| {
            if e == net_guard::Refusal::Lookup {
                lookup()
            } else {
                invalid()
            }
        })?;
    Ok((url, checked))
}

fn device(row: sqlx::any::AnyRow) -> Result<Device, sqlx::Error> {
    Ok(Device {
        id: row.try_get("device")?,
        label: row.try_get("label")?,
        service: row.try_get("service")?,
        previews: row.try_get::<i64, _>("previews")? != 0,
        sound: row.try_get::<i64, _>("sound")? != 0,
        created_at: row.try_get("created_at")?,
        last_ok: row.try_get("last_ok")?,
        expires_at: row.try_get("expires_at")?,
    })
}

/// List registered push devices
///
/// Returns the account's unexpired device registrations with their public relay origins.
#[utoipa::path(get,path="/api/v1/me/push/subscriptions",tag="Push",operation_id="push_subscriptions",responses((status=200,description="Devices registered by this account, newest first",body=Vec<Device>),(status=401,description="Sign in required",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn list_devices(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let rows = sqlx::query(
        "SELECT device, label, service, previews, sound, created_at, last_ok, expires_at
         FROM push_subscriptions
         WHERE username=$1
         AND (expires_at IS NULL OR expires_at>$2)
         ORDER BY created_at DESC, id DESC",
    )
    .bind(user.username)
    .bind(state.clock.unix())
    .fetch_all(&state.db)
    .await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(
            rows.into_iter()
                .map(device)
                .collect::<Result<Vec<_>, _>>()?,
        ),
    ))
}

/// Register a push device
///
/// Binds a browser subscription to this sign-in. Re-register the same device to refresh its subscription or choices.
#[utoipa::path(post,path="/api/v1/me/push/subscriptions",tag="Push",operation_id="register_push_subscription",request_body=RegisterDevice,responses((status=200,description="New or refreshed device registration",body=Device),(status=400,description="Invalid device, subscription, or relay",body=crate::api::ApiErrorBody),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=403,description="Disabled by the site",body=crate::api::ApiErrorBody),(status=409,description="Device limit reached",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn register_device(
    State(state): State<AppState>,
    crate::api::reauth::AuthedSession(session): crate::api::reauth::AuthedSession,
    Json(req): Json<RegisterDevice>,
) -> Result<Json<Device>, ApiError> {
    let now = state.clock.unix();
    let options = Options::load(&state.db).await?;
    options.require()?;
    validate_device(&req.device, &req.label)?;
    if req.expires_at.is_some_and(|n| n <= now) {
        return Err(ApiError::invalid(
            "The browser subscription has expired",
            "expires_at",
        ));
    }
    if req.p256dh.len() > 100
        || req.auth.len() > 32
        || !Keys::parse(&req.p256dh, &req.auth).is_some_and(|k| k.valid())
    {
        return Err(ApiError::invalid(
            "Invalid browser subscription keys",
            "p256dh",
        ));
    }
    if let Some(kem) = &req.kem {
        crate::api::e2ee::kem_key(kem, "kem")?;
    }
    let (url, _) = checked(&state, &options, &req.endpoint).await?;
    let service = url.origin().ascii_serialization();
    let hash = B64.encode(Sha256::digest(url.as_str().as_bytes()));
    let attachment = Attachment {
        endpoint: url.into(),
        p256dh: req.p256dh,
        auth: req.auth,
        kem: req.kem,
    }
    .seal(
        &device_key(&state.db).await?,
        &session.user.username,
        &req.device,
    );
    store(
        &state,
        session,
        &options,
        Registration {
            device: req.device,
            label: req.label,
            transport: "web",
            hash,
            service,
            attachment,
            expires_at: req.expires_at,
            previews: req.previews,
            sound: req.sound,
        },
    )
    .await
    .map(Json)
}

fn validate_device(device: &str, label: &str) -> Result<(), ApiError> {
    if !(8..=80).contains(&device.len())
        || !device
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiError::invalid("Invalid device handle", "device"));
    }
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 64 || label.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "Choose a device name up to 64 characters",
            "label",
        ));
    }
    Ok(())
}

pub(super) struct Registration {
    pub device: String,
    pub label: String,
    pub transport: &'static str,
    pub hash: String,
    pub service: String,
    pub attachment: Vec<u8>,
    pub expires_at: Option<i64>,
    pub previews: bool,
    pub sound: bool,
}

pub(super) async fn store(
    state: &AppState,
    session: crate::api::reauth::Session,
    options: &Options,
    req: Registration,
) -> Result<Device, ApiError> {
    validate_device(&req.device, &req.label)?;
    let user = session.user;
    let session_key = crate::db::secret_key(&session.token);
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    // Serialize device replacement and cap checks for this account on both databases.
    sqlx::query("UPDATE users SET username=username WHERE username=$1")
        .bind(&user.username)
        .execute(&mut *tx)
        .await?;
    let (born, used) = state.limits.session_cutoffs(now);
    let current:Option<i64>=sqlx::query_scalar("SELECT created_at FROM tokens WHERE token=$1 AND username=$2 AND created_at>=$3 AND (created_at>=$4 OR last_used_at>=$4)").bind(&session_key).bind(&user.username).bind(born).bind(used).fetch_optional(&mut *tx).await?;
    if current.is_none() {
        return Err(access::unauthorized());
    }
    sqlx::query(
        "DELETE
         FROM push_subscriptions
         WHERE username=$1
         AND ((expires_at IS NOT NULL AND expires_at<=$2) OR (endpoint_hash=$3 AND device<>$4))",
    )
    .bind(&user.username)
    .bind(now)
    .bind(&req.hash)
    .bind(&req.device)
    .execute(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM push_subscriptions WHERE username=$1 AND device<>$2",
    )
    .bind(&user.username)
    .bind(&req.device)
    .fetch_one(&mut *tx)
    .await?;
    if count >= options.devices {
        return Err(ApiError::conflict(
            axum::http::StatusCode::CONFLICT,
            "Remove a device before adding another",
        ));
    }
    // Peer acceptances belong to the sign-in that enrolled the identity. A new sign-in
    // reusing this local device handle must supply its own signed roster.
    sqlx::query("DELETE FROM push_wake_routes WHERE subscription IN (SELECT id FROM push_subscriptions WHERE username=$1 AND device=$2 AND session_key<>$3)")
        .bind(&user.username).bind(&req.device).bind(&session_key).execute(&mut *tx).await?;
    // Jobs for the old endpoint must not migrate to a replacement registration.
    sqlx::query(
        "DELETE
         FROM push_jobs
         WHERE subscription IN (SELECT id
         FROM push_subscriptions
         WHERE username=$1 AND device=$2 AND (endpoint_hash<>$3 OR session_key<>$4))",
    )
    .bind(&user.username)
    .bind(&req.device)
    .bind(&req.hash)
    .bind(&session_key)
    .execute(&mut *tx)
    .await?;
    let row=sqlx::query("INSERT INTO push_subscriptions(username, device, endpoint_hash, service, attachment, label, previews,
         sound, created_at, expires_at, session_key, transport) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT(username, device) DO UPDATE SET session_key=excluded.session_key, transport=excluded.transport,
         endpoint_hash=excluded.endpoint_hash, service=excluded.service, attachment=excluded.attachment,
         label=excluded.label, previews=excluded.previews, sound=excluded.sound,
         expires_at=excluded.expires_at, last_ok=CASE WHEN
         push_subscriptions.endpoint_hash=excluded.endpoint_hash THEN push_subscriptions.last_ok ELSE NULL END
         RETURNING device, label, service, previews, sound, created_at, last_ok, expires_at")
        .bind(&user.username).bind(&req.device).bind(req.hash).bind(req.service).bind(req.attachment).bind(req.label.trim()).bind(i64::from(req.previews && options.previews)).bind(i64::from(req.sound)).bind(now).bind(req.expires_at).bind(session_key).bind(req.transport).fetch_one(&mut *tx).await?;
    let data = device(row)?;
    tx.commit().await?;
    Ok(data)
}

/// Remove a push device
///
/// Stops notifications for this device and removes any deliveries still pending for it.
#[utoipa::path(delete,path="/api/v1/me/push/subscriptions/{id}",tag="Push",operation_id="delete_push_subscription",params(("id"=String,Path,description="Account-local device handle")),responses((status=200,description="Removed",body=OkResp),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=404,description="No such device on this account",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn remove_device(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let result = sqlx::query("DELETE FROM push_subscriptions WHERE username=$1 AND device=$2")
        .bind(user.username)
        .bind(id)
        .execute(&state.db)
        .await?;
    if result.rows_affected() == 0 {
        return Err(access::not_found());
    }
    Ok(ok())
}
