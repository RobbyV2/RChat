//! Encryption accounts, devices, session binding and KeyPackages.

use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use rchat_e2ee::codec::{Kind, account_bytes, bind_bytes, cert_bytes, replace_bytes, rotate_bytes};
use rchat_e2ee::device::application::{self, Application, ApplicationKeys, ChatList, SignedChats};
use serde::{Deserialize, Serialize};
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::{BAD_SIG, SigKey, device_id_ok, kem_key, key32, sig_key};
use crate::api::access::resolve_e2ee_peer;
use crate::api::reauth::{AuthedSession, Purpose, ReAuth, ReAuthBody, Session, check};
use crate::api::{ApiError, ApiErrorBody, Authed, NEXT_CURSOR, decode_cursor, encode_cursor};
use crate::db::{Db, secret_key};
use crate::e2ee::keypackages::{self, Owner};
use crate::limits::bucket::Policy;
use crate::limits::shared::Rate;
use crate::state::AppState;
use crate::ws::WsEvent;
use rchat_settings::items as st;

const PAGE: i64 = 50;
/// Most KeyPackages one request uploads.
pub const UPLOAD_MAX: usize = 32;
/// Seconds a bind challenge lasts.
pub const CHALLENGE_SECS: i64 = 300;
/// Most characters of a device label.
pub const LABEL_MAX: usize = 64;
const DAY: f64 = 86_400.0;

const IDENTITY_CHANGED: &str = "Identity changed. Try again.";
const DEVICE_TAKEN: &str = "Device already registered";
const TOO_MANY_DEVICES: &str = "Too many devices";
const TOO_MANY_CHANGES: &str = "Too many device changes today. Try again tomorrow.";
const TOO_MANY_BINDS: &str = "Too many sign-ins on this device today. Try again tomorrow.";
const BAD_CHALLENGE: &str = "That challenge expired. Try again.";
const UNKNOWN_DEVICE: &str = "Unknown device";
const NOT_FIRST: &str = "Approve this device from one of your devices";
const NOT_APPROVED: &str = "Approve this device first";
const OLDER_RECORD: &str = "That record is older than the stored one";
const TOO_MANY_PACKAGES: &str = "Too many KeyPackages";

static CHANGES: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_device_changes", 100_000));
static BINDS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_binds", 100_000));

fn per_day(n: u32) -> Policy {
    Policy::Tokens {
        burst: f64::from(n),
        per_sec: f64::from(n) / DAY,
    }
}

/// A device certificate: the account identity key's signature over `lp("rchat device cert v2")
/// || u8 kind || lp(username) || lp(device_id) || lp(signature_pub) || lp(history_pub) || u64
/// issued_at || u32 identity_seq`, where `lp` is a big-endian u16 length and the bytes, keys
/// carry their suite id, `kind` is `d` for an account device, and integers are big-endian.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Cert {
    /// Version 2 binds the application's registered id and name after the device keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u8>,
    /// Registered application identified by a version 2 certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<Application>,
    /// Unix seconds when it was signed.
    pub issued_at: i64,
    /// The `identity_seq` of the key that signed it.
    pub identity_seq: i64,
    /// The signature, with its suite id, base64url without padding.
    pub sig: String,
}

impl Cert {
    pub(super) fn verify_application(
        &self,
        username: &str,
        keys: &ApplicationKeys,
        chats: &SignedChats,
        public: &str,
        seq: i64,
    ) -> Result<application::Verified, ApiError> {
        let bad = || ApiError::invalid(BAD_SIG, "cert");
        if self.identity_seq != seq {
            return Err(bad());
        }
        let cert = rchat_e2ee::device::api::Cert {
            v: self.v,
            app: self.app.clone(),
            issued_at: u64::try_from(self.issued_at).map_err(|_| bad())?,
            identity_seq: u32::try_from(seq).map_err(|_| bad())?,
            sig: self.sig.clone(),
        };
        application::verify(username, keys, &cert, chats, public).ok_or_else(bad)
    }
}

/// An encryption device.
#[derive(Serialize, ToSchema)]
pub struct Device {
    /// For an application device, the group and channel list signed by its account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_list: Option<SignedChats>,
    /// 32 lowercase hex characters.
    #[schema(example = "6f1c0e3a9b2d4f5a8c7e1d0b3a2f4e5d")]
    pub id: String,
    /// The account's username; `-` for guests and the compliance member.
    pub username: String,
    /// `device`, `guest` or `compliance`.
    pub kind: String,
    /// The device's MLS signature key with its suite id (Ed25519 and ML-DSA-65; a bare Ed25519
    /// key for a device made before them), base64url without padding.
    pub signature_pub: String,
    /// The device's history key with its suite id (X-Wing; a bare X25519 key for a device made
    /// before it), base64url without padding.
    pub history_pub: String,
    /// Its certificate by the account identity key; `null` while it is pending.
    pub cert: Option<Cert>,
    /// Its name, shown only to its own account; `null` for others.
    pub label: Option<String>,
    /// `pending`, `active` or `revoked`.
    pub state: String,
    /// Why it was revoked: `signout`, `lost`, `retired`, `idle`, `deleted` or `replaced`.
    pub revoked_reason: Option<String>,
    /// Unix seconds when it was registered.
    pub created_at: i64,
    /// Unix seconds when it was approved.
    pub approved_at: Option<i64>,
    /// Unix seconds when it was revoked.
    pub revoked_at: Option<i64>,
}

const DEVICE_COLS: &str = "id, username, kind, signature_pub, history_pub, cert, label, state, revoked_reason, created_at, approved_at, revoked_at,
    (SELECT list FROM e2ee_app_chats c WHERE c.device_id = e2ee_devices.id),
    (SELECT sig FROM e2ee_app_chats c WHERE c.device_id = e2ee_devices.id)";

fn device_of(r: &AnyRow, own: bool) -> Result<Device, ApiError> {
    let cert = r
        .try_get::<Option<String>, _>(5)?
        .and_then(|text| serde_json::from_str(&text).ok());
    let chat_list = match r.try_get::<Option<Vec<u8>>, _>(12)? {
        Some(bytes) => Some(SignedChats {
            list: serde_json::from_slice(&bytes).map_err(ApiError::internal)?,
            sig: r.try_get(13)?,
        }),
        None => None,
    };
    Ok(Device {
        chat_list,
        id: r.try_get(0)?,
        username: r.try_get(1)?,
        kind: r.try_get(2)?,
        signature_pub: r.try_get(3)?,
        history_pub: r.try_get(4)?,
        cert,
        label: match own {
            true => r.try_get(6)?,
            false => None,
        },
        state: r.try_get(7)?,
        revoked_reason: r.try_get(8)?,
        created_at: r.try_get(9)?,
        approved_at: r.try_get(10)?,
        revoked_at: r.try_get(11)?,
    })
}

pub(super) async fn device_row(
    conn: &mut AnyConnection,
    id: &str,
    own: bool,
) -> Result<Option<Device>, ApiError> {
    let sql = format!("SELECT {DEVICE_COLS} FROM e2ee_devices WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| device_of(&r, own))
        .transpose()
}

/// The account record: the identity key's signature over `lp("rchat account v1") ||
/// lp(username) || u8 approved_only || u64 at`.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct AccountRecord {
    /// Only approved devices are added to groups.
    pub approved_only: bool,
    /// Unix seconds when it was signed; each new record must be later.
    pub at: i64,
    /// The signature by the account identity key, with its suite id, base64url without padding.
    pub sig: String,
}

/// An account's encryption identity.
#[derive(Serialize, ToSchema)]
pub struct Account {
    /// The account identity key with its suite id (Ed25519 and ML-DSA-65; a bare Ed25519 key
    /// for one made before them), base64url without padding.
    pub identity_pub: String,
    /// How many identity keys the account has had.
    pub identity_seq: i64,
    /// Only approved devices are added to groups.
    pub approved_only: bool,
    /// The account record's signature by the identity key.
    pub account_sig: String,
    /// Unix seconds when the account record was signed.
    pub account_at: i64,
}

/// The device bound to this session or application.
#[derive(Serialize, ToSchema)]
pub struct DeviceState {
    /// Device id.
    pub id: String,
    /// `pending` or `active`.
    pub state: String,
    /// Single-use KeyPackages the delivery service may still use: the device tops up when
    /// fewer than half `E2EE_KEYPACKAGES_PER_DEVICE` remain.
    pub keypackages: i64,
    /// Unix seconds when its last-resort KeyPackage was uploaded; `null` without one.
    pub last_resort_at: Option<i64>,
}

/// The account's key backup.
#[derive(Serialize, ToSchema)]
pub struct BackupState {
    /// The backup header's version.
    pub version: i64,
    /// Unix seconds of its last change.
    pub updated_at: i64,
    /// Bytes of backed-up items.
    pub bytes: i64,
}

/// Your encryption state.
#[derive(Serialize, ToSchema)]
pub struct E2eeMe {
    /// `null` until the account set an identity key.
    pub account: Option<Account>,
    /// The device this session is bound to; `null` without one.
    pub device: Option<DeviceState>,
    /// `null` without a key backup.
    pub backup: Option<BackupState>,
}

async fn stock(state: &AppState, device: super::E2eeDevice) -> Result<DeviceState, ApiError> {
    let usable =
        keypackages::usable(&state.db, &state.limits, &device.id, state.clock.unix()).await?;
    let last_resort_at = sqlx::query_scalar(
        "SELECT MAX(created_at) FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 1",
    )
    .bind(&device.id)
    .fetch_one(&state.db)
    .await?;
    Ok(DeviceState {
        id: device.id,
        state: device.state,
        keypackages: usable,
        last_resort_at,
    })
}

/// Get the application's encryption device
///
/// Only the application bound to this device can read its KeyPackage stock.
/// Requires encrypted.read. The response contains no backup or approval data.
#[utoipa::path(get, path = "/api/v1/e2ee/application_state", tag = "End-to-end encryption",
    operation_id = "e2ee_application_state", responses(
    (status = 200, description = "The application's device", body = DeviceState),
    (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
    (status = 403, description = "The token lacks encrypted access", body = ApiErrorBody),
    (status = 404, description = "No active application device", body = ApiErrorBody),
    (status = 429, description = "Too many requests", body = ApiErrorBody)
), security(("bearer" = [])))]
pub(crate) async fn application_state(
    State(state): State<AppState>,
    device: super::E2eeDevice,
) -> Result<impl IntoResponse, ApiError> {
    device
        .application
        .as_ref()
        .ok_or_else(crate::api::access::not_found)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(stock(&state, device).await?),
    ))
}

async fn me_of(
    state: &AppState,
    on: super::E2eeOn,
    username: &str,
    token: &str,
) -> Result<E2eeMe, ApiError> {
    let db = &state.db;
    let account = sqlx::query("SELECT identity_pub, identity_seq, approved_only, account_sig, account_at FROM e2ee_accounts WHERE username = $1")
        .bind(username)
        .fetch_optional(db)
        .await?
        .map(|r| -> Result<Account, ApiError> {
            Ok(Account {
                identity_pub: r.try_get(0)?,
                identity_seq: r.try_get(1)?,
                approved_only: r.try_get::<i64, _>(2)? != 0,
                account_sig: r.try_get(3)?,
                account_at: r.try_get(4)?,
            })
        })
        .transpose()?;
    let device = match super::bound_device(db, on, token)
        .await?
        .filter(|d| d.username == username)
    {
        Some(d) => Some(stock(state, d).await?),
        None => None,
    };
    let backup =
        sqlx::query("SELECT version, updated_at, bytes FROM e2ee_backups WHERE username = $1")
            .bind(username)
            .fetch_optional(db)
            .await?
            .map(|r| -> Result<BackupState, ApiError> {
                Ok(BackupState {
                    version: r.try_get(0)?,
                    updated_at: r.try_get(1)?,
                    bytes: r.try_get(2)?,
                })
            })
            .transpose()?;
    Ok(E2eeMe {
        account,
        device,
        backup,
    })
}

/// The people who share an encrypted DM with `username`, who get its device and identity
/// events.
async fn peers(db: &Db, username: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT CASE WHEN d.user_a = $1 THEN d.user_b ELSE d.user_a END FROM dms d JOIN e2ee_spaces s ON s.dm_id = d.id WHERE (d.user_a = $1 OR d.user_b = $1) AND d.user_a <> d.user_b")
        .bind(username)
        .fetch_all(db)
        .await
}

async fn announce_device(state: &AppState, username: &str, device_id: &str, device_state: &str) {
    let peers = peers(&state.db, username).await.unwrap_or_default();
    state.hub.broadcast(WsEvent::E2eeDevice {
        username: username.to_string(),
        device_id: device_id.to_string(),
        state: device_state.to_string(),
        peers,
    });
}

/// Your encryption state
///
/// The account's encryption identity, the device this session is bound to and the key backup.
/// Requires a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/me", tag = "End-to-end encryption", operation_id = "e2ee_me", responses((status = 200, description = "The account's encryption state", body = E2eeMe), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_me(
    State(state): State<AppState>,
    on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
) -> Result<Json<E2eeMe>, ApiError> {
    Ok(Json(
        me_of(&state, on, &session.user.username, &session.token).await?,
    ))
}

/// A device certificate under a new identity key.
#[derive(Deserialize, ToSchema)]
pub struct DeviceCert {
    /// The same chat selection signed by the new account key, for an application.
    #[serde(default)]
    pub chat_list: Option<SignedChats>,
    /// A live device of the account.
    pub device_id: String,
    /// Its certificate under the new key.
    pub cert: Cert,
}

/// The old identity key handing over to the new one.
#[derive(Deserialize, ToSchema)]
pub struct IdentityRotation {
    /// The identity key being replaced; it must be the current one.
    pub old_pub: String,
    /// The old key's signature over `lp("rchat identity rotate v2") || lp(username) ||
    /// lp(old_pub) || lp(new_pub) || u32 new_seq`, when the device holds the old key and it is of
    /// the new key's suite.
    #[serde(default)]
    pub sig: Option<String>,
}

/// Setting or replacing the account identity key.
#[derive(Deserialize, ToSchema)]
pub struct IdentityPut {
    /// The new identity key with its suite id (Ed25519 and ML-DSA-65), base64url without
    /// padding.
    pub identity_pub: String,
    /// The account record signed by the new key.
    pub account: AccountRecord,
    /// Replacing the current key; left out for the account's first one.
    #[serde(default)]
    pub rotation: Option<IdentityRotation>,
    /// New certificates of the account's devices under the new key.
    #[serde(default)]
    pub certs: Vec<DeviceCert>,
    /// How you confirm it: purpose `rotate_e2ee_identity`, the new key as context.
    pub reauth: ReAuthBody,
}

/// An identity key as stored.
#[derive(Serialize, ToSchema)]
pub struct IdentityOut {
    /// The identity key, base64url without padding.
    pub identity_pub: String,
    /// How many identity keys the account has had.
    pub identity_seq: i64,
}

fn account_ok(username: &str, key: &SigKey, record: &AccountRecord) -> Result<(), ApiError> {
    let at = u64::try_from(record.at).map_err(|_| ApiError::invalid(BAD_SIG, "account"))?;
    let bytes = account_bytes(username, record.approved_only, at)
        .map_err(|_| ApiError::invalid(BAD_SIG, "account"))?;
    key.check(&bytes, &record.sig, "account")
}

/// Whether `cert` is the identity key `key` (`identity_seq` `seq`) certifying the device.
fn cert_ok(
    username: &str,
    device_id: &str,
    signature_pub: &str,
    history_pub: &str,
    key: &SigKey,
    seq: i64,
    cert: &Cert,
) -> Result<(), ApiError> {
    let bad = || ApiError::invalid(BAD_SIG, "cert");
    let (Ok(issued_at), Ok(identity_seq)) = (
        u64::try_from(cert.issued_at),
        u32::try_from(cert.identity_seq),
    ) else {
        return Err(bad());
    };
    if cert.identity_seq != seq || cert.app.is_some() || cert.v.is_some_and(|v| v != 1) {
        return Err(bad());
    }
    let bytes = cert_bytes(
        Kind::Device,
        username,
        device_id,
        sig_key(signature_pub, "signature_pub")?.bytes(),
        &kem_key(history_pub, "history_pub")?,
        issued_at,
        identity_seq,
    )
    .map_err(|_| bad())?;
    key.check(&bytes, &cert.sig, "cert")
}

fn changed() -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, IDENTITY_CHANGED)
}

/// Set your encryption identity key
///
/// Sets the account identity key, or replaces it with `rotation`. A first key fails with 409
/// `Identity changed. Try again.` when the account already has one; a replacement does when
/// `rotation.old_pub` is not the current key. `certs` re-certify the account's devices under
/// the new key; devices left out keep a certificate the new key did not sign. Replacing a key of
/// an older suite (a bare Ed25519 key) revokes every device of the account as `replaced`: each
/// registers again under the new key. Always needs
/// `reauth` (purpose `rotate_e2ee_identity`, the new key as context; `fresh_session` within 15
/// minutes of sign-in counts). Emits `e2ee_identity`. Requires a bearer token. Strict and
/// general rate-limit buckets.
#[utoipa::path(put, path = "/api/v1/e2ee/me/identity", tag = "End-to-end encryption", operation_id = "e2ee_put_identity", request_body = IdentityPut, responses((status = 200, description = "The key as stored", body = IdentityOut), (status = 400, description = "A malformed key, `That signature doesn't verify` (the account record, a certificate or the rotation), `Unknown device` in `certs`, or not exactly one way to confirm in `reauth`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, `Wrong password`, `Wrong backup phrase` or `Confirm with your password`", body = ApiErrorBody), (status = 404, description = "`Not found`: the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Identity changed. Try again.`: the account's key is not the one this change starts from", body = ApiErrorBody), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket, or less than 3 seconds since this session's last try", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_identity(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<IdentityPut>,
) -> Result<Json<IdentityOut>, ApiError> {
    let IdentityPut {
        identity_pub,
        account,
        rotation,
        certs,
        reauth,
    } = req;
    let username = session.user.username.clone();
    let key = sig_key(&identity_pub, "identity_pub")?;
    account_ok(&username, &key, &account)?;
    if certs.len() > state.limits.e2ee_devices_per_account as usize {
        return Err(ApiError::invalid(TOO_MANY_DEVICES, "certs"));
    }
    check(
        &state,
        &session,
        ReAuth::try_from(reauth)?,
        Purpose::RotateE2eeIdentity {
            key: identity_pub.clone(),
        },
    )
    .await?;
    let t = state.clock.unix();
    let device = super::device_of_token(&state.db, &session.token).await?;
    let mut tx = state.db.begin().await?;
    let current =
        sqlx::query("SELECT identity_pub, identity_seq FROM e2ee_accounts WHERE username = $1")
            .bind(&username)
            .fetch_optional(&mut *tx)
            .await?
            .map(|r| -> sqlx::Result<(String, i64)> { Ok((r.try_get(0)?, r.try_get(1)?)) })
            .transpose()?;
    // A key of an older suite hands over to nothing: every device it certified is superseded by
    // the enrollments under the new key.
    let mut older = false;
    let (seq, old_pub, sig) = match (current, rotation) {
        (None, None) => {
            let added = sqlx::query("INSERT INTO e2ee_accounts(username, identity_pub, identity_seq, approved_only, account_sig, account_at, created_at) VALUES($1, $2, 1, $3, $4, $5, $6) ON CONFLICT(username) DO NOTHING")
                .bind(&username)
                .bind(&identity_pub)
                .bind(i64::from(account.approved_only))
                .bind(&account.sig)
                .bind(account.at)
                .bind(t)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if added != 1 {
                return Err(changed());
            }
            (1, None, None)
        }
        (Some((current, seq)), Some(IdentityRotation { old_pub, sig })) if current == old_pub => {
            let seq = seq + 1;
            older = sig_key(&current, "identity_pub").is_err();
            if let Some(sig) = &sig {
                let old = sig_key(&old_pub, "rotation")?;
                let new_seq = u32::try_from(seq).map_err(|_| changed())?;
                let bytes = rotate_bytes(&username, old.bytes(), key.bytes(), new_seq)
                    .map_err(|_| ApiError::invalid(BAD_SIG, "rotation"))?;
                old.check(&bytes, sig, "rotation")?;
            }
            let moved = sqlx::query("UPDATE e2ee_accounts SET identity_pub = $2, identity_seq = $3, approved_only = $4, account_sig = $5, account_at = $6, rotated_at = $7 WHERE username = $1 AND identity_pub = $8 AND identity_seq = $9")
                .bind(&username)
                .bind(&identity_pub)
                .bind(seq)
                .bind(i64::from(account.approved_only))
                .bind(&account.sig)
                .bind(account.at)
                .bind(t)
                .bind(&old_pub)
                .bind(seq - 1)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if moved != 1 {
                return Err(changed());
            }
            (seq, Some(old_pub), sig)
        }
        (Some(_), _) | (None, Some(_)) => return Err(changed()),
    };
    let superseded = match older {
        true => crate::e2ee::sessions::revoke_all(&mut tx, &username, "replaced", t).await?,
        false => Vec::new(),
    };
    for DeviceCert {
        device_id,
        cert,
        chat_list,
    } in &certs
    {
        let row = sqlx::query("SELECT signature_pub, history_pub, app_id FROM e2ee_devices WHERE id = $1 AND username = $2 AND kind = 'device' AND state <> 'revoked'")
            .bind(device_id)
            .bind(&username)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::invalid(UNKNOWN_DEVICE, "certs"))?;
        let (signature_pub, history_pub): (String, String) = (row.try_get(0)?, row.try_get(1)?);
        match (row.try_get::<Option<String>, _>(2)?, chat_list) {
            (None, None) => cert_ok(
                &username,
                device_id,
                &signature_pub,
                &history_pub,
                &key,
                seq,
                cert,
            )?,
            (Some(app), Some(chats)) => {
                let keys = ApplicationKeys {
                    device_id: device_id.clone(),
                    signature_pub,
                    history_pub,
                };
                let grant = cert.verify_application(&username, &keys, chats, &identity_pub, seq)?;
                if grant.application().id != app {
                    return Err(ApiError::invalid(BAD_SIG, "cert"));
                }
                let bytes: Vec<u8> =
                    sqlx::query_scalar("SELECT list FROM e2ee_app_chats WHERE device_id=$1")
                        .bind(device_id)
                        .fetch_optional(&mut *tx)
                        .await?
                        .ok_or_else(changed)?;
                let prev: ChatList = serde_json::from_slice(&bytes).map_err(ApiError::internal)?;
                if prev.groups != chats.list.groups || prev.seq >= chats.list.seq {
                    return Err(changed());
                }
                let updated=sqlx::query("UPDATE e2ee_app_chats SET seq=$2,list=$3,sig=$4,at=$5,updated_at=$6 WHERE device_id=$1 AND seq=$7")
                    .bind(device_id)
                    .bind(i64::from(chats.list.seq))
                    .bind(serde_json::to_vec(&chats.list).map_err(ApiError::internal)?)
                    .bind(&chats.sig)
                    .bind(i64::try_from(chats.list.at).map_err(|_| changed())?)
                    .bind(t)
                    .bind(i64::from(prev.seq))
                    .execute(&mut *tx).await?;
                if updated.rows_affected() != 1 {
                    return Err(changed());
                }
            }
            _ => return Err(ApiError::invalid(BAD_SIG, "cert")),
        }
        sqlx::query("UPDATE e2ee_devices SET cert = $2 WHERE id = $1")
            .bind(device_id)
            .bind(serde_json::to_string(cert).map_err(ApiError::internal)?)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("INSERT INTO e2ee_identity_rotations(username, seq, old_pub, new_pub, sig, device_id, at) VALUES($1, $2, $3, $4, $5, $6, $7)")
        .bind(&username)
        .bind(seq)
        .bind(old_pub)
        .bind(&identity_pub)
        .bind(sig)
        .bind(device)
        .bind(t)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if !superseded.is_empty() {
        let gone: Vec<(String, &str)> = superseded.into_iter().map(|id| (id, "revoked")).collect();
        crate::e2ee::sessions::announce(&state, &username, &gone).await?;
    }
    let peers = peers(&state.db, &username).await.unwrap_or_default();
    state.hub.broadcast(WsEvent::E2eeIdentity {
        username,
        identity_seq: seq,
        peers,
    });
    Ok(Json(IdentityOut {
        identity_pub,
        identity_seq: seq,
    }))
}

/// Replace your account record
///
/// Stores a new account record signed by the account identity key. Its `at` must be later than
/// the stored one's. Only an active device's session may. Requires a bearer token. General
/// rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/e2ee/me/account", tag = "End-to-end encryption", operation_id = "e2ee_put_account", request_body = AccountRecord, responses((status = 200, description = "The account's encryption state", body = E2eeMe), (status = 400, description = "`Register this device first`, `Approve this device first`, `That signature doesn't verify`, or `That record is older than the stored one`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the account has no identity key. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_account(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    device: super::E2eeDevice,
    Json(record): Json<AccountRecord>,
) -> Result<Json<E2eeMe>, ApiError> {
    let username = &session.user.username;
    if device.username != *username || device.state != "active" {
        return Err(ApiError::invalid(NOT_APPROVED, "device"));
    }
    let row = sqlx::query("SELECT identity_pub, account_at FROM e2ee_accounts WHERE username = $1")
        .bind(username)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    let (identity_pub, at): (String, i64) = (row.try_get(0)?, row.try_get(1)?);
    account_ok(username, &sig_key(&identity_pub, "identity_pub")?, &record)?;
    let stored = sqlx::query("UPDATE e2ee_accounts SET approved_only = $2, account_sig = $3, account_at = $4 WHERE username = $1 AND identity_pub = $5 AND account_at < $4")
        .bind(username)
        .bind(i64::from(record.approved_only))
        .bind(&record.sig)
        .bind(record.at)
        .bind(&identity_pub)
        .execute(&state.db)
        .await?
        .rows_affected();
    if stored != 1 || record.at <= at {
        return Err(ApiError::invalid(OLDER_RECORD, "at"));
    }
    Ok(Json(
        me_of(&state, device.on(), username, &session.token).await?,
    ))
}

/// The device a new one replaces, with that device's signature.
#[derive(Deserialize, ToSchema)]
pub struct Replaces {
    /// The replaced device, one of the account's.
    pub device_id: String,
    /// The replaced device's signature, with its suite id, over `lp("rchat device replace v1")
    /// || lp(username) || lp(old_id) || lp(new_id)`, base64url without padding.
    pub sig: String,
}

/// Registering this session's encryption device.
#[derive(Deserialize, ToSchema)]
pub struct DeviceNew {
    /// 32 lowercase hex characters the device chose.
    pub device_id: String,
    /// The device's MLS signature key with its suite id (Ed25519 and ML-DSA-65), base64url
    /// without padding.
    pub signature_pub: String,
    /// The device's history key with its suite id (X-Wing), base64url without padding.
    pub history_pub: String,
    /// The device's name, 1 to 64 characters, shown only to its account.
    pub label: String,
    /// A shared computer: its keys open only with `share`, which the server deletes when the
    /// session ends.
    #[serde(default)]
    pub shared: bool,
    /// 32 random bytes, base64url without padding; only with `shared`.
    #[serde(default)]
    pub share: Option<String>,
    /// The certificate of the account's first device, signed by the identity key just set.
    #[serde(default)]
    pub cert: Option<Cert>,
    /// A device of the account this one replaces; it is revoked as `replaced`.
    #[serde(default)]
    pub replaces: Option<Replaces>,
    /// 1 to 32 single-use KeyPackages, base64url without padding.
    pub keypackages: Vec<String>,
    /// The last-resort KeyPackage.
    pub last_resort: String,
}

/// A registered device.
#[derive(Serialize, ToSchema)]
pub struct DeviceOut {
    /// The device as stored.
    pub device: Device,
}

fn label_of(raw: &str) -> Result<String, ApiError> {
    let label = raw.trim().to_string();
    let n = label.chars().count();
    match (1..=LABEL_MAX).contains(&n) && !label.chars().any(crate::api::names::hidden_char) {
        true => Ok(label),
        false => Err(ApiError::invalid(
            format!("A device name is 1 to {LABEL_MAX} visible characters"),
            "label",
        )),
    }
}

/// Counts a device change of `username`: a registration or a rejoin.
pub(crate) async fn pace_change(state: &AppState, username: &str) -> Result<(), ApiError> {
    CHANGES
        .take(
            state,
            username,
            per_day(state.limits.e2ee_device_changes_per_day),
            1.0,
        )
        .await
        .map_err(|wait| pace_wait(wait, TOO_MANY_CHANGES))
}

fn pace_wait(wait: std::time::Duration, text: &str) -> ApiError {
    ApiError::rate(text, Some(wait.as_secs().max(1)))
}

/// Register this device
///
/// Registers the device of this session, with its KeyPackages. The account's first device
/// sends `cert`, signed by the identity key just set, and starts `active`; any other starts
/// `pending` until an approved device or the backup phrase approves it. `replaces` revokes
/// another device of the account as `replaced`. One device per session; at most
/// `E2EE_DEVICES_PER_ACCOUNT` (20) live devices and `E2EE_DEVICE_CHANGES_PER_DAY` (10)
/// registrations a day per account by default. Emits `e2ee_device`. Requires a bearer token.
/// Strict and general rate-limit buckets.
#[utoipa::path(post, path = "/api/v1/e2ee/devices", tag = "End-to-end encryption", operation_id = "e2ee_register_device", request_body = DeviceNew, responses((status = 200, description = "The device", body = DeviceOut), (status = 400, description = "A malformed id, key or name, `That KeyPackage isn't valid for this device`, `That signature doesn't verify` (the certificate or `replaces`), `Unknown device` in `replaces`, `Approve this device from one of your devices` (a certificate on a device that isn't the account's first), or `Too many devices`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Device already registered`: this session has a device, or the id or key is taken", body = ApiErrorBody), (status = 429, description = "`Too many device changes today. Try again tomorrow.` (with `Retry-After`), or too many requests in the strict or general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn register_device(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<DeviceNew>,
) -> Result<Json<DeviceOut>, ApiError> {
    let DeviceNew {
        device_id,
        signature_pub,
        history_pub,
        label,
        shared,
        share,
        cert,
        replaces,
        keypackages: packages,
        last_resort,
    } = req;
    let username = session.user.username.clone();
    if !device_id_ok(&device_id) {
        return Err(ApiError::invalid(
            "device_id must be 32 lowercase hex characters",
            "device_id",
        ));
    }
    let signing = sig_key(&signature_pub, "signature_pub")?;
    kem_key(&history_pub, "history_pub")?;
    let label = label_of(&label)?;
    let share = match (shared, share) {
        (true, Some(share)) => {
            key32(&share, "share")?;
            Some(share)
        }
        (false, None) => None,
        (true, None) | (false, Some(_)) => {
            return Err(ApiError::invalid("A share comes only with shared", "share"));
        }
    };
    let stock = (state.limits.e2ee_keypackages_per_device as usize).min(UPLOAD_MAX);
    if packages.is_empty() || packages.len() > stock {
        return Err(ApiError::invalid(
            format!("Send 1 to {stock} KeyPackages"),
            "keypackages",
        ));
    }
    let t = state.clock.unix();
    let owner = Owner {
        kind: Kind::Device,
        username: &username,
        device_id: &device_id,
        signature_pub: signing.bytes(),
    };
    let mut checked = packages
        .iter()
        .map(|kp| keypackages::check(kp, &owner, false, t, "keypackages"))
        .collect::<Result<Vec<_>, _>>()?;
    checked.push(keypackages::check(
        &last_resort,
        &owner,
        true,
        t,
        "last_resort",
    )?);
    pace_change(&state, &username).await?;
    let key = secret_key(&session.token);
    let mut tx = state.db.begin().await?;
    let replacing = replaces
        .as_ref()
        .map(|r| r.device_id.as_str())
        .unwrap_or("");
    let bound = sqlx::query("SELECT 1 FROM e2ee_devices WHERE (session = $1 AND state <> 'revoked' AND id <> $4) OR id = $2 OR signature_pub = $3")
        .bind(&key)
        .bind(&device_id)
        .bind(&signature_pub)
        .bind(replacing)
        .fetch_optional(&mut *tx)
        .await?;
    if bound.is_some() {
        return Err(ApiError::conflict(StatusCode::CONFLICT, DEVICE_TAKEN));
    }
    let replaced = match &replaces {
        Some(Replaces {
            device_id: old,
            sig,
        }) => {
            let row = sqlx::query("SELECT signature_pub FROM e2ee_devices WHERE id = $1 AND username = $2 AND kind = 'device' AND app_id IS NULL AND state <> 'revoked'")
                .bind(old)
                .bind(&username)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| ApiError::invalid(UNKNOWN_DEVICE, "replaces"))?;
            let old_key = sig_key(&row.try_get::<String, _>(0)?, "replaces")?;
            let bytes = replace_bytes(&username, old, &device_id)
                .map_err(|_| ApiError::invalid(BAD_SIG, "replaces"))?;
            old_key.check(&bytes, sig, "replaces")?;
            sqlx::query("UPDATE e2ee_devices SET state = 'revoked', revoked_reason = 'replaced', revoked_at = $2, session = NULL, share = NULL WHERE id = $1")
                .bind(old)
                .bind(t)
                .execute(&mut *tx)
                .await?;
            Some(old.clone())
        }
        None => None,
    };
    let live: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_devices WHERE username = $1 AND kind = 'device' AND state <> 'revoked'")
        .bind(&username)
        .fetch_one(&mut *tx)
        .await?;
    if live >= i64::from(state.limits.e2ee_devices_per_account) {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            TOO_MANY_DEVICES,
            &st::E2EE_DEVICES_PER_ACCOUNT,
        ));
    }
    let (device_state, approved_at, cert_text) = match &cert {
        Some(cert) => {
            let account = sqlx::query(
                "SELECT identity_pub, identity_seq FROM e2ee_accounts WHERE username = $1",
            )
            .bind(&username)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::invalid(NOT_FIRST, "cert"))?;
            if live > 0 {
                return Err(ApiError::invalid(NOT_FIRST, "cert"));
            }
            let (identity_pub, seq): (String, i64) = (account.try_get(0)?, account.try_get(1)?);
            cert_ok(
                &username,
                &device_id,
                &signature_pub,
                &history_pub,
                &sig_key(&identity_pub, "identity_pub")?,
                seq,
                cert,
            )?;
            (
                "active",
                Some(t),
                Some(serde_json::to_string(cert).map_err(ApiError::internal)?),
            )
        }
        None => ("pending", None, None),
    };
    sqlx::query("INSERT INTO e2ee_devices(id, username, kind, session, signature_pub, history_pub, cert, label, state, shared, share, created_at, approved_at, last_seen_at) VALUES($1, $2, 'device', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $11)")
        .bind(&device_id)
        .bind(&username)
        .bind(&key)
        .bind(&signature_pub)
        .bind(&history_pub)
        .bind(cert_text)
        .bind(&label)
        .bind(device_state)
        .bind(i64::from(shared))
        .bind(share)
        .bind(t)
        .bind(approved_at)
        .execute(&mut *tx)
        .await?;
    keypackages::store(&mut tx, &device_id, checked, t).await?;
    let device = device_row(&mut tx, &device_id, true)
        .await?
        .ok_or_else(|| ApiError::internal("the new device is missing"))?;
    tx.commit().await?;
    if let Some(old) = replaced {
        announce_device(&state, &username, &old, "revoked").await;
    }
    announce_device(&state, &username, &device_id, device_state).await;
    keypackages::warn_low(&state, &username, &device_id, t).await?;
    crate::e2ee::driver::changed(
        &state,
        crate::e2ee::driver::Change::Device { user: &username },
    )
    .await?;
    Ok(Json(DeviceOut { device }))
}

/// A live device of the account. Only a personal device may bind to a session.
async fn bindable(db: &Db, session: &Session, id: &str) -> Result<String, ApiError> {
    sqlx::query_scalar("SELECT signature_pub FROM e2ee_devices WHERE id=$1 AND username=$2 AND kind='device' AND state<>'revoked' AND app_id IS NULL")
        .bind(id).bind(&session.user.username).fetch_optional(db).await?.ok_or_else(crate::api::access::not_found)
}

/// A device of the caller's account that is not revoked.
async fn own_device(db: &Db, session: &Session, id: &str) -> Result<(String, String), ApiError> {
    sqlx::query("SELECT signature_pub, state FROM e2ee_devices WHERE id = $1 AND username = $2 AND kind = 'device' AND state <> 'revoked'")
        .bind(id)
        .bind(&session.user.username)
        .fetch_optional(db)
        .await?
        .map(|r| -> sqlx::Result<(String, String)> { Ok((r.try_get(0)?, r.try_get(1)?)) })
        .transpose()?
        .ok_or_else(crate::api::access::not_found)
}

/// A bind challenge.
#[derive(Serialize, ToSchema)]
pub struct BindChallenge {
    /// Sign `lp("rchat device bind v1") || lp(username) || lp(device_id) || lp(nonce)` with the
    /// device key.
    pub nonce: String,
    /// Unix seconds when it stops being accepted.
    pub expires_at: i64,
}

/// Get a challenge to bind this session to a device
///
/// A single-use nonce for `POST /api/v1/e2ee/devices/{id}/bind`, valid for 5 minutes. The
/// device must be one of the account's, not revoked. Requires a bearer token. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/devices/{id}/bind", tag = "End-to-end encryption", operation_id = "e2ee_bind_challenge", params(("id" = String, Path, description = "Device id")), responses((status = 200, description = "The challenge", body = BindChallenge), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: not a live device of your account. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn bind_challenge(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<BindChallenge>, ApiError> {
    bindable(&state.db, &session, &id).await?;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let nonce = URL_SAFE_NO_PAD.encode(bytes);
    let expires_at = state.clock.unix() + CHALLENGE_SECS;
    sqlx::query("INSERT INTO e2ee_challenges(nonce, device_id, expires_at) VALUES($1, $2, $3)")
        .bind(&nonce)
        .bind(&id)
        .bind(expires_at)
        .execute(&state.db)
        .await?;
    Ok(Json(BindChallenge { nonce, expires_at }))
}

/// Binding this session to a device.
#[derive(Deserialize, ToSchema)]
pub struct BindReq {
    /// A nonce from `GET /api/v1/e2ee/devices/{id}/bind`.
    pub nonce: String,
    /// The device key's signature over the bind bytes of the challenge, base64url without
    /// padding.
    pub sig: String,
}

/// Bind this session to a device
///
/// Proves this browser holds the device's key and binds the session to it: a session that was
/// bound to it before is unbound, and this session leaves any other device. The nonce works
/// once. At most `E2EE_BINDS_PER_DAY` (200) binds a day per device by default. Requires a bearer
/// token. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/devices/{id}/bind", tag = "End-to-end encryption", operation_id = "e2ee_bind", params(("id" = String, Path, description = "Device id")), request_body = BindReq, responses((status = 200, description = "The device", body = DeviceOut), (status = 400, description = "`That challenge expired. Try again.` (used, expired or for another device) or `That signature doesn't verify`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: not a live device of your account. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "`Too many sign-ins on this device today. Try again tomorrow.` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn bind(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<BindReq>,
) -> Result<Json<DeviceOut>, ApiError> {
    let signature_pub = bindable(&state.db, &session, &id).await?;
    let t = state.clock.unix();
    let taken = sqlx::query(
        "DELETE FROM e2ee_challenges WHERE nonce = $1 AND device_id = $2 AND expires_at >= $3",
    )
    .bind(&req.nonce)
    .bind(&id)
    .bind(t)
    .execute(&state.db)
    .await?
    .rows_affected();
    if taken != 1 {
        return Err(ApiError::invalid(BAD_CHALLENGE, "nonce"));
    }
    let bytes = bind_bytes(&session.user.username, &id, &req.nonce)
        .map_err(|_| ApiError::invalid(BAD_SIG, "sig"))?;
    sig_key(&signature_pub, "signature_pub")?.check(&bytes, &req.sig, "sig")?;
    BINDS
        .take(&state, &id, per_day(state.limits.e2ee_binds_per_day), 1.0)
        .await
        .map_err(|wait| pace_wait(wait, TOO_MANY_BINDS))?;
    let key = secret_key(&session.token);
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE e2ee_devices SET session = NULL WHERE session = $1 AND id <> $2")
        .bind(&key)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE e2ee_devices SET session = $2, last_seen_at = $3 WHERE id = $1 AND app_id IS NULL AND state <> 'revoked'")
        .bind(&id)
        .bind(&key)
        .bind(t)
        .execute(&mut *tx)
        .await?;
    let device = device_row(&mut tx, &id, true)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    tx.commit().await?;
    Ok(Json(DeviceOut { device }))
}

/// A page of a directory.
#[derive(Deserialize, IntoParams)]
pub struct DirectoryQuery {
    /// `X-Next-Cursor` of the page before.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// One identity key change of an account.
#[derive(Serialize, ToSchema)]
pub struct RotationRecord {
    /// The `identity_seq` the change set.
    pub seq: i64,
    /// The key it replaced; `null` for the account's first key.
    pub old_pub: Option<String>,
    /// The key it set.
    pub new_pub: String,
    /// The old key's signature over `rotate_bytes`, when the rotating device held it.
    pub sig: Option<String>,
    /// The device that made the change, when it had one.
    pub device_id: Option<String>,
    /// Unix seconds of the change.
    pub at: i64,
}

/// An account's encryption directory entry.
#[derive(Serialize, ToSchema)]
pub struct Directory {
    /// The identity key; `null` while the account has none.
    pub identity_pub: Option<String>,
    /// How many identity keys the account has had; `null` while it has none.
    pub identity_seq: Option<i64>,
    /// The account record; `null` while the account has no identity key.
    pub account: Option<AccountRecord>,
    /// The newest 50 identity key changes, newest first, on the first page; empty after it.
    pub rotations: Vec<RotationRecord>,
    /// The account's devices, 50 a page, revoked ones included.
    pub devices: Vec<Device>,
}

/// List a person's encryption devices
///
/// The account's identity key, account record, key changes and devices, 50 devices a page with
/// `X-Next-Cursor`. Readable for your own account and for people you share a server or a DM
/// with; anyone else answers the same 404 as an account that doesn't exist. Device labels are
/// shown only for your own. The username `-` lists the compliance member's devices, whose
/// certificates the instance compliance key signs. Requires a bearer token. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/users/{username}/devices", tag = "End-to-end encryption", operation_id = "e2ee_user_devices", params(("username" = String, Path, description = "Username"), DirectoryQuery), responses((status = 200, description = "The directory page; `X-Next-Cursor` when there are more devices", body = Directory), (status = 400, description = "`Invalid cursor`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such account, or one you share no server or DM with; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn user_devices(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    Authed(user): Authed,
    Path(username): Path<String>,
    Query(q): Query<DirectoryQuery>,
) -> Result<Response, ApiError> {
    let db = &state.read();
    let peer = resolve_e2ee_peer(db, &user, &username).await?;
    let after = match &q.cursor {
        Some(raw) => Some(decode_cursor(raw, 1)?.remove(0)),
        None => None,
    };
    let account = sqlx::query("SELECT identity_pub, identity_seq, approved_only, account_sig, account_at FROM e2ee_accounts WHERE username = $1")
        .bind(peer.username())
        .fetch_optional(db)
        .await?;
    let (identity_pub, identity_seq, record) = match account {
        Some(r) => (
            Some(r.try_get::<String, _>(0)?),
            Some(r.try_get::<i64, _>(1)?),
            Some(AccountRecord {
                approved_only: r.try_get::<i64, _>(2)? != 0,
                sig: r.try_get(3)?,
                at: r.try_get(4)?,
            }),
        ),
        None => (None, None, None),
    };
    let rotations = match after {
        Some(_) => Vec::new(),
        None => sqlx::query("SELECT seq, old_pub, new_pub, sig, device_id, at FROM e2ee_identity_rotations WHERE username = $1 ORDER BY seq DESC LIMIT $2")
            .bind(peer.username())
            .bind(PAGE)
            .fetch_all(db)
            .await?
            .iter()
            .map(|r| -> sqlx::Result<RotationRecord> {
                Ok(RotationRecord {
                    seq: r.try_get(0)?,
                    old_pub: r.try_get(1)?,
                    new_pub: r.try_get(2)?,
                    sig: r.try_get(3)?,
                    device_id: r.try_get(4)?,
                    at: r.try_get(5)?,
                })
            })
            .collect::<sqlx::Result<Vec<_>>>()?,
    };
    let sql = format!(
        "SELECT {DEVICE_COLS} FROM e2ee_devices WHERE username = $1 AND kind = $4 AND id > $2 ORDER BY id LIMIT $3"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(peer.username())
        .bind(after.unwrap_or_default())
        .bind(PAGE + 1)
        .bind(peer.device_kind())
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > PAGE;
    let devices = rows
        .iter()
        .take(PAGE as usize)
        .map(|r| device_of(r, peer.own() && user.principal.grant().is_none()))
        .collect::<Result<Vec<_>, _>>()?;
    let next = match (more, devices.last()) {
        (true, Some(last)) => Some(encode_cursor(&[&last.id])),
        (_, _) => None,
    };
    let mut res = Json(Directory {
        identity_pub,
        identity_seq,
        account: record,
        rotations,
        devices,
    })
    .into_response();
    if let Some(cursor) = next
        && let Ok(value) = HeaderValue::from_str(&cursor)
    {
        res.headers_mut().insert(NEXT_CURSOR, value);
    }
    Ok(res)
}

/// Uploading KeyPackages.
#[derive(Deserialize, ToSchema)]
pub struct KeyPackagesUp {
    /// 1 to 32 single-use KeyPackages, base64url without padding.
    pub keypackages: Vec<String>,
    /// A new last-resort KeyPackage, which replaces the device's.
    #[serde(default)]
    pub last_resort: Option<String>,
}

/// A device's KeyPackage stock.
#[derive(Serialize, ToSchema)]
pub struct KeyPackageCount {
    /// Single-use KeyPackages the device holds on the server.
    pub count: i64,
}

/// Upload KeyPackages
///
/// Adds single-use KeyPackages to one of your devices, up to `E2EE_KEYPACKAGES_PER_DEVICE` (32)
/// usable ones by default (those that outlast the kept log by a week; older ones stay until
/// they expire and don't count), and optionally replaces its last-resort one. Each is checked as at
/// registration. Emits `e2ee_keypackages_low` when fewer than half the stock stays usable.
/// Requires a bearer token. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/devices/{id}/keypackages", tag = "End-to-end encryption", operation_id = "e2ee_upload_keypackages", params(("id" = String, Path, description = "Device id")), request_body = KeyPackagesUp, responses((status = 200, description = "The device's stock", body = KeyPackageCount), (status = 400, description = "`That KeyPackage isn't valid for this device`, a wrong count, or `Too many KeyPackages`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: not a live device of your account. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn upload_keypackages(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    Authed(user): Authed,
    Path(id): Path<String>,
    Json(req): Json<KeyPackagesUp>,
) -> Result<Json<KeyPackageCount>, ApiError> {
    let app = match user.principal.grant() {
        None => None,
        Some(grant) => Some(
            grant
                .encryption
                .as_ref()
                .filter(|a| a.device() == id)
                .ok_or_else(crate::api::access::not_found)?,
        ),
    };
    let signature_pub: String = sqlx::query_scalar("SELECT signature_pub FROM e2ee_devices WHERE id=$1 AND username=$2 AND kind='device' AND state<>'revoked' AND ((app_id IS NULL AND $3=0) OR (app_id IS NOT NULL AND $3=1))")
        .bind(&id).bind(&user.username).bind(i64::from(app.is_some())).fetch_optional(&state.db).await?
        .ok_or_else(crate::api::access::not_found)?;
    let stock = state.limits.e2ee_keypackages_per_device as usize;
    if req.keypackages.is_empty() || req.keypackages.len() > stock.min(UPLOAD_MAX) {
        return Err(ApiError::invalid(
            format!("Send 1 to {} KeyPackages", stock.min(UPLOAD_MAX)),
            "keypackages",
        ));
    }
    let t = state.clock.unix();
    let signing = sig_key(&signature_pub, "signature_pub")?;
    let owner = Owner {
        kind: Kind::Device,
        username: &user.username,
        device_id: &id,
        signature_pub: signing.bytes(),
    };
    let mut checked = req
        .keypackages
        .iter()
        .map(|kp| keypackages::check(kp, &owner, false, t, "keypackages"))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(kp) = &req.last_resort {
        checked.push(keypackages::check(kp, &owner, true, t, "last_resort")?);
    }
    let mut tx = state.db.begin().await?;
    let held =
        keypackages::stocked(&mut tx, &id, keypackages::usable_after(&state.limits, t)).await?;
    if held as usize + req.keypackages.len() > stock {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            TOO_MANY_PACKAGES,
            &st::E2EE_KEYPACKAGES_PER_DEVICE,
        ));
    }
    keypackages::store(&mut tx, &id, checked, t).await?;
    let count = keypackages::stocked(&mut tx, &id, t).await?;
    tx.commit().await?;
    keypackages::warn_low(&state, &user.username, &id, t).await?;
    if app.is_some() {
        crate::e2ee::driver::changed(
            &state,
            crate::e2ee::driver::Change::Device {
                user: &user.username,
            },
        )
        .await?;
    }
    Ok(Json(KeyPackageCount { count }))
}

/// Approving a pending device of the account.
#[derive(Deserialize, ToSchema)]
pub struct ApproveReq {
    /// The device's certificate by the account identity key.
    pub cert: Cert,
    /// For an approval by another device: the sealed bundle the new device opens, base64url
    /// without padding, at most 64 KiB.
    #[serde(default)]
    pub secrets: Option<String>,
    /// For an approval by the device itself: a backup phrase proof with purpose
    /// `approve_device` and context `<device id>:<signature_pub>`.
    #[serde(default)]
    pub reauth: Option<ReAuthBody>,
}

/// Most bytes of an approval bundle.
pub const SECRETS_MAX: usize = 64 * 1024;
const APPROVE_HOW: &str =
    "Approve from an approved device with secrets, or on this device with the backup phrase";

/// Approve a device
///
/// Makes a pending device of the account active with its certificate. Either an active device
/// of the account approves it and leaves the sealed bundle `secrets` for it (`e2ee_approval`
/// tells it), or the pending device approves itself with a backup phrase proof (purpose
/// `approve_device`, context `<device id>:<signature_pub>`; nothing else proves it). Emits
/// `e2ee_device`. Requires a bearer token. Strict and general rate-limit buckets.
#[utoipa::path(post, path = "/api/v1/e2ee/devices/{id}/approve", tag = "End-to-end encryption", operation_id = "e2ee_approve", params(("id" = String, Path, description = "Device id")), request_body = ApproveReq, responses((status = 200, description = "The device", body = DeviceOut), (status = 400, description = "`That signature doesn't verify` (the certificate), a bundle over 64 KiB, or not exactly one way to approve", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or `Wrong backup phrase`", body = ApiErrorBody), (status = 404, description = "`Not found`: no pending device of your account with this id. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket, or less than 3 seconds since this session's last try", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn approve(
    State(state): State<AppState>,
    on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<ApproveReq>,
) -> Result<Json<DeviceOut>, ApiError> {
    let db = &state.db;
    let username = session.user.username.clone();
    let row = sqlx::query("SELECT signature_pub, history_pub FROM e2ee_devices WHERE id = $1 AND username = $2 AND kind = 'device' AND state = 'pending'")
        .bind(&id)
        .bind(&username)
        .fetch_optional(db)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    let (signature_pub, history_pub): (String, String) = (row.try_get(0)?, row.try_get(1)?);
    let account =
        sqlx::query("SELECT identity_pub, identity_seq FROM e2ee_accounts WHERE username = $1")
            .bind(&username)
            .fetch_optional(db)
            .await?
            .ok_or_else(|| ApiError::invalid(BAD_SIG, "cert"))?;
    let (identity_pub, seq): (String, i64) = (account.try_get(0)?, account.try_get(1)?);
    cert_ok(
        &username,
        &id,
        &signature_pub,
        &history_pub,
        &sig_key(&identity_pub, "identity_pub")?,
        seq,
        &req.cert,
    )?;
    let caller = super::bound_device(db, on, &session.token).await?;
    let secrets = match (caller, req.secrets, req.reauth) {
        (Some(by), Some(secrets), None) if by.state == "active" && by.id != id => {
            let bytes = URL_SAFE_NO_PAD
                .decode(&secrets)
                .map_err(|_| ApiError::invalid(APPROVE_HOW, "secrets"))?;
            if bytes.len() > SECRETS_MAX {
                return Err(ApiError::invalid(
                    "An approval bundle is at most 64 KiB",
                    "secrets",
                ));
            }
            Some(bytes)
        }
        (Some(by), None, Some(reauth)) if by.id == id => {
            check(
                &state,
                &session,
                ReAuth::try_from(reauth)?,
                Purpose::ApproveDevice {
                    device: format!("{id}:{signature_pub}"),
                },
            )
            .await?;
            None
        }
        (_, _, _) => return Err(ApiError::invalid(APPROVE_HOW, "reauth")),
    };
    let t = state.clock.unix();
    let mut tx = db.begin().await?;
    let done = sqlx::query("UPDATE e2ee_devices SET state = 'active', approved_at = $3, cert = $4, approval = $5 WHERE id = $1 AND username = $2 AND state = 'pending'")
        .bind(&id)
        .bind(&username)
        .bind(t)
        .bind(serde_json::to_string(&req.cert).map_err(ApiError::internal)?)
        .bind(secrets.clone())
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if done != 1 {
        return Err(crate::api::access::not_found());
    }
    let device = device_row(&mut tx, &id, true)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    tx.commit().await?;
    if secrets.is_some() {
        state.hub.broadcast(WsEvent::E2eeApproval {
            device_id: id.clone(),
            username: username.clone(),
        });
    }
    crate::e2ee::sessions::announce(&state, &username, &[(id, "active")]).await?;
    Ok(Json(DeviceOut { device }))
}

/// An approval bundle.
#[derive(Serialize, ToSchema)]
pub struct Approval {
    /// The sealed bundle, base64url without padding.
    pub secrets: String,
}

/// Fetch this device's approval bundle
///
/// The bundle the approving device left, once: later calls answer 404. Only the session bound
/// to the device. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/devices/{id}/approval", tag = "End-to-end encryption", operation_id = "e2ee_approval", params(("id" = String, Path, description = "Device id")), responses((status = 200, description = "The bundle", body = Approval), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no bundle waits for this session's device. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn approval(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<Approval>, ApiError> {
    let key = secret_key(&session.token);
    let bundle: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT approval FROM e2ee_devices WHERE id = $1 AND session = $2")
            .bind(&id)
            .bind(&key)
            .fetch_optional(&state.db)
            .await?;
    let Some(Some(bytes)) = bundle else {
        return Err(crate::api::access::not_found());
    };
    let taken = sqlx::query("UPDATE e2ee_devices SET approval = NULL WHERE id = $1 AND session = $2 AND approval IS NOT NULL")
        .bind(&id)
        .bind(&key)
        .execute(&state.db)
        .await?
        .rows_affected();
    match taken {
        1 => Ok(Json(Approval {
            secrets: URL_SAFE_NO_PAD.encode(bytes),
        })),
        _ => Err(crate::api::access::not_found()),
    }
}

/// A revoke record signed by the account identity key.
#[derive(Deserialize, ToSchema)]
pub struct RevokeRecord {
    /// Unix seconds when it was signed.
    pub at: i64,
    /// The identity key's signature over `lp("rchat device revoke v1") || lp(username) ||
    /// lp(device_id) || u64 at`, base64url without padding.
    pub sig: String,
}

/// Revoking a device.
#[derive(Deserialize, ToSchema)]
pub struct RevokeReq {
    /// `lost` or `retired`; ignored for this session's own device, which signs out.
    #[serde(default)]
    pub reason: Option<String>,
    /// Proof for another device: a record signed by the identity key, or `reauth`.
    #[serde(default)]
    pub record: Option<RevokeRecord>,
    /// Proof for another device: purpose `revoke_device`, the device id as context.
    #[serde(default)]
    pub reauth: Option<ReAuthBody>,
}

/// Revoke a device
///
/// This session's own device signs out with no proof: its groups drop it with their next
/// housekeeping commit. Another device of the account needs a record signed by the identity
/// key or a `reauth`, and its groups drop it at once. Revoked devices stay listed as tombstones.
/// Never paced. Emits `e2ee_device`. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/devices/{id}/revoke", tag = "End-to-end encryption", operation_id = "e2ee_revoke", params(("id" = String, Path, description = "Device id")), request_body = RevokeReq, responses((status = 200, description = "Revoked", body = crate::api::OkResp), (status = 400, description = "No proof for another device, `That signature doesn't verify`, or a reason other than `lost` or `retired`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, `Wrong password`, `Wrong backup phrase` or `Confirm with your password`", body = ApiErrorBody), (status = 404, description = "`Not found`: no live device of your account with this id. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket, or less than 3 seconds since this session's last try", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn revoke(
    State(state): State<AppState>,
    on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<RevokeReq>,
) -> Result<Json<crate::api::OkResp>, ApiError> {
    let db = &state.db;
    let username = session.user.username.clone();
    own_device(db, &session, &id).await?;
    let own = super::bound_device(db, on, &session.token)
        .await?
        .is_some_and(|d| d.id == id);
    let reason = match own {
        true => "signout".to_string(),
        false => {
            let reason = req.reason.unwrap_or_else(|| "lost".to_string());
            if reason != "lost" && reason != "retired" {
                return Err(ApiError::invalid(
                    "reason must be lost or retired",
                    "reason",
                ));
            }
            match (req.record, req.reauth) {
                (Some(record), None) => {
                    let identity_pub: String = sqlx::query_scalar(
                        "SELECT identity_pub FROM e2ee_accounts WHERE username = $1",
                    )
                    .bind(&username)
                    .fetch_optional(db)
                    .await?
                    .ok_or_else(|| ApiError::invalid(BAD_SIG, "record"))?;
                    let at = u64::try_from(record.at)
                        .map_err(|_| ApiError::invalid(BAD_SIG, "record"))?;
                    let bytes = rchat_e2ee::codec::revoke_bytes(&username, &id, at)
                        .map_err(|_| ApiError::invalid(BAD_SIG, "record"))?;
                    sig_key(&identity_pub, "identity_pub")?.check(&bytes, &record.sig, "record")?;
                }
                (None, Some(reauth)) => {
                    check(
                        &state,
                        &session,
                        ReAuth::try_from(reauth)?,
                        Purpose::RevokeDevice { device: id.clone() },
                    )
                    .await?;
                }
                (_, _) => {
                    return Err(ApiError::invalid(
                        "Revoking another device needs a signed record or a confirmation",
                        "record",
                    ));
                }
            }
            reason
        }
    };
    let mut conn = db.acquire().await?;
    let done =
        crate::e2ee::sessions::revoke(&mut conn, &username, &id, &reason, state.clock.unix())
            .await?;
    drop(conn);
    if done {
        crate::e2ee::sessions::announce(&state, &username, &[(id, "revoked")]).await?;
    }
    Ok(crate::api::ok())
}

/// Change a device name or announce the certificate versions this session understands.
#[derive(Deserialize, ToSchema)]
pub struct DeviceLabel {
    /// 1 to 64 visible characters, shown only to its account.
    pub label: Option<String>,
    /// Highest supported version, 1 or 2. Only the bound session can announce it.
    pub cert_versions: Option<u8>,
}

/// Update a device
///
/// Renames a personal device or announces certificate support for the current device.
/// Supply one field per request. Requires a session. General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/e2ee/devices/{id}", tag = "End-to-end encryption", operation_id = "e2ee_rename_device", params(("id" = String, Path, description = "Device id")), request_body = DeviceLabel, responses((status = 200, description = "The device", body = DeviceOut), (status = 400, description = "An invalid name, certificate version or combination of fields", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no live device of your account with this id. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn rename(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<DeviceLabel>,
) -> Result<Json<DeviceOut>, ApiError> {
    let username = &session.user.username;
    let mut conn = state.db.acquire().await?;
    let changed = match (req.label, req.cert_versions) {
        (Some(label), None) => {
            let label = label_of(&label)?;
            let done = sqlx::query("UPDATE e2ee_devices SET label=$3 WHERE id=$1 AND username=$2 AND kind='device' AND app_id IS NULL AND state<>'revoked'")
                .bind(&id).bind(username).bind(label).execute(&mut *conn).await?;
            if done.rows_affected() != 1 {
                return Err(crate::api::access::not_found());
            }
            false
        }
        (None, Some(version @ (1 | 2))) => {
            let token = secret_key(&session.token);
            let previous: i64 = sqlx::query_scalar("SELECT cert_versions FROM e2ee_devices WHERE id=$1 AND username=$2 AND session=$3 AND kind='device' AND app_id IS NULL AND state<>'revoked'")
                .bind(&id).bind(username).bind(&token).fetch_optional(&mut *conn).await?
                .ok_or_else(crate::api::access::not_found)?;
            if previous != i64::from(version) {
                let done = sqlx::query("UPDATE e2ee_devices SET cert_versions=$4 WHERE id=$1 AND username=$2 AND session=$3 AND kind='device' AND app_id IS NULL AND state<>'revoked'")
                    .bind(&id).bind(username).bind(token).bind(i64::from(version)).execute(&mut *conn).await?;
                if done.rows_affected() != 1 {
                    return Err(crate::api::access::not_found());
                }
            }
            previous != i64::from(version)
        }
        _ => {
            return Err(ApiError::invalid(
                "Supply a name or a supported certificate version",
                "cert_versions",
            ));
        }
    };
    let device = device_row(&mut conn, &id, true)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    drop(conn);
    if changed {
        crate::e2ee::driver::changed(
            &state,
            crate::e2ee::driver::Change::Device { user: username },
        )
        .await?;
    }
    Ok(Json(DeviceOut { device }))
}

/// A shared computer's share.
#[derive(Serialize, ToSchema)]
pub struct Share {
    /// The 32 bytes the device's local keys open with, base64url without padding.
    pub share: String,
}

/// Fetch this shared computer's share
///
/// Only the session bound to a device marked as a shared computer. The server deletes the share
/// when that session ends. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/devices/{id}/share", tag = "End-to-end encryption", operation_id = "e2ee_share", params(("id" = String, Path, description = "Device id")), responses((status = 200, description = "The share", body = Share), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: not a shared device bound to this session. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn share(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<Share>, ApiError> {
    let share: Option<Option<String>> = sqlx::query_scalar("SELECT share FROM e2ee_devices WHERE id = $1 AND session = $2 AND shared = 1 AND state <> 'revoked'")
        .bind(&id)
        .bind(secret_key(&session.token))
        .fetch_optional(&state.db)
        .await?;
    match share {
        Some(Some(share)) => Ok(Json(Share { share })),
        Some(None) | None => Err(crate::api::access::not_found()),
    }
}
