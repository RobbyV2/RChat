//! Guest connections in the voice of published P2P servers: joining a channel through the
//! access gate, leaving, and the negotiation with the others there.

use super::WsEvent;
use super::calls::voice_on;
use crate::api::Settings;
use crate::api::SettingsExt as _;
use crate::api::access::ResolvedRoom;
use crate::api::access::rooms::follow_room;
use crate::api::bridge::voice::{GUESTS_NO_VOICE, Guest, SeatHeld, ended};
use crate::api::guest_switch::GuestSwitch as _;
use crate::state::AppState;

/// What an account is told: voice in published servers is for guests.
pub(super) const NO_VOICE: &str = "You can't join this voice channel.";

/// The published room `publication` while a guest may use its voice now: the instance takes
/// calls and lets guests into voice, and the room is readable and lets guests into voice.
async fn open_room(state: &AppState, publication: &str) -> Result<ResolvedRoom, String> {
    let settings = Settings::cached(&state.db).await;
    voice_on(&settings).map_err(|r| r.into_parts().0)?;
    let on = settings.guest_voice().ok_or(GUESTS_NO_VOICE)?;
    let room = follow_room(&state.db, publication, false)
        .await
        .map_err(|_| crate::api::rooms::DOWN.to_string())?
        .ok_or(GUESTS_NO_VOICE)?;
    room.guest_seat(&on).map_err(|_| GUESTS_NO_VOICE)?;
    Ok(room)
}

/// Seats the guest in channel `channel` of `room`, giving up the seat it held; the event that
/// says why not otherwise.
pub(super) async fn join(
    state: &AppState,
    room: &ResolvedRoom,
    guest: Guest<'_>,
    channel: &str,
    held: &mut Option<SeatHeld>,
) -> Option<WsEvent> {
    *held = None;
    let name = guest.name.to_string();
    let settings = Settings::cached(&state.db).await;
    let Some(on) = settings.guest_voice() else {
        return Some(ended(
            &name,
            room.publication(),
            channel,
            GUESTS_NO_VOICE.into(),
        ));
    };
    let right = match room.guest_seat(&on) {
        Ok(right) => right,
        Err(_) => {
            return Some(ended(
                &name,
                room.publication(),
                channel,
                GUESTS_NO_VOICE.into(),
            ));
        }
    };
    match state.bridge.seat_guest(state, right, guest, channel).await {
        Ok(seat) => {
            *held = Some(seat);
            None
        }
        Err(why) => Some(ended(&name, room.publication(), channel, why)),
    }
}

/// A guest of the realtime socket joins a voice channel of a published room.
pub(super) async fn join_room(
    state: &AppState,
    guest: Guest<'_>,
    publication: &str,
    channel: &str,
    held: &mut Option<SeatHeld>,
) -> Option<WsEvent> {
    match open_room(state, publication).await {
        Ok(room) => join(state, &room, guest, channel, held).await,
        Err(why) => {
            *held = None;
            Some(ended(guest.name, publication, channel, why))
        }
    }
}

/// A negotiation step of the seated guest `name` for `to`.
pub(super) fn signal(
    state: &AppState,
    name: &str,
    held: Option<&SeatHeld>,
    to: &str,
    payload: serde_json::Value,
) {
    let Some(held) = held else {
        return;
    };
    let size = serde_json::to_string(&payload).map_or(usize::MAX, |p| p.len());
    if state.hub.signal_ok(name, size) {
        state.bridge.guest_signal(state, held, to, payload);
    }
}

/// Whether `ev` may end the seat: the instance's settings or the room changed.
pub(super) fn touches(held: &SeatHeld, ev: &WsEvent) -> bool {
    match ev {
        WsEvent::SettingsChanged { .. } => true,
        WsEvent::RoomUpdated { publication } => publication == held.publication(),
        _ => false,
    }
}

/// After `ev`, the seat ends when the guest may no longer use the room's voice; the event that
/// tells it.
pub(super) async fn recheck(
    state: &AppState,
    name: &str,
    held: &mut Option<SeatHeld>,
    ev: &WsEvent,
) -> Option<WsEvent> {
    let seat = held.as_ref().filter(|seat| touches(seat, ev))?;
    let why = open_room(state, seat.publication()).await.err()?;
    let seat = held.take()?;
    Some(ended(name, seat.publication(), seat.channel(), why))
}
