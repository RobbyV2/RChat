//! Outgoing webhooks of P2P rooms. The instance of one member keeps the destination and its
//! secret; a device of that account hands over the room's events, and the instance delivers
//! them like a server's. The room itself never learns the URL or the secret.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::Switches;
use super::{
    Delivery, PAYLOAD_MAX, PEER, Ready, SECRET_LOST, attempt, check_events, check_url,
    delivery_log, finish, new_secret,
};
use crate::api::access::{P2pKept, not_found, p2p_owned};
use crate::api::features::Feature;
use crate::api::hooks::queue::PEER_OUTGOING;
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, ok, seal};
use crate::crypt::copies::{self, OUT_DELIVERIES};
use crate::crypt::secrets::{OUT_HOOK_COLUMN, OUT_HOOK_TABLE, Sealer, open_or};
use crate::db::{Db, is_sqlite};
use crate::identity::p2p_key;
use crate::net_guard::Policy;
use crate::state::AppState;
use rchat_content::hooks::{Data, data, known_event};
use rchat_settings::features::OutgoingWebhooks;

/// Events one call hands over.
pub const EVENTS_MAX: usize = 50;
const ID_MAX: usize = 64;
/// Longest text field of one event.
const TEXT_MAX: usize = 32 * 1024;
const NAME_MAX: usize = 200;

/// An outgoing webhook of one of your P2P rooms. The signing secret is never listed.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pOutHook {
    /// Its id on this instance.
    pub id: i64,
    /// Your P2P identity that keeps it.
    pub ik: String,
    /// The room id.
    pub room: String,
    /// The id the room's own records give it.
    pub hook: String,
    /// Where events are POSTed.
    pub url: String,
    /// The subscribed events.
    pub events: Vec<String>,
    /// Off when you turned it off, or after 10 failed deliveries in a row.
    pub enabled: bool,
    /// When the instance turned it off, Unix seconds; `null` otherwise.
    pub disabled_at: Option<i64>,
    /// Why the instance turned it off: `failures`.
    pub disabled_reason: Option<String>,
    /// Failed deliveries in a row.
    pub failures: i64,
    /// Unix seconds.
    pub created_at: i64,
}

/// An outgoing webhook with its signing secret, returned once when it is made or the secret is
/// reset.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pOutSecret {
    #[serde(flatten)]
    pub webhook: P2pOutHook,
    /// HMAC-SHA256 key: `X-Webhook-Signature` is `sha256=` plus the hex HMAC of
    /// `<X-Webhook-Timestamp>.<raw body>`.
    pub secret: String,
}

/// The outgoing webhooks you keep for P2P rooms, and whether the instance sends them at all.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pOutList {
    /// The instance switch; while off nothing is sent and new ones cannot be made.
    pub available: bool,
    /// The webhooks, oldest first.
    pub webhooks: Vec<P2pOutHook>,
}

/// Which room record a new outgoing webhook belongs to, and where it sends.
#[derive(Deserialize, ToSchema)]
pub struct NewP2pOut {
    /// Your P2P identity key (base64url Ed25519).
    pub ik: String,
    /// The room id (base64url).
    pub room: String,
    /// The id the room's own records give the webhook (base64url).
    pub hook: String,
    /// `https` URL, checked like the URL of a server's outgoing webhook.
    pub url: String,
    /// At least one of `message.created`, `message.updated`, `message.deleted`,
    /// `member.joined`, `member.left`, `reaction.added`, `reaction.removed`, `poll.ended`.
    pub events: Vec<String>,
}

/// Changes to an outgoing webhook of a P2P room; omitted fields stay. Turning it on clears the
/// failure count.
#[derive(Deserialize, ToSchema)]
pub struct P2pOutPatch {
    /// A new URL.
    #[serde(default)]
    pub url: Option<String>,
    /// The new event list, at least one.
    #[serde(default)]
    pub events: Option<Vec<String>>,
    /// Turn it on or off.
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Someone in a P2P room, as the device names them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct P2pOutUser {
    /// Their P2P identity key.
    pub username: String,
    /// The name they go by in the room.
    pub display_name: String,
}

/// A message of a P2P room, as the device read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct P2pOutMessage {
    /// The message's id in the room.
    pub id: String,
    /// The channel's id in the room.
    pub channel_id: String,
    /// The first message of its thread; `null` outside threads.
    #[serde(default)]
    pub thread_root_id: Option<String>,
    /// Who wrote it.
    pub author: P2pOutUser,
    /// Its text. It is not filtered.
    pub content: String,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds; `null` when it was never edited.
    #[serde(default)]
    pub edited_at: Option<i64>,
}

/// One event of a P2P room, handed over by a device of the webhook's account. Which fields it
/// needs follows from `type`: `message` for `message.created`, `message.updated` and
/// `poll.ended`; `channel_id` and `ids` for `message.deleted`; `user` for `member.joined` and
/// `member.left` (with `kicked` and `banned`); `message_id`, `emoji`, `user` and `count` for
/// the reaction events.
#[derive(Default, Deserialize, ToSchema)]
pub struct P2pOutEvent {
    /// The event's id in the room. The same id is delivered once per webhook.
    pub id: String,
    /// One of the event names a webhook subscribes to.
    #[serde(rename = "type")]
    pub kind: String,
    /// The message the event is about.
    #[serde(default)]
    pub message: Option<P2pOutMessage>,
    /// The channel's id in the room.
    #[serde(default)]
    pub channel_id: Option<String>,
    /// The first message of the thread it happened in; `null` outside threads.
    #[serde(default)]
    pub thread_root_id: Option<String>,
    /// The deleted messages, at most 200.
    #[serde(default)]
    pub ids: Vec<String>,
    /// The message reacted to.
    #[serde(default)]
    pub message_id: Option<String>,
    /// The reaction.
    #[serde(default)]
    pub emoji: Option<String>,
    /// How many reacted with `emoji` after the change.
    #[serde(default)]
    pub count: Option<i64>,
    /// Who joined, left or reacted.
    #[serde(default)]
    pub user: Option<P2pOutUser>,
    /// Whether the member was removed.
    #[serde(default)]
    pub kicked: bool,
    /// Whether the member was banned.
    #[serde(default)]
    pub banned: bool,
}

/// The events a device hands over.
#[derive(Deserialize, ToSchema)]
pub struct P2pOutEvents {
    /// At most 50 events.
    pub events: Vec<P2pOutEvent>,
}

/// How many of the events were queued.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pOutQueued {
    /// Events queued now. The rest were known already, not subscribed, or past the queue.
    pub queued: i64,
}

fn p2p_on(settings: &Settings) -> Result<(), ApiError> {
    match settings.on(Feature::P2p) {
        true => Ok(()),
        false => Err(crate::api::policy::refused(
            Feature::P2p.item(),
            not_found(),
        )),
    }
}

fn turned_off() -> ApiError {
    ApiError::off_site(
        StatusCode::FORBIDDEN,
        "Outgoing webhooks are turned off on this instance",
        &rchat_settings::items::OUTGOING_WEBHOOKS,
    )
}

/// P2P on (else the uniform 404) and outgoing webhooks on (else the refusal a server gets).
async fn sending(db: &Db) -> Result<(), ApiError> {
    let settings = Settings::cached(db).await;
    p2p_on(&settings)?;
    match settings.outgoing_webhooks {
        true => Ok(()),
        false => Err(turned_off()),
    }
}

fn id_like(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= ID_MAX
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

const COLS: &str =
    "id, ik, room, hook, url, events, enabled, disabled_at, disabled_reason, failures, created_at";

fn view(r: &sqlx::any::AnyRow) -> sqlx::Result<P2pOutHook> {
    Ok(P2pOutHook {
        id: r.try_get(0)?,
        ik: r.try_get(1)?,
        room: r.try_get(2)?,
        hook: r.try_get(3)?,
        url: r.try_get(4)?,
        events: r
            .try_get::<String, _>(5)?
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        enabled: r.try_get::<i64, _>(6)? != 0,
        disabled_at: r.try_get(7)?,
        disabled_reason: r.try_get(8)?,
        failures: r.try_get(9)?,
        created_at: r.try_get(10)?,
    })
}

async fn load(db: &Db, id: i64) -> Result<P2pOutHook, ApiError> {
    let sql = format!("SELECT {COLS} FROM p2p_out_hooks WHERE id = $1");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    Ok(view(&row)?)
}

/// List the outgoing webhooks of your P2P rooms
///
/// The outgoing webhooks this account keeps here for its P2P rooms, at most
/// `P2P_OUT_HOOKS_PER_ACCOUNT`, and whether the instance sends them. They belong to the
/// account: no server, channel or message of this instance is read. Answers 404 while `p2p` is
/// off. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/p2p/out_hooks", tag = "Webhooks", responses((status = 200, description = "Your outgoing webhooks", body = P2pOutList), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_out_hooks(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<P2pOutList>, ApiError> {
    let db = &state.db;
    let settings = Settings::cached(db).await;
    p2p_on(&settings)?;
    let sql = format!("SELECT {COLS} FROM p2p_out_hooks WHERE username = $1 ORDER BY id LIMIT $2");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&user.username)
        .bind(state.limits.p2p_out_hooks_per_account)
        .fetch_all(&state.read())
        .await?;
    Ok(Json(P2pOutList {
        available: settings.outgoing_webhooks,
        webhooks: rows.iter().map(view).collect::<sqlx::Result<_>>()?,
    }))
}

/// Make an outgoing webhook for a P2P room
///
/// The instance will POST the events a device of yours hands over for the webhook `hook` of the
/// room `room` to the URL, signed and retried like a server's outgoing webhook, with the room id
/// as `server`. When this account already keeps that webhook, it gets the new URL and events
/// and a new secret, and its waiting deliveries are dropped. Only while the instance allows
/// outgoing webhooks. At most `P2P_OUT_HOOKS_PER_ACCOUNT` per account. Returns the signing
/// secret once. Answers 404 while `p2p` is off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/out_hooks", tag = "Webhooks", request_body = NewP2pOut, responses((status = 200, description = "The webhook with its secret", body = P2pOutSecret), (status = 400, description = "`Invalid identity key`, `Invalid room` or `Invalid webhook id`, invalid events or URL (`URL must use https`, `Address not allowed`, `Port not allowed`), or past the webhooks an account may keep (reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Outgoing webhooks are turned off on this instance`", body = ApiErrorBody), (status = 404, description = "`Not found`: the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_out_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(new): Json<NewP2pOut>,
) -> Result<Json<P2pOutSecret>, ApiError> {
    let db = &state.db;
    sending(db).await?;
    let NewP2pOut {
        ik,
        room,
        hook,
        url,
        events,
    } = new;
    if p2p_key(&ik).is_none() {
        return Err(ApiError::invalid("Invalid identity key", "ik"));
    }
    if !id_like(&room) {
        return Err(ApiError::invalid("Invalid room", "room"));
    }
    if !id_like(&hook) {
        return Err(ApiError::invalid("Invalid webhook id", "hook"));
    }
    let events = check_events(&events)?;
    let url = check_url(&url).await?;
    let secret = new_secret();
    let sealer = Sealer::of(db).await?;
    let stored = match sealer.seals() {
        true => "",
        false => secret.as_str(),
    };
    let t = state.clock.unix();
    let mut tx = match is_sqlite(db) {
        true => db.begin_with("BEGIN IMMEDIATE").await?,
        false => db.begin().await?,
    };
    let known: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM p2p_out_hooks WHERE username = $1 AND room = $2 AND hook = $3",
    )
    .bind(&user.username)
    .bind(&room)
    .bind(&hook)
    .fetch_optional(&mut *tx)
    .await?;
    let id = match known {
        Some(id) => {
            sqlx::query("UPDATE p2p_out_hooks SET ik = $1, url = $2, events = $3, secret = $4, secret_sealed = NULL, enabled = 1, disabled_at = NULL, disabled_reason = NULL, failures = 0 WHERE id = $5")
                .bind(&ik)
                .bind(&url)
                .bind(&events)
                .bind(stored)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM p2p_out_deliveries WHERE hook_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            id
        }
        None => {
            let kept: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM p2p_out_hooks WHERE username = $1")
                    .bind(&user.username)
                    .fetch_one(&mut *tx)
                    .await?;
            if kept >= state.limits.p2p_out_hooks_per_account {
                return Err(ApiError::limit(
                    StatusCode::BAD_REQUEST,
                    "You keep as many outgoing P2P webhooks as you can. Delete one first",
                    &rchat_settings::items::P2P_OUT_HOOKS_PER_ACCOUNT,
                ));
            }
            sqlx::query_scalar("INSERT INTO p2p_out_hooks(username, ik, room, hook, url, events, secret, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id")
                .bind(&user.username)
                .bind(&ik)
                .bind(&room)
                .bind(&hook)
                .bind(&url)
                .bind(&events)
                .bind(stored)
                .bind(t)
                .fetch_one(&mut *tx)
                .await?
        }
    };
    if let Some(record) = sealer.seal(OUT_HOOK_TABLE, OUT_HOOK_COLUMN, &id.to_string(), &secret) {
        sqlx::query("UPDATE p2p_out_hooks SET secret_sealed = $1 WHERE id = $2")
            .bind(record)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(P2pOutSecret {
        webhook: load(db, id).await?,
        secret,
    }))
}

/// Change an outgoing webhook of a P2P room
///
/// Changes the URL, the events or the switch of your webhook `id`. Turning it on clears its
/// failure count. Someone else's webhook and one that does not exist get the same 404. General
/// rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/p2p/out_hooks/{id}", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), request_body = P2pOutPatch, responses((status = 200, description = "The webhook", body = P2pOutHook), (status = 400, description = "Invalid events or URL, or a non-numeric id (plain-text framework error)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn update_out_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(patch): Json<P2pOutPatch>,
) -> Result<Json<P2pOutHook>, ApiError> {
    let db = &state.db;
    p2p_on(&Settings::cached(db).await)?;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    let P2pOutPatch {
        url,
        events,
        enabled,
    } = patch;
    if let Some(events) = events {
        sqlx::query("UPDATE p2p_out_hooks SET events = $1 WHERE id = $2")
            .bind(check_events(&events)?)
            .bind(owned.id())
            .execute(db)
            .await?;
    }
    if let Some(url) = url {
        sqlx::query("UPDATE p2p_out_hooks SET url = $1 WHERE id = $2")
            .bind(check_url(&url).await?)
            .bind(owned.id())
            .execute(db)
            .await?;
    }
    match enabled {
        Some(true) => {
            sqlx::query("UPDATE p2p_out_hooks SET enabled = 1, disabled_at = NULL, disabled_reason = NULL, failures = 0 WHERE id = $1")
                .bind(owned.id())
                .execute(db)
                .await?;
        }
        Some(false) => {
            sqlx::query("UPDATE p2p_out_hooks SET enabled = 0, disabled_at = NULL, disabled_reason = NULL WHERE id = $1")
                .bind(owned.id())
                .execute(db)
                .await?;
        }
        None => {}
    }
    Ok(Json(load(db, owned.id()).await?))
}

/// Reset the secret of a P2P room's outgoing webhook
///
/// Makes a new signing secret for your webhook `id`, returned once; deliveries are signed with
/// it from now on. Someone else's webhook and one that does not exist get the same 404. Strict
/// rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/out_hooks/{id}/secret", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "The webhook with its new secret", body = P2pOutSecret), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_out_secret(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<P2pOutSecret>, ApiError> {
    let db = &state.db;
    p2p_on(&Settings::cached(db).await)?;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    let secret = new_secret();
    let sealer = Sealer::of(db).await?;
    let record = sealer.seal(
        OUT_HOOK_TABLE,
        OUT_HOOK_COLUMN,
        &owned.id().to_string(),
        &secret,
    );
    sqlx::query("UPDATE p2p_out_hooks SET secret = $1, secret_sealed = $2 WHERE id = $3")
        .bind(match record {
            Some(_) => "",
            None => secret.as_str(),
        })
        .bind(record)
        .bind(owned.id())
        .execute(db)
        .await?;
    Ok(Json(P2pOutSecret {
        webhook: load(db, owned.id()).await?,
        secret,
    }))
}

/// Delete a P2P room's outgoing webhook
///
/// Your webhook `id` and its deliveries go. Someone else's webhook and one that does not exist
/// get the same 404. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/p2p/out_hooks/{id}", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "Deleted", body = OkResp), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_out_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM p2p_out_deliveries WHERE hook_id = $1")
        .bind(owned.id())
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM p2p_out_hooks WHERE id = $1")
        .bind(owned.id())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Recent deliveries of a P2P room's outgoing webhook
///
/// The newest 50 deliveries of your webhook `id` with their status codes, timings and errors
/// (never response bodies), kept like a server's (`WEBHOOK_LOG_DAYS`, `WEBHOOK_LOG_KEPT`).
/// Someone else's webhook and one that does not exist get the same 404. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/p2p/out_hooks/{id}/deliveries", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "Newest first", body = Vec<Delivery>), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_out_deliveries(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Delivery>>, ApiError> {
    let db = &state.db;
    p2p_on(&Settings::cached(db).await)?;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    Ok(Json(delivery_log(db, PEER, owned.id()).await?))
}

/// Queues `payload` (the `data` of one delivery) for the webhook, once per `key`. Whether it
/// was queued.
async fn queue(
    state: &AppState,
    hook: i64,
    event: &str,
    key: &str,
    payload: &serde_json::Value,
) -> Result<bool, ApiError> {
    let db = &state.db;
    let text = payload.to_string();
    if text.len() > PAYLOAD_MAX {
        return Ok(false);
    }
    let t = state.clock.unix();
    let mut tx = match is_sqlite(db) {
        true => db.begin_with("BEGIN IMMEDIATE").await?,
        false => db.begin().await?,
    };
    let sealer = seal::copy_sealer_of(db, &mut tx, seal::Source::Site).await?;
    let plain = match &sealer {
        Some(_) => None,
        None => Some(text.as_str()),
    };
    let queued: Option<i64> = sqlx::query_scalar("INSERT INTO p2p_out_deliveries(hook_id, event, event_key, payload, next_at, created_at) SELECT $1, $2, $3, $4, $5, $5 WHERE (SELECT COUNT(*) FROM p2p_out_deliveries WHERE hook_id = $1 AND status = 'pending') < $6 AND NOT EXISTS (SELECT 1 FROM p2p_out_deliveries WHERE hook_id = $1 AND event_key = $3) RETURNING id")
        .bind(hook)
        .bind(event)
        .bind(key)
        .bind(plain)
        .bind(t)
        .bind(state.limits.webhook_queue_max)
        .fetch_optional(&mut *tx)
        .await?;
    if let (Some(sealer), Some(id)) = (&sealer, queued) {
        sqlx::query("UPDATE p2p_out_deliveries SET payload_sealed = $1 WHERE id = $2")
            .bind(sealer.seal(OUT_DELIVERIES, &id.to_string(), text.as_bytes()))
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(queued.is_some())
}

/// Send a test event to a P2P room's outgoing webhook
///
/// Queues a `ping` event to your webhook `id` right away, to check the URL and the signature.
/// Only while the instance allows outgoing webhooks and the webhook is on. Someone else's
/// webhook and one that does not exist get the same 404. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/out_hooks/{id}/test", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "Queued", body = OkResp), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Outgoing webhooks are turned off on this instance`, or `This webhook is off`", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn test_out_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    sending(db).await?;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    if !load(db, owned.id()).await?.enabled {
        return Err(ApiError::conflict(
            StatusCode::FORBIDDEN,
            "This webhook is off",
        ));
    }
    let ping: Data<(), (), ()> = Data::Ping {
        webhook_id: owned.id(),
    };
    let key = format!("ping:{}:{}", state.clock.unix(), new_secret());
    queue(&state, owned.id(), "ping", &key, &data(&ping)).await?;
    PEER_OUTGOING.wake();
    Ok(ok())
}

fn short(text: &str, most: usize, field: &'static str) -> Result<(), ApiError> {
    match text.len() <= most {
        true => Ok(()),
        false => Err(ApiError::invalid("An event field is too long", field)),
    }
}

fn person(user: Option<P2pOutUser>) -> Result<P2pOutUser, ApiError> {
    let user = user.ok_or_else(|| ApiError::invalid("This event needs a user", "user"))?;
    if p2p_key(&user.username).is_none() {
        return Err(ApiError::invalid("Invalid identity key", "user"));
    }
    short(&user.display_name, NAME_MAX, "user")?;
    Ok(user)
}

fn room_id(id: Option<String>, field: &'static str) -> Result<String, ApiError> {
    id.filter(|id| id_like(id))
        .ok_or_else(|| ApiError::invalid("This event needs a valid id", field))
}

/// The event as its delivery tells it, read once from what the device sent.
fn told(event: P2pOutEvent) -> Result<(&'static str, serde_json::Value), ApiError> {
    type Built = Data<P2pOutMessage, P2pOutUser, String>;
    let P2pOutEvent {
        id: _,
        kind,
        message,
        channel_id,
        thread_root_id,
        ids,
        message_id,
        emoji,
        count,
        user,
        kicked,
        banned,
    } = event;
    let name = known_event(&kind)
        .filter(|name| *name != "ping")
        .ok_or_else(|| ApiError::invalid("Unknown event", "type"))?;
    let thread = match thread_root_id {
        Some(root) => Some(room_id(Some(root), "thread_root_id")?),
        None => None,
    };
    let built: Built = match name {
        "message.created" | "message.updated" | "poll.ended" => {
            let message = message
                .ok_or_else(|| ApiError::invalid("This event needs a message", "message"))?;
            if !id_like(&message.id) || !id_like(&message.channel_id) {
                return Err(ApiError::invalid("This event needs a valid id", "message"));
            }
            short(&message.content, TEXT_MAX, "message")?;
            let author = person(Some(message.author))?;
            Data::Message(P2pOutMessage {
                thread_root_id: match message.thread_root_id {
                    Some(root) => Some(room_id(Some(root), "message")?),
                    None => None,
                },
                author,
                ..message
            })
        }
        "message.deleted" => {
            if ids.is_empty() || ids.len() > 200 || !ids.iter().all(|id| id_like(id)) {
                return Err(ApiError::invalid("Name 1 to 200 deleted messages", "ids"));
            }
            Data::Deleted {
                channel_id: room_id(channel_id, "channel_id")?,
                thread_root_id: thread,
                ids,
            }
        }
        "member.joined" => Data::Joined(person(user)?),
        "member.left" => Data::Left {
            username: person(user)?.username,
            kicked,
            banned,
        },
        _ => {
            let emoji = emoji
                .filter(|e| !e.is_empty() && e.len() <= ID_MAX)
                .ok_or_else(|| ApiError::invalid("This event needs an emoji", "emoji"))?;
            Data::Reaction {
                message_id: room_id(message_id, "message_id")?,
                channel_id: match channel_id {
                    Some(channel) => Some(room_id(Some(channel), "channel_id")?),
                    None => None,
                },
                thread_root_id: thread,
                emoji,
                user: person(user)?,
                count: count.unwrap_or(0).max(0),
            }
        }
    };
    Ok((name, data(&built)))
}

/// Hand over events of a P2P room
///
/// A device of yours hands over what happened in the room of your webhook `id`, at most 50
/// events a call. Each is queued once per event id when the webhook subscribes to its type, and
/// delivered like a server's event with the room id as `server`. The text is not filtered: this
/// instance can't moderate P2P rooms. Only while the instance allows outgoing webhooks; events
/// for a webhook that is off are dropped. Someone else's webhook and one that does not exist get
/// the same 404. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/out_hooks/{id}/events", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), request_body = P2pOutEvents, responses((status = 200, description = "How many were queued", body = P2pOutQueued), (status = 400, description = "More than 50 events (`At most 50 events at a time`), an unknown `type`, or an event without the fields its type needs", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Outgoing webhooks are turned off on this instance`", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn push_out_events(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(pushed): Json<P2pOutEvents>,
) -> Result<Json<P2pOutQueued>, ApiError> {
    let db = &state.db;
    sending(db).await?;
    let owned = p2p_owned(db, &user, P2pKept::OutHook, id).await?;
    if pushed.events.len() > EVENTS_MAX {
        return Err(ApiError::invalid("At most 50 events at a time", "events"));
    }
    let mut ready = Vec::with_capacity(pushed.events.len());
    for event in pushed.events {
        if !id_like(&event.id) {
            return Err(ApiError::invalid("This event needs a valid id", "id"));
        }
        let key = event.id.clone();
        let (name, payload) = told(event)?;
        ready.push((key, name, payload));
    }
    let hook = load(db, owned.id()).await?;
    let mut queued = 0;
    if hook.enabled {
        for (key, name, payload) in &ready {
            if hook.events.iter().any(|e| e == name)
                && queue(&state, owned.id(), name, key, payload).await?
            {
                queued += 1;
            }
        }
    }
    if queued > 0 {
        PEER_OUTGOING.wake();
    }
    Ok(Json(P2pOutQueued { queued }))
}

/// One try of the claimed delivery `id` of a P2P room's webhook. Returns whether a request was
/// sent.
pub(super) async fn deliver(
    state: &AppState,
    policy: &Policy,
    id: i64,
    at: i64,
) -> Result<bool, ApiError> {
    let db = &state.db;
    let row = sqlx::query("SELECT d.hook_id, d.event, d.payload, d.payload_sealed, d.attempts, d.created_at, h.url, h.secret, h.secret_sealed, h.enabled, h.room FROM p2p_out_deliveries d JOIN p2p_out_hooks h ON h.id = d.hook_id WHERE d.id = $1 AND d.status = 'pending'")
        .bind(id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let hook: i64 = row.try_get(0)?;
    let event: String = row.try_get(1)?;
    let record: Option<Vec<u8>> = row.try_get(3)?;
    let (attempts, created): (i64, i64) = (row.try_get(4)?, row.try_get(5)?);
    let (url, secret): (String, String) = (row.try_get(6)?, row.try_get(7)?);
    let sealed: Option<Vec<u8>> = row.try_get(8)?;
    let enabled: i64 = row.try_get(9)?;
    let room: String = row.try_get(10)?;
    let opener = copies::Opener::of(db, record.as_deref()).await?;
    let stored = copies::text_or(
        &opener,
        OUT_DELIVERIES,
        &id.to_string(),
        record.as_deref(),
        row.try_get(2)?,
    );
    let give_up = async |why: &str| {
        finish(
            state,
            PEER,
            id,
            hook,
            "failed",
            attempts,
            None,
            None,
            Some(why),
            at,
            false,
        )
        .await
    };
    let switches = Switches::site(&Settings::cached(db).await);
    let on = match (switches.part::<OutgoingWebhooks>(), enabled) {
        (Some(on), enabled) if enabled != 0 => on,
        (delivering, _) => {
            give_up(match delivering {
                None => "Outgoing webhooks are turned off on this instance",
                Some(_) => "This webhook is off",
            })
            .await?;
            return Ok(false);
        }
    };
    let secret = match open_or(
        db,
        OUT_HOOK_TABLE,
        OUT_HOOK_COLUMN,
        &hook.to_string(),
        sealed,
        secret,
    )
    .await
    {
        Ok(secret) => secret,
        Err(e) => match e.downcast::<sqlx::Error>() {
            Ok(e) => return Err(e.into()),
            Err(e) => {
                tracing::warn!("outgoing P2P webhook {hook}: {e:#}");
                give_up(SECRET_LOST).await?;
                return Ok(false);
            }
        },
    };
    let told = stored.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let (Some(event), Some(told)) = (known_event(&event), told) else {
        give_up("Unknown event").await?;
        return Ok(false);
    };
    attempt(
        state,
        policy,
        &on,
        PEER,
        Ready {
            id,
            hook,
            attempts,
            created,
            url: &url,
            secret: &secret,
            server: &room,
            event,
            data: &told,
        },
        at,
    )
    .await
}

/// Deletes deliveries past the days a delivery log is kept.
pub(crate) async fn sweep(db: &Db, cutoff: i64) -> sqlx::Result<u64> {
    crate::db::delete_batched(
        db,
        "DELETE FROM p2p_out_deliveries WHERE id IN (SELECT id FROM p2p_out_deliveries WHERE created_at < $1 LIMIT $2)",
        cutoff,
    )
    .await
}

#[cfg(test)]
mod tests;
