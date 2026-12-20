//! Moving to another device: the rendezvous and relay the two devices pair over. What crosses
//! the relay is sealed between the two devices; the site sees sizes and timing only.

use crate::api::SettingsExt as _;
use std::net::{IpAddr, Ipv4Addr};

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rchat_settings::features::DeviceMove;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::api::access::not_found;
use crate::api::access::switches::Switches;
use crate::api::{ApiError, ApiErrorBody, MaybeAuthed, Settings};
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

pub(crate) mod grants;
pub(crate) mod relay;

pub use relay::Runtime;
use relay::{Caps, Claimant, Lookup, Refused};

/// A move code the new device shows.
#[derive(Serialize, ToSchema)]
pub struct MoveSlot {
    /// The slot's id, 22 base64url characters. The new device's scanned code carries it.
    pub slot: String,
    /// The code to type on the old device: 8 characters of Crockford base32, shown as two
    /// groups of four.
    pub code: String,
    /// The new device's seat: it opens the relay with this.
    pub seat: String,
    /// Unix seconds when the code stops working unless the old device claimed it.
    pub expires_at: i64,
}

/// The slot the old device claims: by the typed code or by the slot id from a scanned code.
#[derive(Deserialize, ToSchema)]
pub struct MoveClaimReq {
    /// The typed code. Case and dashes don't matter; O reads as 0 and I or L as 1.
    pub code: Option<String>,
    /// The slot id from a scanned code.
    pub slot: Option<String>,
}

/// A claimed slot: the old device opens the relay with it.
#[derive(Serialize, ToSchema)]
pub struct MoveClaim {
    /// The slot's id.
    pub slot: String,
    /// The old device's seat.
    pub seat: String,
    /// Unix seconds when the move ends.
    pub expires_at: i64,
    /// Bytes this site relays for the move.
    pub limit_bytes: u64,
}

fn on(settings: &Settings) -> Result<(), ApiError> {
    Switches::site(settings).on::<DeviceMove>().map(|_| ())
}

fn addr_of(key: &ClientIp, extensions: &Extensions, headers: &HeaderMap) -> IpAddr {
    key.of(extensions, headers)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

fn refusal(r: Refused) -> ApiError {
    match r {
        Refused::Absent => not_found(),
        Refused::Rate(wait) => ApiError::rate(
            "Too many move codes from your network. Try again later",
            Some(wait.as_secs().max(1)),
        ),
        Refused::SlotsFull => ApiError::capacity(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many move codes are waiting. Try again in a moment",
            &rchat_settings::items::DEVICE_MOVE_SLOTS_TOTAL,
            Some(30),
        ),
        Refused::RelaysFull => ApiError::capacity(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many moves are running. Try again later",
            &rchat_settings::items::DEVICE_MOVE_RELAYS_TOTAL,
            Some(60),
        ),
    }
}

/// Make a move code
///
/// The new device asks for a code to show. No authentication. Each network (an IPv6 /64 counts
/// as one) makes or enters at most `DEVICE_MOVE_SLOTS_PER_NETWORK_PER_HOUR` codes each hour, and
/// at most `DEVICE_MOVE_SLOTS_TOTAL` codes wait at once. A code waits
/// `DEVICE_MOVE_PAIR_SECONDS` for the old device. Codes live in the process that made them.
#[utoipa::path(post, path = "/api/v1/move/slots", tag = "Account", operation_id = "create_move_slot", responses((status = 200, description = "The code", body = MoveSlot), (status = 404, description = "Moves are off on this site (reason `off_site`, control `device_move`)", body = ApiErrorBody), (status = 429, description = "Too many codes from this network (reason `rate`, `Retry-After`), or too many requests in the strict bucket", body = ApiErrorBody), (status = 503, description = "Too many codes waiting (reason `capacity`)", body = ApiErrorBody)), security(()))]
pub(crate) async fn create_slot(
    State(state): State<AppState>,
    Extension(key): Extension<ClientIp>,
    extensions: Extensions,
    headers: HeaderMap,
) -> Result<Json<MoveSlot>, ApiError> {
    on(&Settings::cached(&state.db).await)?;
    let caps = Caps::of(&state.limits);
    let made = state
        .moves
        .make(
            addr_of(&key, &extensions, &headers),
            &caps,
            state.clock.unix(),
        )
        .map_err(refusal)?;
    Ok(Json(MoveSlot {
        slot: made.slot,
        code: made.code,
        seat: made.seat,
        expires_at: made.expires_at,
    }))
}

/// Claim a move code
///
/// The old device claims the new device's code. Signed in with an account of this site, the
/// move may relay `DEVICE_MOVE_RELAY_MIB`, counted against the account
/// (`DEVICE_MOVE_ACCOUNT_MIB_PER_DAY` each UTC day); without one, `DEVICE_MOVE_RELAY_ANON_MIB`.
/// A code is claimed once. Entering codes counts toward the network's hourly codes. At most
/// `DEVICE_MOVE_RELAYS_PER_NETWORK` moves from one network and `DEVICE_MOVE_RELAYS_TOTAL` in all
/// run at once. A move ends `DEVICE_MOVE_SESSION_MINUTES` after its claim.
#[utoipa::path(post, path = "/api/v1/move/claims", tag = "Account", operation_id = "claim_move_slot", request_body = MoveClaimReq, responses((status = 200, description = "The claimed slot", body = MoveClaim), (status = 404, description = "Moves are off on this site (reason `off_site`), or no waiting code or slot matches", body = ApiErrorBody), (status = 429, description = "Too many codes from this network (reason `rate`, `Retry-After`), or too many requests in the strict bucket", body = ApiErrorBody), (status = 503, description = "Too many moves running (reason `capacity`)", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn claim_slot(
    State(state): State<AppState>,
    Extension(key): Extension<ClientIp>,
    extensions: Extensions,
    headers: HeaderMap,
    MaybeAuthed(user): MaybeAuthed,
    Json(MoveClaimReq { code, slot }): Json<MoveClaimReq>,
) -> Result<Json<MoveClaim>, ApiError> {
    on(&Settings::cached(&state.db).await)?;
    let by = match (&code, &slot) {
        (Some(code), None) => Lookup::Code(code),
        (None, Some(slot)) => Lookup::Slot(slot),
        _ => return Err(ApiError::invalid("Give a code or a slot", "code")),
    };
    let who = match user {
        Some(user) => Claimant::Account(user.username),
        None => Claimant::Anonymous,
    };
    let caps = Caps::of(&state.limits);
    let claimed = state
        .moves
        .claim(
            by,
            who,
            addr_of(&key, &extensions, &headers),
            &caps,
            state.clock.unix(),
        )
        .map_err(refusal)?;
    Ok(Json(MoveClaim {
        slot: claimed.slot,
        seat: claimed.seat,
        expires_at: claimed.expires_at,
        limit_bytes: claimed.cap,
    }))
}

/// Which seat a relay socket takes.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MoveRelayQuery {
    /// The slot's id.
    pub slot: String,
    /// The seat from `POST /api/v1/move/slots` or `POST /api/v1/move/claims`.
    pub seat: String,
}

/// Open the move relay
///
/// A WebSocket that carries the frames of one move between its two devices. Each device opens it
/// with its seat; the relay passes binary frames from one to the other as they are once both are
/// connected, and drops frames sent while the other is away. Text frames from the relay:
/// `{"type":"joined","slot":...}` each time both devices are connected, `{"type":"left"}` when
/// the other device's socket closed. A seat opened again takes over: the older socket closes
/// with code 4004. The seat stays good until the move ends, so a device that lost its connection
/// opens it again.
///
/// Frames are at most 64 KiB. A socket may send 1000 frames at once and then 200 a second; one
/// that passes that, whose other side reads too slowly (256 frames queued), or that carries
/// nothing for 2 minutes while both devices are connected is closed. A device that waits alone
/// stays connected until the code or the move expires. Past the move's byte limit or the account's for the day,
/// both sockets close with code 4008 and reason `{"type":"closed","reason":"limit"}`. When the
/// move's time is up they close with code 4004 and reason `expired`. Answers 404 for an unknown
/// slot or seat and while moves are off.
#[utoipa::path(get, path = "/api/v1/move/relay", tag = "Realtime", params(MoveRelayQuery), responses((status = 101, description = "WebSocket upgrade"), (status = 404, description = "`Not found`: moves are off, or no such slot or seat", body = ApiErrorBody)), security(()))]
pub(crate) async fn relay_socket(
    State(state): State<AppState>,
    Query(MoveRelayQuery { slot, seat }): Query<MoveRelayQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(off) = on(&Settings::cached(&state.db).await) {
        state.moves.end_all();
        return off.into_response();
    }
    match state.moves.sit(&slot, &seat, state.clock.unix()) {
        Ok(seat) => {
            let caps = Caps::of(&state.limits);
            let clock = state.clock.clone();
            ws.max_message_size(relay::FRAME_MAX)
                .max_frame_size(relay::FRAME_MAX)
                .on_upgrade(move |socket| relay::serve(socket, seat, caps, clock))
        }
        Err(_) => not_found().into_response(),
    }
}

#[cfg(test)]
mod tests;
