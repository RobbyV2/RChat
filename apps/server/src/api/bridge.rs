use crate::api::SettingsExt as _;
use std::net::{IpAddr, Ipv4Addr};

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rchat_p2p_proto::bridge as wire;
use rchat_settings::features::{P2pFeature, WidgetBridge};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::not_found;
use crate::api::access::switches::{On, Switches};
use crate::api::admin::SiteAdmin;
use crate::api::features::Feature;
use crate::api::instance::Peer;
use crate::api::{
    ApiError, ApiErrorBody, Authed, OkResp, Paged, Settings, cursor_int, decode_cursor,
    encode_cursor, ok,
};
use crate::db::Db;
use crate::identity::{BINDING_TTL_SECS, BRIDGE_AUD, BridgeClaims};
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

pub(crate) mod relay;
#[cfg(test)]
mod tests;
pub(crate) mod voice;

pub use relay::Runtime;
use relay::{Fact, NoSeat, PipeCaps, Refusal};
pub(crate) use relay::{Question, Unanswered};

const PAGE: i64 = 50;
/// The longest invite code the bridge is handed.
const CODE_MAX: usize = 4096;
/// The longest room id and room name kept for a publication.
const ROOM_MAX: usize = 128;
const NAME_MAX: usize = 100;
const DOWN: &str = "Try again later";
const FULL: &str = "The widget bridge is full on this instance";
const BAD_INVITE: &str = "That invite didn't work";

/// Whether the instance serves P2P rooms through its bridge.
pub(crate) fn serves(settings: &Settings) -> bool {
    settings.on(Feature::P2p) && settings.on(Feature::WidgetBridge)
}

/// The bridge is on for the site: both switches, or the uniform 404.
struct BridgeOn<'a> {
    _p2p: On<'a, P2pFeature>,
    _bridge: On<'a, WidgetBridge>,
}

fn bridge_on(switches: &Switches) -> Result<BridgeOn<'_>, ApiError> {
    let off = |f: Feature| crate::api::policy::refused(f.item(), not_found());
    Ok(BridgeOn {
        _p2p: switches.part().ok_or_else(|| off(Feature::P2p))?,
        _bridge: switches.part().ok_or_else(|| off(Feature::WidgetBridge))?,
    })
}

fn down() -> ApiError {
    ApiError::unavailable(DOWN, Some(30))
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn flag(on: bool) -> i64 {
    i64::from(on)
}

/// Records that the bridge `ik` joined `room`, and gives the publication's id. None when the
/// instance already publishes `max` other rooms.
pub(crate) async fn publish(
    db: &Db,
    ik: &str,
    room: &str,
    name: &str,
    max: i64,
    t: i64,
) -> sqlx::Result<Option<String>> {
    if room.is_empty() || room.len() > ROOM_MAX {
        return Ok(None);
    }
    let mut tx = db.begin().await?;
    let _held = crate::db::accounts::hold_count(&mut tx, "room publications", "").await?;
    let others: i64 = sqlx::query("SELECT COUNT(*) FROM room_publications WHERE room <> $1")
        .bind(room)
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
    if others >= max {
        return Ok(None);
    }
    sqlx::query("INSERT INTO room_publications(id, room, bridge_ik, name, created_at, updated_at) VALUES($1, $2, $3, $4, $5, $5) ON CONFLICT(room) DO UPDATE SET bridge_ik = excluded.bridge_ik, name = excluded.name, updated_at = excluded.updated_at")
        .bind(crate::identity::random_id())
        .bind(room)
        .bind(ik)
        .bind(clip(name, NAME_MAX))
        .bind(t)
        .execute(&mut *tx)
        .await?;
    let id: String = sqlx::query("SELECT id FROM room_publications WHERE room = $1")
        .bind(room)
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
    tx.commit().await?;
    Ok(Some(id))
}

/// Brings the publications in line with the rooms the bridge says it is published in: names and
/// what visitors may do follow the rooms, and the publication of a room the bridge has left is
/// removed. Gives the rooms that have no publication, which the bridge is to leave, and the
/// publications that changed.
pub(crate) async fn reconcile(db: &Db, rooms: &[Fact], t: i64) -> sqlx::Result<Reconciled> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query("SELECT room, name, read, chat, voice, id FROM room_publications")
        .fetch_all(&mut *tx)
        .await?;
    let mut kept = std::collections::HashMap::with_capacity(rows.len());
    for r in &rows {
        let room: String = r.try_get(0)?;
        let name: String = r.try_get(1)?;
        let flags: (i64, i64, i64) = (r.try_get(2)?, r.try_get(3)?, r.try_get(4)?);
        let id: String = r.try_get(5)?;
        kept.insert(room, ((name, flags), id));
    }
    let mut strays = Vec::new();
    let mut changed = Vec::new();
    for fact in rooms {
        let Fact {
            room,
            name,
            read,
            chat,
            voice,
        } = fact;
        let name = clip(name, NAME_MAX);
        let flags = (flag(*read), flag(*chat), flag(*voice));
        match kept.remove(room) {
            None => strays.push(room.clone()),
            Some((had, _)) if had == (name.clone(), flags) => {}
            Some((_, id)) => {
                changed.push(id);
                sqlx::query("UPDATE room_publications SET name = $1, read = $2, chat = $3, voice = $4, updated_at = $5 WHERE room = $6")
                    .bind(name)
                    .bind(flags.0)
                    .bind(flags.1)
                    .bind(flags.2)
                    .bind(t)
                    .bind(room)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    for (room, (_, id)) in kept {
        sqlx::query("DELETE FROM room_publications WHERE room = $1")
            .bind(room)
            .execute(&mut *tx)
            .await?;
        changed.push(id);
    }
    tx.commit().await?;
    Ok(Reconciled { strays, changed })
}

/// The id of the publication of `room`, when it has one.
pub(crate) async fn publication_of(db: &Db, room: &str) -> Option<String> {
    sqlx::query_scalar("SELECT id FROM room_publications WHERE room = $1")
        .bind(room)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

/// What bringing the publications in line found: the rooms without a publication, and the
/// publications whose name or visitor rules changed or that ended.
pub(crate) struct Reconciled {
    pub strays: Vec<String>,
    pub changed: Vec<String>,
}

/// The instance's widget bridge.
#[derive(Serialize, ToSchema)]
pub struct BridgeCard {
    /// The bridge's P2P identity key (base64url Ed25519).
    pub ik: String,
    /// The peer id its devices of this instance reach it under, through `GET /api/v1/p2p/pipe`.
    pub peer: String,
    /// The instance's host.
    pub host: String,
    /// JWT by the instance key (`alg` `RC-H1`) with audience `rchat-p2p-bridge`: `ik` and `peer`
    /// are this instance's bridge, `sub` is `bridge@` and the instance's host. Valid for 7 days.
    pub proof: String,
    /// P2P servers published here now.
    pub servers: i64,
    /// Whether it is in as many as it may be (`WIDGET_BRIDGE_SERVERS_MAX`).
    pub full: bool,
}

/// Describe the widget bridge
///
/// The P2P member device this instance runs so that P2P servers can be published here: its
/// identity, the peer id members of this instance reach it under, and the instance's signed
/// statement that both are its bridge. A member device shows a member as the bridge only after
/// checking that statement against this instance's keys. Requires a bearer token; guests can't
/// call it. Answers 404 while the `p2p` or `widget_bridge` switch of `GET /api/v1/settings` is
/// off or no bridge is connected. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/bridge", tag = "Instance", responses((status = 200, description = "The bridge", body = BridgeCard), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the bridge is off or not connected", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn bridge_card(
    State(state): State<AppState>,
    Authed(_user): Authed,
    Peer(peer): Peer,
    headers: HeaderMap,
) -> Result<Json<BridgeCard>, ApiError> {
    let switches = Switches::site(&Settings::cached(&state.db).await);
    let on = bridge_on(&switches)?;
    let hello = state.bridge.hello().ok_or_else(not_found)?;
    let iss = state.instance.origin(peer, &headers);
    let host = state.instance.host(&iss);
    let iat = state.clock.unix();
    let proof = signed(
        &on,
        &state.instance.keys,
        BridgeClaims {
            iss,
            sub: format!("bridge@{host}"),
            aud: BRIDGE_AUD.to_string(),
            ik: hello.ik.clone(),
            peer: hello.peer.clone(),
            iat,
            exp: iat + BINDING_TTL_SECS,
        },
    )?;
    let servers: i64 = sqlx::query("SELECT COUNT(*) FROM room_publications")
        .fetch_one(&state.read())
        .await?
        .try_get(0)?;
    Ok(Json(BridgeCard {
        ik: hello.ik,
        peer: hello.peer,
        host,
        proof,
        servers,
        full: servers >= i64::from(state.limits.widget_bridge_servers_max),
    }))
}

fn signed(
    _on: &BridgeOn<'_>,
    keys: &crate::identity::Keyring,
    claims: BridgeClaims,
) -> Result<String, ApiError> {
    Ok(keys.sign(&claims)?)
}

/// Request body of `POST /api/v1/bridge/join`.
#[derive(Deserialize, ToSchema)]
pub struct BridgeJoin {
    /// An invite code of the P2P server, made by a member who holds Manage server there.
    pub code: String,
}

/// A P2P server published on this instance.
#[derive(Serialize, ToSchema)]
pub struct BridgePublication {
    /// The room id.
    pub room: String,
    /// The publication's id on this instance.
    pub id: String,
    /// Whether the room lets visitors read, as its members set it.
    pub read: bool,
    /// Whether the room lets guests send text.
    pub chat: bool,
    /// Whether the room lets guests join voice channels.
    pub voice: bool,
}

/// Publish a P2P server
///
/// Hands the instance's bridge an invite code of a P2P server. The bridge joins with it and
/// stays only when the code was made by a member who holds Manage server there; otherwise it
/// leaves and forgets the server. From then on the bridge is a member device of the server and
/// keeps what the server holds. The code is passed on as it is and never read here. Requires a
/// bearer token; guests can't call it. Answers 404 while the `p2p` or `widget_bridge` switch is
/// off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/bridge/join", tag = "Instance", request_body = BridgeJoin, responses((status = 200, description = "Published", body = BridgePublication), (status = 400, description = "`That invite didn't work` (reason `invalid`, field `code`), or `The widget bridge is full on this instance` (reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the bridge is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody), (status = 503, description = "`Try again later`: no bridge is connected, or it did not answer in time", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn bridge_join(
    State(state): State<AppState>,
    Authed(_user): Authed,
    Json(BridgeJoin { code }): Json<BridgeJoin>,
) -> Result<Json<BridgePublication>, ApiError> {
    let switches = Switches::site(&Settings::cached(&state.db).await);
    let _on = bridge_on(&switches)?;
    let code = code.trim();
    if code.is_empty() || code.len() > CODE_MAX {
        return Err(ApiError::invalid(BAD_INVITE, "code"));
    }
    match state.bridge.join(code).await {
        Ok(joined) => Ok(Json(BridgePublication {
            room: joined.room,
            id: joined.id,
            read: false,
            chat: false,
            voice: false,
        })),
        Err(Refusal::Full) => Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            FULL,
            &rchat_settings::items::WIDGET_BRIDGE_SERVERS_MAX,
        )),
        Err(Refusal::Invite) => Err(ApiError::invalid(BAD_INVITE, "code")),
        Err(Refusal::Down) => Err(down()),
    }
}

/// Look up the publication of a P2P server
///
/// The publication of the P2P server `room` on this instance, for whoever knows the room id.
/// Requires a bearer token; guests can't call it. A room that is not published here, and every
/// room while the `p2p` or `widget_bridge` switch is off, is the same 404. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/bridge/publications/{room}", tag = "Instance", params(("room" = String, Path, description = "The room id (base64url, 32 bytes)")), responses((status = 200, description = "The publication", body = BridgePublication), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn bridge_publication(
    State(state): State<AppState>,
    Authed(_user): Authed,
    Path(room): Path<String>,
) -> Result<Json<BridgePublication>, ApiError> {
    let db = &state.read();
    let switches = Switches::site(&Settings::cached(db).await);
    let _on = bridge_on(&switches)?;
    let row = sqlx::query("SELECT id, read, chat, voice FROM room_publications WHERE room = $1")
        .bind(&room)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(BridgePublication {
        room,
        id: row.try_get(0)?,
        read: row.try_get::<i64, _>(1)? != 0,
        chat: row.try_get::<i64, _>(2)? != 0,
        voice: row.try_get::<i64, _>(3)? != 0,
    }))
}

/// A P2P server published on this instance, as the site admin sees it.
#[derive(Serialize, ToSchema)]
pub struct AdminPublication {
    /// The publication's id.
    pub id: String,
    /// The room's name, as its members wrote it. Not filtered.
    pub name: String,
    /// Whether the room lets visitors read.
    pub read: bool,
    /// Whether the room lets guests send text.
    pub chat: bool,
    /// Whether the room lets guests join voice channels.
    pub voice: bool,
    /// When it was published, Unix seconds.
    pub created_at: i64,
    /// When the bridge last reported a change, Unix seconds.
    pub updated_at: i64,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PublicationsQuery {
    /// The `x-next-cursor` of the page before.
    pub cursor: Option<String>,
}

/// List published P2P servers
///
/// The P2P servers published on this instance through its bridge, newest first, 50 a page. Only
/// names and what visitors may do; never what the servers hold. Every page is written to the
/// instance audit log as `staff.p2p_data`. Site admin only; everyone else gets 404. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/publications", tag = "Admin", operation_id = "admin_list_publications", params(PublicationsQuery), responses((status = 200, description = "A page of publications", body = Vec<AdminPublication>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "`Staff access could not be recorded`", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_publications(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(PublicationsQuery { cursor }): Query<PublicationsQuery>,
) -> Result<Paged<AdminPublication>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let after = match cursor.as_deref() {
        Some(raw) => {
            let parts = decode_cursor(raw, 2)?;
            Some((cursor_int(&parts[0])?, parts[1].clone()))
        }
        None => None,
    };
    crate::api::staff_audit::publications(&state.db, &admin, None).await?;
    let (at, id) = after.unwrap_or((i64::MAX, String::new()));
    let rows = sqlx::query("SELECT id, name, read, chat, voice, created_at, updated_at FROM room_publications WHERE created_at < $1 OR (created_at = $1 AND id > $2) ORDER BY created_at DESC, id LIMIT $3")
        .bind(at)
        .bind(id)
        .bind(PAGE + 1)
        .fetch_all(&state.read())
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        out.push(AdminPublication {
            id: r.try_get(0)?,
            name: r.try_get(1)?,
            read: r.try_get::<i64, _>(2)? != 0,
            chat: r.try_get::<i64, _>(3)? != 0,
            voice: r.try_get::<i64, _>(4)? != 0,
            created_at: r.try_get(5)?,
            updated_at: r.try_get(6)?,
        });
    }
    let more = out.len() as i64 > PAGE;
    out.truncate(PAGE as usize);
    let next = match (more, out.last()) {
        (true, Some(last)) => Some(encode_cursor(&[&last.created_at.to_string(), &last.id])),
        (_, _) => None,
    };
    Ok(Paged(out, next))
}

/// Remove a published P2P server
///
/// Ends the publication `id`: the bridge leaves the P2P server and forgets what it held of it.
/// Written to the instance audit log as `staff.p2p_data`. Site admin only; everyone else, and an
/// id that is not published, gets 404. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/admin/publications/{id}", tag = "Admin", operation_id = "admin_remove_publication", params(("id" = String, Path, description = "The publication's id")), responses((status = 200, description = "Removed", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such publication, or the caller is not a site administrator", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "`Staff access could not be recorded`", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn remove_publication(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let room: String = sqlx::query("SELECT room FROM room_publications WHERE id = $1")
        .bind(&id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?
        .try_get(0)?;
    crate::api::staff_audit::publications(&state.db, &admin, Some(&id)).await?;
    sqlx::query("DELETE FROM room_publications WHERE id = $1")
        .bind(&id)
        .execute(&state.db)
        .await?;
    state.bridge.leave(&room);
    state.hub.broadcast(crate::ws::WsEvent::RoomUpdated {
        publication: id.clone(),
    });
    Ok(ok())
}

/// Open the bridge's link
///
/// The one WebSocket the instance's bridge process holds to the server, on loopback or a private
/// network. Not part of the public API: the reverse proxy never forwards `/api/internal/`, and
/// without `Authorization: Bearer <BRIDGE_SECRET>` (or with no secret set), and to any request that
/// is no WebSocket upgrade, it answers the 404 of a route that is not there.
pub(crate) async fn link(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let (Some(pass), Ok(ws)) = (state.bridge.admit(&headers), ws) else {
        return not_found().into_response();
    };
    let protobuf = headers
        .get(wire::HEADER)
        .is_some_and(|v| v == wire::PROTOCOL);
    let mut response = ws
        .max_message_size(relay::LINK_FRAME_MAX)
        .max_frame_size(relay::LINK_FRAME_MAX)
        .on_upgrade(move |socket| relay::serve_link(state, pass, socket, protobuf));
    if protobuf {
        response.headers_mut().insert(
            wire::HEADER,
            axum::http::HeaderValue::from_static(wire::PROTOCOL),
        );
    }
    response
}

/// Who opens a pipe and to whom.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PipeQuery {
    /// The peer id of the device that opens the pipe, at most 128 bytes.
    pub id: String,
    /// The bridge's peer id, from `GET /api/v1/bridge`.
    pub to: String,
    /// `bulk` for a pipe that carries files.
    pub kind: Option<String>,
    /// The number of the `PIPE` request this pipe answers.
    pub answer: Option<u64>,
}

/// Open a pipe to the widget bridge
///
/// A WebSocket that carries the frames of one P2P connection between a member device and the
/// instance's bridge, in place of a WebRTC data channel. The two ends run the same end-to-end
/// handshake and encryption as any P2P connection; the instance relays the binary frames as they
/// are and reads none of them. No authentication, like PeerJS signaling.
///
/// The bridge reaches a device by a `PIPE` message on the device's PeerJS signaling connection
/// (`src` the bridge's peer id, `payload.n` the request's number, `payload.kind` `bulk` for
/// files); the device then opens this pipe with `answer` set to that number. Clients that do not
/// know `PIPE` ignore it.
///
/// Frames are at most 64 KiB. A pipe relays 1000 frames at once and then 200 a second; one that
/// passes that, reads too slowly (256 frames queued) or stays silent for 2 minutes is closed. One
/// client address holds at most `PEERJS_PEERS_PER_IP` pipes and all addresses together
/// `PEERJS_CONCURRENT_LIMIT` (an IPv6 /64 counts as one address; forwarded headers count only
/// from trusted proxies). Answers 404 while the `p2p` or `widget_bridge` switch is off, no bridge
/// is connected, or `to` is not its peer id. Pipes of one process reach the bridge linked to
/// that process.
#[utoipa::path(get, path = "/api/v1/p2p/pipe", tag = "Realtime", params(PipeQuery), responses((status = 101, description = "WebSocket upgrade"), (status = 404, description = "`Not found`: the bridge is off or not connected, or `to` is not its peer id", body = ApiErrorBody), (status = 429, description = "`Too many connections` from this address or in all, or too many requests in the general bucket", body = ApiErrorBody)), security(()))]
pub(crate) async fn pipe(
    State(state): State<AppState>,
    Extension(key): Extension<ClientIp>,
    extensions: Extensions,
    headers: HeaderMap,
    Query(PipeQuery {
        id,
        to,
        kind,
        answer,
    }): Query<PipeQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let switches = Switches::site(&Settings::cached(&state.db).await);
    if let Err(off) = bridge_on(&switches) {
        return off.into_response();
    }
    let addr = key
        .of(&extensions, &headers)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let caps = PipeCaps {
        per_addr: state.limits.peerjs_peers_per_ip,
        total: state.limits.peerjs_concurrent_limit,
    };
    let bulk = kind.as_deref() == Some("bulk");
    match state.bridge.seat(addr, caps, &id, &to, bulk, answer) {
        Ok(seat) => ws
            .max_message_size(relay::FRAME_MAX)
            .max_frame_size(relay::FRAME_MAX)
            .on_upgrade(move |socket| relay::serve_pipe(socket, seat)),
        Err(NoSeat::Absent) => not_found().into_response(),
        Err(NoSeat::Busy) => ApiError::rate("Too many connections", None).into_response(),
    }
}
