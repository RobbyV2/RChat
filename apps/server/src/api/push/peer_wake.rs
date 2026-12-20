//! An account's devices accept content-free nudges from named peer identities. The browser
//! relay receives the same encrypted "New messages" notice for every accepted sender.
use crate::api::SettingsExt as _;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::Acquire;
use utoipa::ToSchema;

use super::{device_key, policy};
use crate::{
    api::{ApiError, OkResp, access, ok, reauth::AuthedSession},
    crypt,
    db::Db,
    identity, p2p_chain,
    state::AppState,
};

const ENROL: &str = "rchat-push-accept1";
const NUDGE: &str = "rchat-push-wake1";
const MAX_SENDERS: usize = 4096;
const SKEW: i64 = 120;
const MAX_IDENTITIES: i64 = 8;
const ROUTE_LIFETIME: i64 = 28 * 86400;

/// Identities this notification device accepts as wake senders.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AcceptWake {
    /// P2P identity on this device, an Ed25519 public key.
    pub ik: String,
    /// The ID from this site's discovery document.
    pub site: String,
    /// The browser's current signed-in account.
    pub account: String,
    /// Unix milliseconds when the recipient signed this list. A newer list supersedes older revisions.
    pub ts: i64,
    /// Previous enrollment revision when appending another page of accepted peers.
    #[serde(default)]
    pub append_to: Option<i64>,
    /// Identities this device accepts as contacts or current room members.
    pub senders: Vec<String>,
    /// Signature over the canonical v1 enrollment, which includes the device and accepted identities.
    pub proof: String,
}

/// An opaque address the recipient may sign and give to its accepted peers over their encrypted session.
#[derive(Serialize, ToSchema)]
pub struct WakeRoute {
    /// Opaque destination for this identity on the recipient's own site.
    pub target: String,
    /// Site ID the receiving client must verify before advertising this route.
    pub site: String,
}

/// A signed request for a generic new-messages notification.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PeerWake {
    /// The opaque destination the recipient advertised.
    pub target: String,
    /// The recipient site ID, covered by the signature.
    pub site: String,
    /// The sender's Ed25519 identity public key.
    pub sender: String,
    /// A fresh 16-byte nonce as unpadded base64url.
    pub nonce: String,
    /// Unix seconds when the sender signed the request.
    pub ts: i64,
    /// Signature over the canonical version, site, target, sender, timestamp and nonce.
    pub proof: String,
}

fn fingerprint(secret: &crypt::Key, label: &str, parts: &[&str]) -> String {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_ref()).expect("32-byte push key");
    mac.update(label.as_bytes());
    for part in parts {
        mac.update(&[0]);
        mac.update(part.as_bytes());
    }
    B64.encode(mac.finalize().into_bytes())
}
pub(super) fn signed(key: &str, tag: &str, body: &serde_json::Value, proof: &str) -> bool {
    if proof.len() != 86 {
        return false;
    }
    let Some(key) = p2p_chain::key(key) else {
        return false;
    };
    let Some(body) = p2p_chain::canonical(body) else {
        return false;
    };
    identity::sig_ok(&key, format!("{tag}\0{body}").as_bytes(), proof)
}
fn key_text(text: &str, bytes: usize) -> bool {
    text.len() == bytes.saturating_mul(8).div_ceil(6)
        && B64
            .decode(text)
            .is_ok_and(|buf| buf.len() == bytes && B64.encode(buf) == text)
}
async fn enabled(state: &AppState) -> Result<policy::Options, ApiError> {
    let cfg = policy::Options::load(&state.db).await?;
    cfg.require()?;
    if !cfg.peer_wakes || !crate::api::Settings::cached(&state.db).await.p2p {
        return Err(ApiError::off_site(
            StatusCode::FORBIDDEN,
            "Your site turned peer wake notifications off",
            &rchat_settings::items::PUSH_PEER_WAKES,
        ));
    }
    Ok(cfg)
}

/// Set the peers allowed to wake this device
///
/// The signed peer identity must belong to the same account and sign-in that registered this device.
#[utoipa::path(put,path="/api/v1/me/push/wakes/{device}",tag="Push",operation_id="accept_peer_wakes",params(("device"=String,Path,description="This session's notification device")),request_body=AcceptWake,responses((status=200,description="Routes for this peer identity are ready",body=WakeRoute),(status=400,description="Invalid signed enrollment",body=crate::api::ApiErrorBody),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=403,description="Disabled for this account or site",body=crate::api::ApiErrorBody),(status=404,description="No such notification device on this session",body=crate::api::ApiErrorBody),(status=409,description="The device already has a newer enrollment or has reached its identity limit",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn accept(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(device): Path<String>,
    Json(req): Json<AcceptWake>,
) -> Result<Json<WakeRoute>, ApiError> {
    enabled(&state).await?;
    let owner = &session.user.username;
    let now = state.clock.unix();
    if !policy::rules(&state.db, owner).await?.rules.kinds.p2p_wakes {
        return Err(ApiError::off_account(
            StatusCode::FORBIDDEN,
            "This account turned off peer wake notifications",
            &rchat_settings::items::PUSH_PEER_WAKES,
        ));
    }
    if req.site != state.instance.id
        || &req.account != owner
        || req.ts.abs_diff(state.clock.unix_ms()) > (SKEW * 1000) as u64
        || req
            .append_to
            .is_some_and(|previous| previous >= req.ts || req.senders.is_empty())
        || req.senders.len() > MAX_SENDERS
        || !req.senders.windows(2).all(|p| p[0] < p[1])
        || !req.senders.iter().all(|k| key_text(k, 32))
    {
        return Err(ApiError::invalid("Invalid peer wake enrollment", "senders"));
    }
    let mut body = serde_json::json!({"v":1,"ik":req.ik,"site":req.site,"account":req.account,"device":device,"ts":req.ts,"senders":req.senders});
    if let Some(previous) = req.append_to {
        body["append_to"] = previous.into();
    }
    if !signed(&req.ik, ENROL, &body, &req.proof) {
        return Err(ApiError::invalid(
            "Invalid peer identity signature",
            "proof",
        ));
    }
    let key = device_key(&state.db).await?;
    let target = fingerprint(&key, "peer-wake-target", &[owner, &req.ik]);
    let mut tx = state.db.begin().await?;
    let sub:Option<i64>=sqlx::query_scalar("UPDATE push_subscriptions SET device=device WHERE username=$1 AND device=$2 AND session_key=$3 AND (expires_at IS NULL OR expires_at>$4) RETURNING id").bind(owner).bind(&device).bind(crate::db::secret_key(&session.token)).bind(now).fetch_optional(&mut *tx).await?;
    let sub = sub.ok_or_else(access::not_found)?;
    // Each device can independently withdraw its acceptance, including after losing room access.
    // A stale update from a suspended tab cannot re-enable a sender removed by a newer tab.
    let occupied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_wake_routes WHERE subscription=$1 AND target<>$2 AND expires_at>$3")
        .bind(sub).bind(&target).bind(now).fetch_one(&mut *tx).await?;
    if occupied >= MAX_IDENTITIES {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "This device already has eight peer identities",
        ));
    }
    let latest = if let Some(previous) = req.append_to {
        sqlx::query("UPDATE push_wake_routes SET changed_at=$1,expires_at=$2 WHERE target=$3 AND subscription=$4 AND changed_at=$5 AND expires_at>$6")
            .bind(req.ts).bind(now+ROUTE_LIFETIME).bind(&target).bind(sub).bind(previous).bind(now).execute(&mut *tx).await?
    } else {
        sqlx::query("INSERT INTO push_wake_routes(target,subscription,changed_at,expires_at) VALUES($1,$2,$3,$4) ON CONFLICT(target,subscription) DO UPDATE SET changed_at=excluded.changed_at,expires_at=excluded.expires_at WHERE push_wake_routes.changed_at<excluded.changed_at")
        .bind(&target).bind(sub).bind(req.ts).bind(now + ROUTE_LIFETIME).execute(&mut *tx).await?
    };
    if latest.rows_affected() == 0 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "A newer peer wake enrollment is already active",
        ));
    }
    if req.append_to.is_none() {
        sqlx::query("DELETE FROM push_jobs WHERE subscription=$1 AND kind='wake'")
            .bind(sub)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM push_wake_accept WHERE target=$1 AND subscription=$2")
            .bind(&target)
            .bind(sub)
            .execute(&mut *tx)
            .await?;
    }
    for batch in req.senders.chunks(100) {
        let values = (3..3 + batch.len())
            .map(|index| format!("($1,$2,${index})"))
            .collect::<Vec<_>>()
            .join(",");
        let statement = format!(
            "INSERT INTO push_wake_accept(target,subscription,sender) VALUES {values} ON CONFLICT(target,subscription,sender) DO NOTHING"
        );
        let mut insert = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(&target)
            .bind(sub);
        for ik in batch {
            insert = insert.bind(fingerprint(&key, "peer-wake-sender", &[&target, ik]));
        }
        insert.execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(WakeRoute {
        target,
        site: req.site,
    }))
}

/// Remove a peer wake address
///
/// Cancels the device's acceptance and any outstanding peer wake for that device.
#[utoipa::path(delete,path="/api/v1/me/push/wakes/{device}/{target}",tag="Push",operation_id="end_peer_wakes",params(("device"=String,Path,description="Account's registered device"),("target"=String,Path,description="Opaque peer destination")),responses((status=200,description="Device no longer accepts peer wakes for this identity",body=OkResp),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=404,description="No such route",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn forget(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((device, target)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = state.db.begin().await?;
    // Keep the withdrawn revision past the signature window so a delayed enrollment cannot revive it.
    let subscription: Option<i64> = sqlx::query_scalar("UPDATE push_wake_routes SET changed_at=CASE WHEN changed_at>$4 THEN changed_at ELSE $4 END,expires_at=$5 WHERE target=$1 AND subscription IN (SELECT id FROM push_subscriptions WHERE username=$2 AND device=$3 AND session_key=$6) RETURNING subscription")
        .bind(&target).bind(session.user.username).bind(device).bind(state.clock.unix_ms()).bind(state.clock.unix()).bind(crate::db::secret_key(&session.token)).fetch_optional(&mut *tx).await?;
    let subscription = subscription.ok_or_else(access::not_found)?;
    sqlx::query("DELETE FROM push_wake_accept WHERE target=$1 AND subscription=$2")
        .bind(target)
        .bind(subscription)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM push_jobs WHERE subscription=$1 AND kind='wake'")
        .bind(subscription)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Request a peer notification
///
/// Unknown, expired and unaccepted destinations return the same acknowledgement. The caller
/// cannot discover who is registered, who accepted the sender, or whether any device is online.
#[utoipa::path(post,path="/api/v1/push/peer_wake",tag="Push",operation_id="request_peer_wake",request_body=PeerWake,responses((status=202,description="The signed wake was received"),(status=400,description="Malformed or stale signed request",body=crate::api::ApiErrorBody),(status=403,description="This site has disabled peer wake notifications",body=crate::api::ApiErrorBody),(status=429,description="Too many requests",body=crate::api::ApiErrorBody)))]
pub async fn request(
    State(state): State<AppState>,
    Json(req): Json<PeerWake>,
) -> Result<StatusCode, ApiError> {
    let now = state.clock.unix();
    let invalid = || ApiError::invalid("Invalid or expired peer wake signature", "proof");
    if req.site != state.instance.id
        || req.ts.abs_diff(now) > SKEW as u64
        || !key_text(&req.target, 32)
        || !key_text(&req.nonce, 16)
    {
        return Err(invalid());
    }
    let body = serde_json::json!({"v":1,"site":req.site,"target":req.target,"sender":req.sender,"nonce":req.nonce,"ts":req.ts});
    if !signed(&req.sender, NUDGE, &body, &req.proof) {
        return Err(invalid());
    }
    let cfg = enabled(&state).await?;
    let key = device_key(&state.db).await?;
    let sender = fingerprint(&key, "peer-wake-sender", &[&req.target, &req.sender]);
    let nonce = fingerprint(&key, "peer-wake-nonce", &[&req.target, &req.nonce]);
    let owner:Option<String>=sqlx::query_scalar("SELECT s.username FROM push_wake_accept a JOIN push_wake_routes r ON r.target=a.target AND r.subscription=a.subscription JOIN push_subscriptions s ON s.id=a.subscription WHERE a.target=$1 AND a.sender=$2 AND r.expires_at>$3 LIMIT 1").bind(&req.target).bind(&sender).bind(now).fetch_optional(&state.db).await?;
    let Some(owner) = owner else {
        return Ok(StatusCode::ACCEPTED);
    };
    let prefs = policy::rules(&state.db, &owner).await?;
    if !prefs.rules.kinds.p2p_wakes
        || prefs
            .rules
            .quiet_hours
            .as_ref()
            .is_some_and(|q| q.active(now))
    {
        return Ok(StatusCode::ACCEPTED);
    }
    let mut tx = state.db.begin().await?;
    let replay=sqlx::query("INSERT INTO push_wake_nonces(nonce,expires_at) VALUES($1,$2) ON CONFLICT(nonce) DO NOTHING").bind(nonce).bind(now+2*SKEW).execute(&mut *tx).await?;
    if replay.rows_affected() == 0 {
        return Ok(StatusCode::ACCEPTED);
    }
    let minute = now.div_euclid(60);
    let current_minute = minute.to_string();
    let from = fingerprint(
        &key,
        "peer-wake-origin-pace",
        &[&req.sender, &current_minute],
    );
    let to = fingerprint(&key, "peer-wake-inbox-pace", &[&owner, &current_minute]);
    let mut allowance = tx.begin().await?;
    for (who, max) in [(&from, cfg.peer_per_minute), (&to, cfg.per_minute)] {
        let spent=sqlx::query("INSERT INTO push_wake_pace(bucket,minute,used) VALUES($1,$2,1) ON CONFLICT(bucket) DO UPDATE SET minute=excluded.minute,used=CASE WHEN push_wake_pace.minute=excluded.minute THEN push_wake_pace.used+1 ELSE 1 END WHERE push_wake_pace.minute<>excluded.minute OR push_wake_pace.used<$3").bind(who).bind(minute).bind(i64::from(max)).execute(&mut *allowance).await?;
        if spent.rows_affected() == 0 {
            allowance.rollback().await?;
            tx.commit().await?;
            return Ok(StatusCode::ACCEPTED);
        }
    }
    allowance.commit().await?;
    // Only the recipient subscription and a short coalescing window survive into the queue.
    let key = format!("wake:{}", now.div_euclid(15));
    sqlx::query("INSERT INTO push_jobs(subscription,event_key,kind,reference,created_at,expires_at,available_at) SELECT a.subscription,$1,'wake',$2,$3,$4,$3 FROM push_wake_accept a JOIN push_wake_routes r ON r.target=a.target AND r.subscription=a.subscription WHERE a.target=$5 AND a.sender=$6 AND r.expires_at>$3 AND (SELECT COUNT(*) FROM (SELECT 1 FROM push_jobs j WHERE j.subscription=a.subscription AND j.expires_at>$3 LIMIT 128) waiting)<128 ON CONFLICT(subscription,event_key) DO NOTHING").bind(key).bind("0").bind(now).bind(now+300).bind(req.target).bind(sender).execute(&mut *tx).await?;
    tx.commit().await?;
    state.push.wake.notify_one();
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn expire(db: &Db, now: i64) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM push_wake_routes WHERE expires_at<=$1")
        .bind(now - 2 * SKEW)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM push_wake_nonces WHERE expires_at<=$1")
        .bind(now)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM push_wake_pace WHERE minute<$1")
        .bind(now.div_euclid(60) - 2)
        .execute(db)
        .await?;
    Ok(())
}
