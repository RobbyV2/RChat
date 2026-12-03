//! Guests in the voice channels of published P2P servers, as this instance holds them: where each
//! guest connection sits, the addresses the servers' moderators keep out of voice or muted, and
//! who the bridge says is in each channel with guests. The media runs between the guests and the
//! members; the instance and its bridge pass their negotiation on. In memory, in this process.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::relay::{Question, Runtime, Unanswered};
use crate::api::access::RoomSeat;
use crate::api::rooms::{DOWN, ID_MAX, NAME_MAX, clip};
use crate::state::AppState;
use crate::ws::WsEvent;

/// The most people one `room_voice` event lists.
pub(crate) const ROOM_VOICE_MAX: usize = 128;
/// The largest negotiation step passed on, as JSON.
const SIGNAL_MAX: usize = 16 * 1024;
/// The most moderated guests of one room a report is read for.
const MODERATED_MAX: usize = 100;

/// Why a guest's seat in voice ended, or was refused.
pub(crate) const GUESTS_NO_VOICE: &str = "Guests can't use voice in this server";
pub(crate) const VOICE_ENDED: &str = "Voice disconnected";

/// Someone in a voice channel of a published P2P server, as a guest there sees them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RoomVoiceUser {
    /// A member's P2P identity key, or a guest's voice name (`@guest:` and 16 hex digits).
    pub id: String,
    /// The name they show in the P2P server, or `Guest` and the start of a guest's id. Not
    /// filtered.
    pub name: String,
    /// A guest.
    #[serde(default)]
    pub guest: bool,
    /// They said their mic is off.
    #[serde(default)]
    pub muted: bool,
    /// They said their sound is off.
    #[serde(default)]
    pub deafened: bool,
    /// Nobody plays their audio: they may not speak there, or the P2P server's moderators muted
    /// them.
    #[serde(default)]
    pub silenced: bool,
}

struct Seated {
    seq: u64,
    name: String,
    publication: String,
    room: String,
    ch: String,
    addr: Option<IpAddr>,
}

#[derive(Default)]
pub(crate) struct Seats {
    seq: u64,
    by_g: HashMap<String, Seated>,
    /// Addresses kept out of a publication's voice, until a Unix second.
    blocks: HashMap<(String, IpAddr), i64>,
    /// Addresses muted for everyone in a publication's voice: until when, and the guest whose
    /// mute it follows.
    hushes: HashMap<(String, IpAddr), (i64, String)>,
    /// Who the bridge last said is in each channel with guests, by room and channel.
    rosters: HashMap<(String, String), Vec<RoomVoiceUser>>,
}

impl Seats {
    fn prune(&mut self, now: i64) {
        self.blocks.retain(|_, until| *until > now);
        self.hushes.retain(|_, (until, _)| *until > now);
    }

    fn hushed(&self, publication: &str, addr: Option<IpAddr>, now: i64) -> bool {
        addr.and_then(|a| self.hushes.get(&(publication.to_string(), a)))
            .is_some_and(|(until, _)| *until > now)
    }

    fn event(&self, seat: &Seated, now: i64, ended: Option<&str>) -> WsEvent {
        let users = match ended {
            Some(_) => Vec::new(),
            None => self
                .rosters
                .get(&(seat.room.clone(), seat.ch.clone()))
                .cloned()
                .unwrap_or_default(),
        };
        WsEvent::RoomVoice {
            to: seat.name.clone(),
            publication: seat.publication.clone(),
            channel: seat.ch.clone(),
            users: crate::bounded::Bounded::cut(users),
            hushed: self.hushed(&seat.publication, seat.addr, now),
            ended: ended.map(str::to_string),
        }
    }
}

/// A guest connection's seat in the voice of a published P2P server. Dropping it gives the seat
/// up and tells the bridge.
pub(crate) struct SeatHeld {
    runtime: Arc<Runtime>,
    g: String,
    seq: u64,
    publication: String,
    ch: String,
}

impl SeatHeld {
    /// The publication the seat is in.
    pub(crate) fn publication(&self) -> &str {
        &self.publication
    }

    /// The channel it is in.
    pub(crate) fn channel(&self) -> &str {
        &self.ch
    }
}

impl Drop for SeatHeld {
    fn drop(&mut self) {
        self.runtime.unseat(&self.g, self.seq);
    }
}

/// A guest connection: its name in voice and where it came from.
pub(crate) struct Guest<'a> {
    pub name: &'a str,
    pub addr: Option<IpAddr>,
}

/// The guest id of a guest connection's voice name.
fn guest_id(name: &str) -> Option<&str> {
    let g = name.strip_prefix(crate::ws::GUEST_PREFIX)?;
    (g.len() == 16
        && g.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .then_some(g)
}

#[derive(Deserialize)]
pub(crate) struct Moderated {
    g: String,
    #[serde(default)]
    out: Option<i64>,
    #[serde(default)]
    muted: Option<i64>,
}

impl Runtime {
    fn seats(&self) -> MutexGuard<'_, Seats> {
        match self.voice.lock() {
            Ok(seats) => seats,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Seats `guest` in channel `ch` of the room `seat` lets it into, once the bridge agrees,
    /// or says why not. A seat of the same guest is given up first.
    pub(crate) async fn seat_guest(
        self: &Arc<Self>,
        state: &AppState,
        seat: RoomSeat<'_>,
        guest: Guest<'_>,
        ch: &str,
    ) -> Result<SeatHeld, String> {
        let room = seat.room();
        let g = guest_id(guest.name).ok_or(GUESTS_NO_VOICE)?;
        if ch.is_empty() || ch.len() > ID_MAX {
            return Err(GUESTS_NO_VOICE.into());
        }
        let now = state.clock.unix();
        let (seq, hushed) = {
            let mut seats = self.seats();
            seats.prune(now);
            let key = guest.addr.map(|a| (room.publication().to_string(), a));
            if let Some(until) = key.as_ref().and_then(|k| seats.blocks.get(k)) {
                let left = until * 1000 - state.clock.unix_ms();
                return Err(crate::hub::voice_blocked_text(left));
            }
            seats.seq += 1;
            let seq = seats.seq;
            let hushed = seats.hushed(room.publication(), guest.addr, now);
            let old = seats.by_g.insert(
                g.to_string(),
                Seated {
                    seq,
                    name: guest.name.to_string(),
                    publication: room.publication().to_string(),
                    room: room.room().to_string(),
                    ch: ch.to_string(),
                    addr: guest.addr,
                },
            );
            if let Some(old) = old {
                self.say_any(json!({"op": "vleave", "room": old.room, "g": g}));
            }
            (seq, hushed)
        };
        let held = SeatHeld {
            runtime: Arc::clone(self),
            g: g.to_string(),
            seq,
            publication: room.publication().to_string(),
            ch: ch.to_string(),
        };
        let question = Question::Voice { ch, g, hushed };
        match self.ask(room.room(), question).await {
            Ok(_) => Ok(held),
            Err(Unanswered::Down) => Err(DOWN.into()),
            Err(Unanswered::Nothing) => Err(GUESTS_NO_VOICE.into()),
        }
    }

    /// Gives up the seat `seq` of guest `g`, and tells the bridge.
    fn unseat(&self, g: &str, seq: u64) {
        let gone = {
            let mut seats = self.seats();
            match seats.by_g.get(g).is_some_and(|s| s.seq == seq) {
                true => seats.by_g.remove(g),
                false => None,
            }
        };
        if let Some(seat) = gone {
            self.say_any(json!({"op": "vleave", "room": seat.room, "g": g}));
        }
    }

    /// Guest `g`'s negotiation step for `to`: another guest in its channel gets it from here,
    /// a member through the bridge. False without the seat.
    pub(crate) fn guest_signal(
        &self,
        state: &AppState,
        held: &SeatHeld,
        to: &str,
        payload: Value,
    ) -> bool {
        let size = serde_json::to_string(&payload).map_or(usize::MAX, |p| p.len());
        if size > SIGNAL_MAX || to.is_empty() || to.len() > ID_MAX {
            return false;
        }
        let seats = self.seats();
        let Some(me) = seats.by_g.get(&held.g).filter(|s| s.seq == held.seq) else {
            return false;
        };
        if let Some(other) = guest_id(to).and_then(|g| seats.by_g.get(g)) {
            if other.room == me.room && other.ch == me.ch {
                state.hub.broadcast(WsEvent::RoomRtc {
                    to: other.name.clone(),
                    from: me.name.clone(),
                    publication: other.publication.clone(),
                    channel: other.ch.clone(),
                    payload,
                });
            }
            return true;
        }
        self.say_any(
            json!({"op": "vrtc", "room": me.room, "g": held.g, "to": to, "payload": payload}),
        )
    }

    /// A participant's negotiation step for guest `g`, from the bridge.
    pub(super) fn voice_rtc(
        &self,
        state: &AppState,
        room: &str,
        g: &str,
        from: &str,
        payload: Value,
    ) {
        let size = serde_json::to_string(&payload).map_or(usize::MAX, |p| p.len());
        if size > SIGNAL_MAX || from.is_empty() || from.len() > ID_MAX {
            return;
        }
        let seats = self.seats();
        if let Some(seat) = seats.by_g.get(g).filter(|s| s.room == room) {
            state.hub.broadcast(WsEvent::RoomRtc {
                to: seat.name.clone(),
                from: from.to_string(),
                publication: seat.publication.clone(),
                channel: seat.ch.clone(),
                payload,
            });
        }
    }

    /// Who the bridge says is in a channel with guests; each guest there is told.
    pub(super) fn voice_state(
        &self,
        state: &AppState,
        room: &str,
        ch: &str,
        users: Vec<RoomVoiceUser>,
    ) {
        let users: Vec<RoomVoiceUser> = users
            .into_iter()
            .filter(|u| !u.id.is_empty() && u.id.len() <= ID_MAX)
            .take(ROOM_VOICE_MAX)
            .map(|u| RoomVoiceUser {
                name: clip(u.name, NAME_MAX),
                ..u
            })
            .collect();
        let now = state.clock.unix();
        let mut seats = self.seats();
        seats
            .rosters
            .insert((room.to_string(), ch.to_string()), users);
        let events: Vec<WsEvent> = seats
            .by_g
            .iter()
            .filter(|(_, s)| s.room == room && s.ch == ch)
            .map(|(_, s)| seats.event(s, now, None))
            .collect();
        let live: std::collections::HashSet<(String, String)> = seats
            .by_g
            .values()
            .map(|s| (s.room.clone(), s.ch.clone()))
            .collect();
        seats.rosters.retain(|key, _| live.contains(key));
        drop(seats);
        for ev in events {
            state.hub.broadcast(ev);
        }
    }

    /// The bridge ended guest `g`'s seat.
    pub(super) fn voice_out(&self, state: &AppState, room: &str, g: &str) {
        let ended = {
            let mut seats = self.seats();
            match seats.by_g.get(g).is_some_and(|s| s.room == room) {
                true => seats
                    .by_g
                    .remove(g)
                    .map(|s| seats.event(&s, state.clock.unix(), Some(GUESTS_NO_VOICE))),
                false => None,
            }
        };
        if let Some(ev) = ended {
            state.hub.broadcast(ev);
        }
    }

    /// The guests of `room` its moderators keep out of voice or muted there: a seated one kept
    /// out leaves, and its address stays out until then; a seated one muted has its address
    /// muted until then. Mutes that ended are lifted.
    pub(super) async fn voiced(&self, state: &AppState, room: &str, guests: Vec<Moderated>) {
        let Some(publication) = super::publication_of(&state.db, room).await else {
            return;
        };
        let now = state.clock.unix();
        let guests: Vec<Moderated> = guests.into_iter().take(MODERATED_MAX).collect();
        let mut out = Vec::new();
        let mut told = Vec::new();
        {
            let mut seats = self.seats();
            seats.prune(now);
            let muted: HashMap<&str, i64> = guests
                .iter()
                .filter_map(|m| m.muted.filter(|u| *u > now).map(|u| (m.g.as_str(), u)))
                .collect();
            let before: Vec<(String, IpAddr)> = seats.hushes.keys().cloned().collect();
            seats
                .hushes
                .retain(|(p, _), (_, g)| p != &publication || muted.contains_key(g.as_str()));
            for Moderated {
                g,
                out: gone,
                muted,
            } in &guests
            {
                let Some(seat) = seats.by_g.get(g).filter(|s| s.room == room) else {
                    continue;
                };
                let addr = seat.addr;
                if let Some(until) = gone.filter(|u| *u > now) {
                    if let Some(a) = addr {
                        seats.blocks.insert((publication.clone(), a), until);
                    }
                    if let Some(s) = seats.by_g.remove(g) {
                        out.push(seats.event(&s, now, Some(crate::ws::REMOVED_BY_STAFF)));
                        let others: Vec<String> = seats
                            .by_g
                            .iter()
                            .filter(|(_, o)| {
                                o.publication == publication && o.addr.is_some() && o.addr == addr
                            })
                            .map(|(other, _)| other.clone())
                            .collect();
                        for other in others {
                            if let Some(o) = seats.by_g.remove(&other) {
                                out.push(seats.event(&o, now, Some(crate::ws::REMOVED_BY_STAFF)));
                                self.say_any(json!({"op": "vleave", "room": o.room, "g": other}));
                            }
                        }
                    }
                    continue;
                }
                if let (Some(until), Some(a)) = (muted.filter(|u| *u > now), addr) {
                    seats
                        .hushes
                        .insert((publication.clone(), a), (until, g.clone()));
                }
            }
            let after: Vec<(String, IpAddr)> = seats.hushes.keys().cloned().collect();
            for (g, seat) in &seats.by_g {
                let Some(a) = seat.addr else { continue };
                if seat.publication != publication {
                    continue;
                }
                let key = (publication.clone(), a);
                let was = before.contains(&key);
                let is = after.contains(&key);
                if was != is {
                    told.push(seats.event(seat, now, None));
                    self.say_any(json!({"op": "vhush", "room": seat.room, "g": g, "on": is}));
                }
            }
        }
        for ev in out.into_iter().chain(told) {
            state.hub.broadcast(ev);
        }
    }

    /// Every seat ends: the bridge went away.
    pub(super) fn voice_down(&self, state: &AppState) {
        let now = state.clock.unix();
        let events: Vec<WsEvent> = {
            let mut seats = self.seats();
            let all: Vec<(String, Seated)> = seats.by_g.drain().collect();
            seats.rosters.clear();
            all.iter()
                .map(|(_, s)| seats.event(s, now, Some(VOICE_ENDED)))
                .collect()
        };
        for ev in events {
            state.hub.broadcast(ev);
        }
    }

    /// Guests seated now, for tests.
    #[cfg(test)]
    pub(crate) fn seated(&self) -> usize {
        self.seats().by_g.len()
    }
}

/// What a guest is told when its seat ends or is refused.
pub(crate) fn ended(name: &str, publication: &str, channel: &str, why: String) -> WsEvent {
    WsEvent::RoomVoice {
        to: name.to_string(),
        publication: publication.to_string(),
        channel: channel.to_string(),
        users: crate::bounded::Bounded::cut(Vec::new()),
        hushed: false,
        ended: Some(why),
    }
}
