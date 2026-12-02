//! Incoming webhooks of P2P rooms. The instance of one member keeps the URL and the posts that
//! wait; a device of that account signs each post into the room and acknowledges it. The room
//! itself never learns the URL or the token.

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use tokio::time::Instant;
use utoipa::ToSchema;

use super::{
    HOOK_PACE, hook_pace, new_token, same, site_switches, switched_on, token_hash, unknown,
};
use crate::api::access::{P2pKept, not_found, p2p_owned};
use crate::api::budget::slow_down;
use crate::api::features::Feature;
use crate::api::rich_embeds::{Cards, RichEmbed};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, media, ok, seal};
use crate::crypt::copies::{self, HOOK_POSTS};
use crate::db::{Db, is_sqlite, pepper};
use crate::identity::p2p_key;
use crate::state::AppState;
use crate::ws::WsEvent;
use rchat_content::hooks::check_post;

/// Posts one pull returns, and ids one acknowledgement takes.
pub const PULL_MAX: i64 = 50;
/// Largest request body of one post.
const BODY_MAX: usize = 64 * 1024;
const ID_MAX: usize = 64;

/// A webhook of one of your P2P rooms.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pHook {
    /// Its id on this instance.
    pub id: i64,
    /// Your P2P identity that keeps it.
    pub ik: String,
    /// The room id.
    pub room: String,
    /// The id the room's own records give it.
    pub hook: String,
    /// Unix seconds.
    pub created_at: i64,
    /// When it last took a post, Unix seconds; `null` if never.
    pub last_used_at: Option<i64>,
    /// Posts waiting for one of your devices.
    pub pending: i64,
}

/// A webhook with its token, returned once when it is made or its token is reset.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pHookSecret {
    #[serde(flatten)]
    pub webhook: P2pHook,
    /// The secret part of its URL. Shown only now; only a keyed hash is stored.
    pub token: String,
    /// The path to post to, `/api/v1/p2p/hooks/{id}/{token}`.
    pub path: String,
}

/// Which room record a new webhook belongs to.
#[derive(Deserialize, ToSchema)]
pub struct NewP2pHook {
    /// Your P2P identity key (base64url Ed25519).
    pub ik: String,
    /// The room id (base64url).
    pub room: String,
    /// The id the room's own records give the webhook (base64url).
    pub hook: String,
}

/// A post through the webhook of a P2P room. It needs `content` or an embed. Files are not
/// taken.
#[derive(Default, Deserialize, ToSchema)]
pub struct P2pExecuteReq {
    /// Text of the message. It is not filtered.
    #[serde(default)]
    pub content: String,
    /// At most 5 rich embeds.
    #[serde(default)]
    pub embeds: Vec<RichEmbed>,
}

/// What a waiting post says, as the device that signs it reads it. It shows under the name the
/// room's own record gives the webhook.
#[derive(Serialize, Deserialize, ToSchema, Debug, PartialEq)]
pub struct P2pPostBody {
    /// Text of the message, as it was posted.
    pub content: String,
    /// Its rich embeds, at most 5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<RichEmbed>,
}

/// A post waiting for a device of the webhook's account.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pHookPost {
    /// Its id, which the signed message carries so a post shows once.
    pub id: i64,
    /// `null` when the stored post can't be opened; acknowledge it to drop it.
    pub body: Option<P2pPostBody>,
    /// Unix seconds.
    pub created_at: i64,
}

/// The id of a queued post.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct P2pPostQueued {
    /// The post's id on this instance.
    pub id: i64,
}

/// The posts a device has signed.
#[derive(Deserialize, ToSchema)]
pub struct P2pPostAck {
    /// At most 50 post ids.
    pub ids: Vec<i64>,
}

/// P2P and incoming webhooks on, else the uniform 404.
async fn hooks_on(db: &Db) -> Result<(), ApiError> {
    switched_on(&site_switches(db).await)?;
    let settings = Settings::cached(db).await;
    match settings.on(Feature::P2p) {
        true => Ok(()),
        false => Err(crate::api::policy::refused(
            Feature::P2p.item(),
            not_found(),
        )),
    }
}

fn id_like(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= ID_MAX
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn path_of(id: i64, token: &str) -> String {
    format!("/api/v1/p2p/hooks/{id}/{token}")
}

const HOOK_COLS: &str = "h.id, h.ik, h.room, h.hook, h.created_at, h.last_used_at, (SELECT COUNT(*) FROM p2p_hook_posts p WHERE p.hook_id = h.id AND p.expires_at > $1)";

fn hook_view(r: &sqlx::any::AnyRow) -> sqlx::Result<P2pHook> {
    Ok(P2pHook {
        id: r.try_get(0)?,
        ik: r.try_get(1)?,
        room: r.try_get(2)?,
        hook: r.try_get(3)?,
        created_at: r.try_get(4)?,
        last_used_at: r.try_get(5)?,
        pending: r.try_get(6)?,
    })
}

async fn view(db: &Db, id: i64, at: i64) -> Result<P2pHook, ApiError> {
    let sql = format!("SELECT {HOOK_COLS} FROM p2p_hooks h WHERE h.id = $2");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(at)
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    Ok(hook_view(&row)?)
}

/// List the webhooks of your P2P rooms
///
/// The incoming webhooks this account keeps here for its P2P rooms, at most
/// `P2P_HOOKS_PER_ACCOUNT`, with how many posts wait for a device. They belong to the account:
/// no server, channel or message of this instance is read. Answers 404 while `p2p` or
/// `incoming_webhooks` is off. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/p2p/hooks", tag = "Webhooks", responses((status = 200, description = "Your webhooks", body = [P2pHook]), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the `p2p` or `incoming_webhooks` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_hooks(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<P2pHook>>, ApiError> {
    let db = &state.db;
    hooks_on(db).await?;
    let sql =
        format!("SELECT {HOOK_COLS} FROM p2p_hooks h WHERE h.username = $2 ORDER BY h.id LIMIT $3");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(state.clock.unix())
        .bind(&user.username)
        .bind(state.limits.p2p_hooks_per_account)
        .fetch_all(&state.read())
        .await?;
    Ok(Json(
        rows.iter().map(hook_view).collect::<sqlx::Result<_>>()?,
    ))
}

/// Make a webhook for a P2P room
///
/// Makes the URL of the webhook `hook` of the room `room` for this account, or a new URL when
/// this account already keeps that webhook: the old URL stops working and its waiting posts are
/// dropped. The room's own records name the device identity that signs its posts; this instance
/// only keeps the URL and the posts that wait. At most `P2P_HOOKS_PER_ACCOUNT` per account.
/// Answers 404 while `p2p` or `incoming_webhooks` is off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/hooks", tag = "Webhooks", request_body = NewP2pHook, responses((status = 200, description = "The webhook with its token", body = P2pHookSecret), (status = 400, description = "`Invalid identity key`, `Invalid room` or `Invalid webhook id`, or past the webhooks an account may keep (reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the `p2p` or `incoming_webhooks` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(new): Json<NewP2pHook>,
) -> Result<Json<P2pHookSecret>, ApiError> {
    let db = &state.db;
    hooks_on(db).await?;
    let NewP2pHook { ik, room, hook } = new;
    if p2p_key(&ik).is_none() {
        return Err(ApiError::invalid("Invalid identity key", "ik"));
    }
    if !id_like(&room) {
        return Err(ApiError::invalid("Invalid room", "room"));
    }
    if !id_like(&hook) {
        return Err(ApiError::invalid("Invalid webhook id", "hook"));
    }
    let token = new_token();
    let hash = token_hash(&pepper(db).await?, &token);
    let t = state.clock.unix();
    let mut tx = match is_sqlite(db) {
        true => db.begin_with("BEGIN IMMEDIATE").await?,
        false => db.begin().await?,
    };
    let known: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM p2p_hooks WHERE username = $1 AND room = $2 AND hook = $3",
    )
    .bind(&user.username)
    .bind(&room)
    .bind(&hook)
    .fetch_optional(&mut *tx)
    .await?;
    let id = match known {
        Some(id) => {
            sqlx::query("UPDATE p2p_hooks SET token_hash = $1, ik = $2 WHERE id = $3")
                .bind(&hash)
                .bind(&ik)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM p2p_hook_posts WHERE hook_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            id
        }
        None => {
            let kept: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM p2p_hooks WHERE username = $1")
                    .bind(&user.username)
                    .fetch_one(&mut *tx)
                    .await?;
            if kept >= state.limits.p2p_hooks_per_account {
                return Err(ApiError::limit(
                    StatusCode::BAD_REQUEST,
                    "You keep as many P2P webhooks as you can. Delete one first",
                    &rchat_settings::items::P2P_HOOKS_PER_ACCOUNT,
                ));
            }
            sqlx::query_scalar("INSERT INTO p2p_hooks(username, ik, room, hook, token_hash, created_at) VALUES($1, $2, $3, $4, $5, $6) RETURNING id")
                .bind(&user.username)
                .bind(&ik)
                .bind(&room)
                .bind(&hook)
                .bind(&hash)
                .bind(t)
                .fetch_one(&mut *tx)
                .await?
        }
    };
    tx.commit().await?;
    Ok(Json(P2pHookSecret {
        webhook: view(db, id, t).await?,
        path: path_of(id, &token),
        token,
    }))
}

/// Reset the token of a P2P room's webhook
///
/// Makes a new URL for your webhook `id`: the old one stops working right away. Posts that
/// already wait stay. Someone else's webhook and one that does not exist get the same 404, as
/// while `p2p` or `incoming_webhooks` is off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/hooks/{id}/token", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "The webhook with its new token", body = P2pHookSecret), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` or `incoming_webhooks` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_hook_token(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<P2pHookSecret>, ApiError> {
    let db = &state.db;
    hooks_on(db).await?;
    let owned = p2p_owned(db, &user, P2pKept::Hook, id).await?;
    let token = new_token();
    let hash = token_hash(&pepper(db).await?, &token);
    sqlx::query("UPDATE p2p_hooks SET token_hash = $1 WHERE id = $2")
        .bind(&hash)
        .bind(owned.id())
        .execute(db)
        .await?;
    Ok(Json(P2pHookSecret {
        webhook: view(db, owned.id(), state.clock.unix()).await?,
        path: path_of(owned.id(), &token),
        token,
    }))
}

/// Delete a P2P room's webhook
///
/// Your webhook `id` and its waiting posts go; its URL stops working. Messages already signed
/// into the room stay. Someone else's webhook and one that does not exist get the same 404.
/// General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/p2p/hooks/{id}", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "Deleted", body = OkResp), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_hook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let owned = p2p_owned(db, &user, P2pKept::Hook, id).await?;
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM p2p_hook_posts WHERE hook_id = $1")
        .bind(owned.id())
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM p2p_hooks WHERE id = $1")
        .bind(owned.id())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

struct Target {
    id: i64,
    username: String,
}

/// The webhook a URL names. Wrong ids and tokens get the same answer in the same time.
async fn hook_for(db: &Db, id: &str, token: &str) -> Result<Target, ApiError> {
    let pepper = pepper(db).await?;
    let given = token_hash(&pepper, token);
    let row = match id.parse::<i64>() {
        Ok(id) if id > 0 => {
            sqlx::query("SELECT id, username, token_hash FROM p2p_hooks WHERE id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
        }
        Ok(_) | Err(_) => None,
    };
    let stored: String = match &row {
        Some(r) => r.try_get(2)?,
        None => token_hash(&pepper, "\n"),
    };
    match (row, same(stored.as_bytes(), given.as_bytes())) {
        (Some(r), true) => Ok(Target {
            id: r.try_get(0)?,
            username: r.try_get(1)?,
        }),
        (_, _) => Err(unknown()),
    }
}

fn paced(state: &AppState, hook: i64) -> Result<(), ApiError> {
    let pool = crate::db::pool_key(&state.db);
    match HOOK_PACE
        .under(hook_pace(state.limits.webhook_hook_burst))
        .take(&format!("{pool}\np{hook}"), 1.0, Instant::now())
    {
        true => Ok(()),
        false => Err(slow_down()),
    }
}

async fn read_post(state: &AppState, req: Request) -> Result<P2pPostBody, ApiError> {
    let json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("application/json"));
    if !json {
        return Err(ApiError::invalid(
            "Send JSON. Webhooks of P2P servers take no files",
            "body",
        ));
    }
    let declared = media::declared_length(req.headers());
    let bytes = media::read_json(req.into_body().into_data_stream(), declared, BODY_MAX).await?;
    let P2pExecuteReq { content, embeds } =
        serde_json::from_slice(&bytes).map_err(|e| ApiError::invalid(e.to_string(), "body"))?;
    let cards = Cards::peer(embeds)?;
    let body = P2pPostBody {
        content,
        embeds: cards.list().to_vec(),
    };
    let queued = serde_json::to_string(&body)
        .map_err(ApiError::internal)?
        .len();
    let most = usize::try_from(state.limits.p2p_hook_post_bytes).unwrap_or(usize::MAX);
    check_post(&body.content, body.embeds.len(), queued, most).map_err(|refusal| {
        use rchat_content::hooks::PostRefusal;
        match refusal {
            PostRefusal::Empty => ApiError::invalid(refusal.text(), "content"),
            PostRefusal::TooLarge => ApiError::limit(
                StatusCode::PAYLOAD_TOO_LARGE,
                refusal.text(),
                &rchat_settings::items::P2P_HOOK_POST_BYTES,
            ),
        }
    })?;
    Ok(body)
}

/// Post through the webhook of a P2P room
///
/// Queues a message for the P2P room the webhook belongs to. No bearer token: the URL is the
/// secret. A device of the webhook's account signs the post into the room the next time it is
/// online, so a 202 says the post waits, not that the room has it. The text is not filtered:
/// this instance can't moderate P2P rooms. JSON only, no files; the queued post is at most
/// `P2P_HOOK_POST_BYTES` bytes, at most `P2P_HOOK_QUEUE_MAX` posts wait per webhook, and a post
/// waits at most `P2P_HOOK_POST_HOURS` hours. Wrong ids and tokens get the same 404. Webhook
/// rate-limit bucket, and `WEBHOOK_HOOK_BURST` posts per webhook every 2 seconds.
#[utoipa::path(post, path = "/api/v1/p2p/hooks/{id}/{token}", tag = "Webhooks", params(("id" = String, Path, description = "Webhook id"), ("token" = String, Path, description = "Webhook token")), request_body = P2pExecuteReq, responses((status = 202, description = "Queued", body = P2pPostQueued), (status = 400, description = "Not JSON (`Send JSON. Webhooks of P2P servers take no files`), an empty post or invalid embeds", body = ApiErrorBody), (status = 404, description = "`Unknown webhook`: no such webhook or a wrong token (identical responses). `Not found`: the `p2p` or `incoming_webhooks` switch is off", body = ApiErrorBody), (status = 413, description = "`This post is too large for a P2P server` (reason `limit`), or a body over 64 KiB", body = ApiErrorBody), (status = 429, description = "Too many requests, or `Too many posts are waiting for this webhook` (reason `limit`): a device of its account has to come online", body = ApiErrorBody)), security(()))]
pub(crate) async fn execute_hook(
    State(state): State<AppState>,
    Path((id, token)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    let db = &state.db;
    hooks_on(db).await?;
    let hook = hook_for(db, &id, &token).await?;
    paced(&state, hook.id)?;
    let body = read_post(&state, req).await?;
    let text = serde_json::to_string(&body).map_err(ApiError::internal)?;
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
    let queued: Option<i64> = sqlx::query_scalar("INSERT INTO p2p_hook_posts(hook_id, body, created_at, expires_at) SELECT $1, $2, $3, $4 WHERE (SELECT COUNT(*) FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $3) < $5 RETURNING id")
        .bind(hook.id)
        .bind(plain)
        .bind(t)
        .bind(t + state.limits.p2p_hook_post_hours * 3600)
        .bind(state.limits.p2p_hook_queue_max)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(post) = queued else {
        return Err(ApiError::limit(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many posts are waiting for this webhook",
            &rchat_settings::items::P2P_HOOK_QUEUE_MAX,
        ));
    };
    if let Some(sealer) = &sealer {
        sqlx::query("UPDATE p2p_hook_posts SET body_sealed = $1 WHERE id = $2")
            .bind(sealer.seal(HOOK_POSTS, &post.to_string(), text.as_bytes()))
            .bind(post)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE p2p_hooks SET last_used_at = $1 WHERE id = $2")
        .bind(t)
        .bind(hook.id)
        .execute(&mut *tx)
        .await?;
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $2",
    )
    .bind(hook.id)
    .bind(t)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::P2pHookQueued {
        username: hook.username,
        hook_id: hook.id,
        pending,
    });
    Ok((StatusCode::ACCEPTED, Json(P2pPostQueued { id: post })).into_response())
}

/// Read the posts waiting for a P2P room's webhook
///
/// The oldest posts of your webhook `id` that wait, at most 50. A device of yours signs each
/// into the room and then acknowledges it. Someone else's webhook and one that does not exist
/// get the same 404. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/p2p/hooks/{id}/posts", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "The waiting posts, oldest first", body = [P2pHookPost]), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours, or the `p2p` or `incoming_webhooks` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_posts(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<Vec<P2pHookPost>>, ApiError> {
    let db = &state.db;
    hooks_on(db).await?;
    let owned = p2p_owned(db, &user, P2pKept::Hook, id).await?;
    let rows = sqlx::query("SELECT id, body, body_sealed, created_at FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $2 ORDER BY id LIMIT $3")
        .bind(owned.id())
        .bind(state.clock.unix())
        .bind(PULL_MAX)
        .fetch_all(db)
        .await?;
    let opener = copies::Opener::of_rows(db, &rows, 2).await?;
    let mut posts = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: i64 = row.try_get(0)?;
        let record: Option<Vec<u8>> = row.try_get(2)?;
        let text = copies::text_or(
            &opener,
            HOOK_POSTS,
            &id.to_string(),
            record.as_deref(),
            row.try_get(1)?,
        );
        posts.push(P2pHookPost {
            id,
            body: text.and_then(|t| serde_json::from_str(&t).ok()),
            created_at: row.try_get(3)?,
        });
    }
    Ok(Json(posts))
}

/// Acknowledge posts of a P2P room's webhook
///
/// Drops the posts `ids` of your webhook `id`: a device of yours has signed them into the room.
/// Ids that are not waiting are ignored. Someone else's webhook and one that does not exist get
/// the same 404. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/p2p/hooks/{id}/posts/ack", tag = "Webhooks", params(("id" = i64, Path, description = "Webhook id")), request_body = P2pPostAck, responses((status = 200, description = "Dropped", body = OkResp), (status = 400, description = "More than 50 ids (`At most 50 posts at a time`), or a non-numeric id (plain-text framework error)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such webhook of yours", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn ack_posts(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(ack): Json<P2pPostAck>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let owned = p2p_owned(db, &user, P2pKept::Hook, id).await?;
    if ack.ids.len() as i64 > PULL_MAX {
        return Err(ApiError::invalid("At most 50 posts at a time", "ids"));
    }
    for post in &ack.ids {
        sqlx::query("DELETE FROM p2p_hook_posts WHERE id = $1 AND hook_id = $2")
            .bind(post)
            .bind(owned.id())
            .execute(db)
            .await?;
    }
    Ok(ok())
}

/// Deletes posts that waited past their time.
pub(crate) async fn sweep(db: &Db, t: i64) -> sqlx::Result<u64> {
    crate::db::delete_batched(
        db,
        "DELETE FROM p2p_hook_posts WHERE id IN (SELECT id FROM p2p_hook_posts WHERE expires_at < $1 LIMIT $2)",
        t,
    )
    .await
}

#[cfg(test)]
mod tests;
