use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};

use rchat_place::presence::{Showing, shown};
use serde::{Deserialize, Serialize};

use super::link::SignalKey;
use super::{
    DEAD_AFTER_MS, GAPS_KEPT, PRESENCE_GRACE_MS, PRESENCE_SERVERS_MAX, SHOW_BURST, SHOW_EVERY_MS,
    owner,
};

use crate::ws::{CallKind, CallPeer, CallPhase, CallRelays, SeatAudio, VoiceStageState, WsEvent};
use rchat_wire::VoiceStageAction;

mod controls;
pub use controls::RoomControl;
mod stage;

const STAGE_SPEAKERS_MAX: usize = 25;

fn link<K: Ord, V: Ord>(map: &mut BTreeMap<K, BTreeSet<V>>, key: K, val: V) {
    map.entry(key).or_default().insert(val);
}

fn unlink<K, V, Q, R>(map: &mut BTreeMap<K, BTreeSet<V>>, key: &Q, val: &R)
where
    K: Ord + Borrow<Q>,
    V: Ord + Borrow<R>,
    Q: Ord + ?Sized,
    R: Ord + ?Sized,
{
    if let Some(set) = map.get_mut(key) {
        set.remove(val);
        if set.is_empty() {
            map.remove(key);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Room {
    pub(super) server: String,
    pub(super) users: Vec<(String, u64)>,
    lone_since: i64,
    // What the people in the room said about their own mic, sound, camera and screen share; only
    // those not at the default are kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) audio: BTreeMap<String, Audio>,
    /// Hosted stage state. The field is optional on old replicated snapshots, so an upgrade keeps
    /// every existing room as an open room with no stage participants.
    #[serde(default)]
    pub(super) stage: StageState,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct StageState {
    #[serde(default)]
    pub(super) event_id: Option<i64>,
    #[serde(default = "stage_open")]
    pub(super) mode: String,
    #[serde(default)]
    pub(super) live: bool,
    #[serde(default)]
    pub(super) topic: Option<String>,
    #[serde(default)]
    pub(super) speakers: BTreeSet<String>,
    #[serde(default)]
    pub(super) hands: BTreeMap<String, i64>,
    #[serde(default)]
    pub(super) muted: BTreeSet<String>,
    // Signed row id: positive for a mute and negative for its removal.
    // A delayed expiry must never clear a newer mute.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    room_mutes: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    invites: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    silent_since: Option<i64>,
    #[serde(default)]
    pub(super) spotlight: Vec<String>,
}

fn stage_open() -> String {
    "open".into()
}

impl Default for StageState {
    fn default() -> Self {
        Self {
            event_id: None,
            mode: stage_open(),
            live: false,
            topic: None,
            speakers: BTreeSet::new(),
            hands: BTreeMap::new(),
            muted: BTreeSet::new(),
            room_mutes: BTreeMap::new(),
            invites: BTreeMap::new(),
            silent_since: None,
            spotlight: Vec::new(),
        }
    }
}

impl StageState {
    fn wire(&self) -> VoiceStageState {
        VoiceStageState {
            event_id: self.event_id,
            mode: self.mode.clone(),
            live: self.live,
            topic: self.topic.clone(),
            speakers: self.speakers.iter().cloned().collect(),
            hands: self.queue(),
            muted: self
                .muted
                .iter()
                .chain(
                    self.room_mutes
                        .iter()
                        .filter(|(_, version)| **version > 0)
                        .map(|(user, _)| user),
                )
                .cloned()
                .collect(),
            spotlight: self.spotlight.clone(),
        }
    }
}

/// What someone in a voice room says about themselves: their mic is off, they hear nobody,
/// their camera is on, or they share their screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audio {
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub deafened: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub camera: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub screen: bool,
}

impl Audio {
    /// A seat that shows nothing: only its mic and sound.
    pub fn sound(muted: bool, deafened: bool) -> Audio {
        Audio {
            muted,
            deafened,
            camera: false,
            screen: false,
        }
    }

    fn is_default(&self) -> bool {
        *self == Audio::default()
    }
}

impl Room {
    fn touch(&mut self, t: i64) {
        if self.users.len() == 1 {
            self.lone_since = t;
        }
    }

    // Keeps what `user` says about their audio here: true when it changed.
    fn set_audio(&mut self, user: &str, audio: Audio) -> bool {
        match audio.is_default() {
            true => self.audio.remove(user).is_some(),
            false => self.audio.insert(user.to_string(), audio) != Some(audio),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Call {
    pub(super) dm_users: Vec<String>,
    from: String,
    pub(super) occupants: Vec<(String, u64)>,
    active: bool,
    pub(super) kind: CallKind,
    #[serde(default)]
    video: bool,
    log_id: i64,
    lone_since: i64,
    // A P2P call is bound to this id and to the peer ids of the caller's tab and of the tab
    // that accepted. Only the two sides of the call learn them.
    #[serde(default)]
    call_id: String,
    #[serde(default)]
    answered_at: i64,
    #[serde(default)]
    peers: Vec<(String, String)>,
    // The relay hosts each side of a P2P call declared; see `p2p::relay_hosts`.
    #[serde(default)]
    pub(super) relays: Vec<(String, Vec<String>)>,
    // The end-to-end encrypted call frames a joiner gets; see `e2ee::calls::keep`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) kept: Vec<crate::e2ee::calls::Kept>,
}

impl Call {
    pub(super) fn people(&self) -> BTreeSet<String> {
        self.dm_users
            .iter()
            .chain(self.occupants.iter().map(|(u, _)| u))
            .cloned()
            .collect()
    }
}

pub struct CallEnd {
    pub(crate) log_id: i64,
    pub(crate) answered: bool,
    pub(crate) dm_users: Vec<String>,
}

impl CallEnd {
    fn of(call: &Call) -> CallEnd {
        CallEnd {
            log_id: call.log_id,
            answered: call.active,
            dm_users: call.dm_users.clone(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct P2pHost {
    pub(super) peer_id: String,
    pub(super) ids: Vec<String>,
    // Relay hosts declared per file id; only the downloader of that file learns them.
    #[serde(default)]
    pub(super) relays: BTreeMap<String, Vec<String>>,
}

pub enum P2pDrop {
    Kept,
    Offline,
    Remaining(String, Vec<String>),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Peer {
    seen: i64,
    pub(super) seq: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) gaps: Vec<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy: Option<CopyNote>,
}

/// What a copy of the instance last announced about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyNote {
    pub build: String,
    /// Whether it reads and writes sealed records.
    pub seal: bool,
    /// Whether it opens sealed bus frames.
    #[serde(default)]
    pub bus: bool,
    /// Whether it reads Protobuf documents on the Redis bus.
    #[serde(default)]
    pub protobuf: bool,
    /// The ids of the root keys it holds.
    pub keks: Vec<String>,
    /// The identity feature level it enforces (`IDENTITY_LEVEL`); 0 for a build before it.
    #[serde(default)]
    pub identity: i64,
    /// Whether the reader understands separate placement streams.
    #[serde(default)]
    pub placement: u8,
    #[serde(default)]
    at: i64,
}

/// A copy whose announcement is older than this counts as having made none.
pub const COPY_STALE_MS: i64 = 90_000;

#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Index {
    pub(super) presence: BTreeMap<String, BTreeSet<String>>,
    pub(super) scoped: BTreeMap<String, BTreeSet<String>>,
    // Who is online to the site, outside any server.
    pub(super) shown: BTreeSet<String>,
    pub(super) lingering: BTreeSet<(i64, String)>,
    pub(super) waking: BTreeSet<(i64, String)>,
    user_rooms: BTreeMap<String, BTreeSet<i64>>,
    pub(super) server_rooms: BTreeMap<String, BTreeSet<i64>>,
    user_calls: BTreeMap<String, BTreeSet<i64>>,
    voice: BTreeMap<String, ServerVoice>,
}

// One server's staff mutes and blocks, with the muted names and addresses counted for lookup.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct ServerVoice {
    mutes: BTreeSet<VoiceMute>,
    guests: BTreeMap<String, usize>,
    addrs: BTreeMap<String, usize>,
    blocks: BTreeSet<VoiceBlock>,
}

impl ServerVoice {
    fn mute(&mut self, mute: &VoiceMute) {
        if self.mutes.insert(mute.clone()) {
            *self.guests.entry(mute.guest.clone()).or_default() += 1;
            if let Some(addr) = &mute.addr {
                *self.addrs.entry(addr.clone()).or_default() += 1;
            }
        }
    }

    fn unmute(&mut self, mute: &VoiceMute) {
        if self.mutes.remove(mute) {
            uncount(&mut self.guests, &mute.guest);
            if let Some(addr) = &mute.addr {
                uncount(&mut self.addrs, addr);
            }
        }
    }

    fn covers(&self, user: &str, addr: Option<&str>) -> bool {
        self.guests.contains_key(user) || addr.is_some_and(|a| self.addrs.contains_key(a))
    }

    fn is_empty(&self) -> bool {
        self.mutes.is_empty() && self.blocks.is_empty()
    }
}

fn voice_index(
    mutes: &BTreeSet<VoiceMute>,
    blocks: &BTreeSet<VoiceBlock>,
) -> BTreeMap<String, ServerVoice> {
    let mut voice: BTreeMap<String, ServerVoice> = BTreeMap::new();
    for mute in mutes {
        voice.entry(mute.server.clone()).or_default().mute(mute);
    }
    for block in blocks {
        voice
            .entry(block.server.clone())
            .or_default()
            .blocks
            .insert(block.clone());
    }
    voice
}

fn uncount(map: &mut BTreeMap<String, usize>, key: &str) {
    if let Some(n) = map.get_mut(key) {
        *n -= 1;
        if *n == 0 {
            map.remove(key);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Tab {
    lit: bool,
    at: i64,
}

// What a signed-in user shows: their member servers and appear-offline flag once, shared by
// all their open connections. `always` and `never` are the member servers that show them
// whenever they are connected or never, whatever the flag says. `up` while they are in the
// presence of the servers that show them; `gone` is when they stopped being visible, kept online
// until the grace ends.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Seen {
    pub(super) servers: BTreeSet<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) hidden: bool,
    // The version (`users.presence_seq`) of `hidden`; an older value never replaces it.
    #[serde(skip_serializing_if = "is_zero_ms")]
    pub(super) mode: i64,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) always: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) never: BTreeSet<String>,
    pub(super) conns: BTreeMap<u64, Tab>,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) up: bool,
    #[serde(skip_serializing_if = "is_zero_ms")]
    pub(super) gone: i64,
    // Rate state (GCRA theoretical arrival times, ms): of coming online, and of new
    // connections across the cluster. `wake` is when a show held back by the rate is due.
    #[serde(skip_serializing_if = "is_zero_ms")]
    shows: i64,
    #[serde(skip_serializing_if = "is_zero_ms")]
    pub(super) wake: i64,
    #[serde(skip_serializing_if = "is_zero_ms")]
    pub(super) opened: i64,
}

impl Seen {
    fn visible(&self) -> bool {
        (!self.hidden || !self.always.is_empty()) && self.conns.values().any(|tab| tab.lit)
    }

    fn showing(&self, server: &str) -> Showing {
        match (self.always.contains(server), self.never.contains(server)) {
            (true, _) => Showing::Always,
            (false, true) => Showing::Never,
            (false, false) => Showing::Account,
        }
    }

    // Whether the server's presence has them now.
    fn shows_in(&self, server: &str) -> bool {
        self.up && self.servers.contains(server) && shown(self.showing(server), self.hidden)
    }

    // Whether they are online to the site, outside any server.
    pub(super) fn shows(&self) -> bool {
        self.up && !self.hidden
    }

    // Last writer wins by version: a connection that read the setting before a change can not
    // undo it.
    fn take_mode(&mut self, hidden: bool, seq: i64) {
        if seq >= self.mode {
            self.mode = seq;
            self.hidden = hidden;
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_ms(t: &i64) -> bool {
    *t == 0
}

/// What a connection announces for its user: their member servers (the first
/// `PRESENCE_SERVERS_MAX` by name are kept) and whether they appear offline, with the version
/// of that setting (`users.presence_seq`) it read. `always` and `never` name the member servers
/// that show them whenever they are connected or never, whatever that setting says.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    pub servers: Vec<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
}

// Older nodes wrote no `seen` map, only `presence` with the connections viewing each server.
// Those are taken as open, and the restoring node asks every node to announce again.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Wire {
    presence: BTreeMap<String, BTreeMap<String, BTreeSet<u64>>>,
    seen: Option<BTreeMap<String, Seen>>,
    rooms: BTreeMap<i64, Room>,
    calls: BTreeMap<i64, Call>,
    p2p: BTreeMap<String, BTreeMap<u64, P2pHost>>,
    peers: BTreeMap<u32, Peer>,
    clock: i64,
    voice_mutes: BTreeSet<VoiceMute>,
    voice_addrs: BTreeMap<String, String>,
    voice_blocks: BTreeSet<VoiceBlock>,
}

/// Who staff took out of a server's voice, until when (ms). Ordered by when it ends.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct VoiceBlock {
    until: i64,
    server: String,
    who: Blocked,
}

/// A guest's voice name, or the address (`budget::group`) a guest connection came from.
/// Accounts are never blocked.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Blocked {
    Guest(String),
    Addr(String),
}

/// Most blocks one server holds; past it, that server's block that ends first ends.
pub(super) const VOICE_BLOCKS_PER_SERVER: usize = 2_500;
/// Most blocks the instance holds; past it, the block that ends first in the server holding
/// the most ends, so one server's staff never end another's.
pub(super) const VOICE_BLOCKS_MAX: usize = 10_000;

/// A guest connection staff muted for everyone in a server's voice, with the address
/// (`budget::group`) it came from, until when (ms). Ordered by when it ends.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct VoiceMute {
    until: i64,
    server: String,
    guest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    addr: Option<String>,
}

impl VoiceMute {
    // Whether it mutes `user`, in voice of `server` from `addr` (`None` for accounts).
    fn covers(&self, server: &str, user: &str, addr: Option<&str>) -> bool {
        self.server == server
            && (self.guest == user || addr.is_some_and(|a| self.addr.as_deref() == Some(a)))
    }
}

/// Most mutes one server holds; past it, that server's mute that ends first ends.
pub(super) const VOICE_MUTES_PER_SERVER: usize = 2_500;
/// Most mutes the instance holds; past it, the mute that ends first in the server holding the
/// most ends.
pub(super) const VOICE_MUTES_MAX: usize = 10_000;

/// How long a staff mute lasts unless staff end it.
pub(super) const STAFF_MUTE_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Default, Serialize, Deserialize)]
#[serde(from = "Wire")]
pub struct Replica {
    pub(super) seen: BTreeMap<String, Seen>,
    pub(super) rooms: BTreeMap<i64, Room>,
    pub(super) calls: BTreeMap<i64, Call>,
    pub(super) p2p: BTreeMap<String, BTreeMap<u64, P2pHost>>,
    pub(super) peers: BTreeMap<u32, Peer>,
    pub(super) clock: i64,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) voice_mutes: BTreeSet<VoiceMute>,
    // The address each guest in voice came from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) voice_addrs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) voice_blocks: BTreeSet<VoiceBlock>,
    #[serde(skip)]
    pub(super) legacy: bool,
    #[serde(skip)]
    pub(super) index: Index,
}

impl From<Wire> for Replica {
    fn from(wire: Wire) -> Replica {
        let Wire {
            presence,
            seen,
            rooms,
            calls,
            p2p,
            peers,
            clock,
            voice_mutes,
            voice_addrs,
            voice_blocks,
        } = wire;
        let legacy = seen.is_none();
        let seen = seen.unwrap_or_else(|| {
            let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
            for (server, users) in presence {
                for (user, conns) in users {
                    let entry = seen.entry(user).or_default();
                    entry.servers.insert(server.clone());
                    entry.up = true;
                    for conn in conns {
                        entry.conns.insert(conn, Tab { lit: true, at: 0 });
                    }
                }
            }
            seen
        });
        let mut replica = Replica {
            seen,
            rooms,
            calls,
            p2p,
            peers,
            clock,
            voice_mutes,
            voice_addrs,
            voice_blocks,
            legacy,
            index: Index::default(),
        };
        replica.reindex();
        replica
    }
}

impl Clone for Replica {
    fn clone(&self) -> Replica {
        let mut copy = self.detached();
        copy.index = self.index.clone();
        copy
    }
}

/// Durable placement version and the positions read before its commit.
/// Neither this record nor the private routing tags are a client event.
#[derive(Clone, Serialize, Deserialize)]
pub struct PlacementChange {
    pub(crate) revision: i64,
    pub(crate) at: i64,
    pub(crate) server: Option<String>,
    pub(crate) group: Option<String>,
    pub(crate) realtime: Option<String>,
    pub(crate) pos: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Broadcast {
        event: WsEvent,
    },
    /// Internal publisher routing. Only the separate group envelope is put on Redis.
    #[serde(skip)]
    GroupBroadcast {
        group: String,
        maxlen: u64,
        event: WsEvent,
    },
    Placement {
        #[serde(flatten)]
        change: PlacementChange,
    },
    Viewing {
        user: String,
        conn: u64,
        old: Option<String>,
        new: Option<String>,
    },
    Present {
        user: String,
        conn: u64,
        server: Option<String>,
    },
    Online {
        user: String,
        conn: u64,
        #[serde(default = "yes")]
        lit: bool,
        #[serde(default, skip_serializing_if = "is_zero")]
        cap: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<Scope>,
        // The poster's per-user connect interval (ms), counted across the cluster.
        #[serde(default, skip_serializing_if = "is_zero")]
        every: usize,
    },
    Rescope {
        user: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        always: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        never: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden: Option<bool>,
        #[serde(default, skip_serializing_if = "is_zero_ms")]
        seq: i64,
    },
    Reannounce,
    ForceOffline {
        server: String,
        user: String,
    },
    VoiceJoin {
        user: String,
        conn: u64,
        server: String,
        channel_id: i64,
        #[serde(default, skip_serializing_if = "is_zero")]
        cap: usize,
        /// The address a guest joins from (`budget::group`); `None` for accounts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        addr: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        muted: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        deafened: bool,
    },
    VoiceLeave {
        user: String,
    },
    /// What `user` says about their own mic, sound, camera and screen share, for the seat its
    /// connection `conn` holds.
    VoiceAudio {
        user: String,
        conn: u64,
        muted: bool,
        deafened: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        camera: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        screen: bool,
    },
    /// A hosted room's stage command. Access and moderator checks happen in the websocket layer,
    /// then the state change is replicated with the room operation.
    VoiceStage {
        user: String,
        channel_id: i64,
        action: VoiceStageAction,
    },
    RoomControl {
        channel_id: i64,
        control: RoomControl,
    },
    CallStart {
        user: String,
        conn: u64,
        dm_id: i64,
        dm_users: Vec<String>,
        kind: CallKind,
        #[serde(default)]
        video: bool,
        log_id: i64,
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    CallAccept {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<CallKind>,
        user: String,
        conn: u64,
        dm_id: i64,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    CallEnd {
        user: String,
        dm_id: i64,
    },
    DropConn {
        user: String,
        conn: u64,
    },
    SweepVoice {
        idle: i64,
    },
    SetP2p {
        user: String,
        conn: u64,
        peer_id: String,
        ids: Vec<String>,
        #[serde(default)]
        relays: BTreeMap<String, Vec<String>>,
    },
    EvictVoice {
        user: String,
        channel_id: i64,
        /// What the evicted user is told; `None` says they lost access to the channel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Takes `user` out of the voice of `server`, telling them `reason`. With `block_ms`, every
    /// other guest in that server's voice from the address `user` came from (`addr`, read while
    /// it was in voice, or the one it is in voice from) goes too, and for `block_ms` after this
    /// op those names and that address stay out of that server's voice.
    VoiceKick {
        user: String,
        server: String,
        reason: String,
        #[serde(default, skip_serializing_if = "is_zero_ms")]
        block_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        addr: Option<String>,
    },
    /// Mutes the guest `user` and every guest from the address it came from (`addr`, or the one
    /// it is in voice from) for everyone in the voice of `server`, for `STAFF_MUTE_MS`; or ends
    /// every such mute that covers it.
    VoiceHush {
        user: String,
        server: String,
        muted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        addr: Option<String>,
    },
    Heartbeat,
    OauthKeysChanged,
    /// What this copy runs and which root keys it holds, announced every `COPY_EVERY`.
    Copy {
        build: String,
        #[serde(default)]
        seal: bool,
        #[serde(default)]
        bus: bool,
        #[serde(default)]
        protobuf: bool,
        #[serde(default)]
        keks: Vec<String>,
        #[serde(default)]
        identity: i64,
        #[serde(default)]
        placement: u8,
    },
    Depart,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn yes() -> bool {
    true
}

impl Op {
    // The call or voice room of an RTC signal.
    pub(super) fn signal_key(&self) -> Option<SignalKey> {
        match self {
            Op::Broadcast {
                event:
                    WsEvent::RtcSignal {
                        to: _,
                        from: _,
                        channel_id,
                        dm_id,
                        payload: _,
                    },
            } => Some((*channel_id, *dm_id)),
            _ => None,
        }
    }

    pub(super) fn repostable(&self) -> bool {
        match self {
            Op::Broadcast { event: _ }
            | Op::ForceOffline { server: _, user: _ }
            | Op::EvictVoice {
                user: _,
                channel_id: _,
                reason: _,
            }
            | Op::VoiceKick {
                user: _,
                server: _,
                reason: _,
                block_ms: _,
                addr: _,
            }
            | Op::VoiceHush {
                user: _,
                server: _,
                muted: _,
                addr: _,
            } => true,
            Op::Viewing {
                user: _,
                conn: _,
                old: _,
                new: _,
            }
            | Op::Present {
                user: _,
                conn: _,
                server: _,
            }
            | Op::Online {
                user: _,
                conn: _,
                lit: _,
                cap: _,
                scope: _,
                every: _,
            }
            | Op::Rescope {
                user: _,
                add: _,
                remove: _,
                always: _,
                never: _,
                hidden: _,
                seq: _,
            }
            | Op::Reannounce
            | Op::SetP2p {
                user: _,
                conn: _,
                peer_id: _,
                ids: _,
                relays: _,
            }
            | Op::Heartbeat
            | Op::OauthKeysChanged
            | Op::Placement { .. }
            | Op::GroupBroadcast { .. }
            | Op::VoiceJoin {
                user: _,
                conn: _,
                server: _,
                channel_id: _,
                cap: _,
                addr: _,
                muted: _,
                deafened: _,
            }
            | Op::VoiceLeave { user: _ }
            | Op::VoiceAudio {
                user: _,
                conn: _,
                muted: _,
                deafened: _,
                camera: _,
                screen: _,
            }
            | Op::VoiceStage {
                user: _,
                channel_id: _,
                action: _,
            }
            | Op::RoomControl { .. }
            | Op::CallStart {
                user: _,
                conn: _,
                dm_id: _,
                dm_users: _,
                kind: _,
                video: _,
                log_id: _,
                call_id: _,
                peer_id: _,
                relays: _,
            }
            | Op::CallAccept {
                kind: _,
                user: _,
                conn: _,
                dm_id: _,
                peer_id: _,
                relays: _,
            }
            | Op::CallEnd { user: _, dm_id: _ }
            | Op::DropConn { user: _, conn: _ }
            | Op::SweepVoice { idle: _ }
            | Op::Copy {
                build: _,
                seal: _,
                bus: _,
                protobuf: _,
                keks: _,
                identity: _,
                placement: _,
            }
            | Op::Depart => false,
        }
    }

    pub(super) fn must_apply(&self) -> bool {
        matches!(
            self,
            Op::DropConn { user: _, conn: _ } | Op::VoiceLeave { user: _ } | Op::Depart
        )
    }

    pub(super) fn hoster(&self) -> Option<&str> {
        match self {
            Op::Broadcast {
                event:
                    WsEvent::P2pAvailability {
                        hoster,
                        peer_id: _,
                        ids: _,
                        online: _,
                        scope_servers: _,
                        scope_users: _,
                    },
            } => Some(hoster),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub origin: u32,
    pub seq: u64,
    pub op: Op,
}

#[derive(Default)]
pub struct Purge {
    pub(crate) ends: Vec<CallEnd>,
    pub(crate) p2p: Vec<(String, P2pDrop)>,
}

impl Purge {
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty() && self.p2p.is_empty()
    }
}

pub enum Aftermath {
    Settle(Purge),
    Repost(Vec<Op>),
}

pub enum Outcome {
    Done,
    Lost,
    Full,
    /// A join refused while staff keep the user out: the ms left.
    Blocked(i64),
    Ends(Vec<CallEnd>),
    Started(Result<(), String>),
    Accepted(Result<(i64, Vec<String>), String>),
    Ended(Result<CallEnd, String>),
    Dropped(Vec<CallEnd>, P2pDrop),
    Departed(Purge),
}

pub struct Applied {
    pub events: Vec<WsEvent>,
    pub outcome: Outcome,
    pub purge: Purge,
    pub purged: Vec<u32>,
    pub evicted: Vec<u64>,
}

fn hush_ev(server: &str, channel_id: i64, user: &str, muted: bool) -> WsEvent {
    WsEvent::VoiceMuted {
        server: server.to_string(),
        channel_id,
        username: user.to_string(),
        muted,
        staff: true,
    }
}

fn audio_ev(server: &str, channel_id: i64, user: &str, audio: Audio) -> WsEvent {
    let Audio {
        muted,
        deafened,
        camera,
        screen,
    } = audio;
    WsEvent::VoiceAudio {
        server: server.to_string(),
        channel_id,
        username: user.to_string(),
        muted,
        deafened,
        camera,
        screen,
    }
}

fn room_state(channel_id: i64, room: &Room) -> WsEvent {
    WsEvent::VoiceState {
        server: room.server.clone(),
        channel_id,
        users: room.users.iter().map(|(u, _)| u.clone()).collect(),
        audio: None,
    }
}

fn stage_state(channel_id: i64, room: &Room) -> WsEvent {
    let mut stage = room.stage.wire();
    // Keep mutes across a reconnect without listing departed members.
    stage
        .muted
        .retain(|name| room.users.iter().any(|(u, _)| u == name));
    WsEvent::VoiceStage {
        server: room.server.clone(),
        channel_id,
        stage,
    }
}

fn push_live_stage_state(evs: &mut Vec<WsEvent>, channel_id: i64, room: &Room) {
    if (room.stage.live || !room.stage.room_mutes.is_empty()) && !room.users.is_empty() {
        evs.push(stage_state(channel_id, room));
    }
}

fn apply_stage_action(
    room: &mut Room,
    user: &str,
    action: VoiceStageAction,
    at: i64,
    evs: &mut Vec<WsEvent>,
    channel_id: i64,
) -> bool {
    let before = room.stage.wire();
    let mut cancelled_invite = false;
    match action {
        VoiceStageAction::RaiseHand => {
            if !room.stage.live
                || room.stage.speakers.contains(user)
                || room.stage.hands.len() >= 200
            {
                return false;
            }
            room.stage.hands.entry(user.to_string()).or_insert(at);
        }
        VoiceStageAction::LowerHand => {
            room.stage.hands.remove(user);
        }
        VoiceStageAction::Invite { username } | VoiceStageAction::MoveUp { username } => {
            if room.users.iter().any(|(u, _)| u == &username)
                && (room.stage.speakers.contains(&username)
                    || room.stage.speakers.len() < STAGE_SPEAKERS_MAX)
            {
                room.stage.speakers.insert(username.clone());
                room.stage.hands.remove(&username);
                room.stage.invites.remove(&username);
            }
        }
        VoiceStageAction::MoveDown { username } => {
            cancelled_invite = room.stage.invites.remove(&username).is_some();
            room.stage.speakers.remove(&username);
            room.stage.hands.remove(&username);
            room.stage
                .spotlight
                .retain(|key| key.split(':').next() != Some(username.as_str()));
        }
        VoiceStageAction::Mute { username, muted } => {
            if room.users.iter().any(|(u, _)| u == &username) {
                if muted {
                    room.stage.muted.insert(username.clone());
                } else {
                    room.stage.muted.remove(&username);
                }
            }
        }
        VoiceStageAction::Spotlight { users } => {
            room.stage.spotlight = users
                .into_iter()
                .filter(|key| {
                    let owner = key.split(':').next().unwrap_or_default();
                    room.stage.speakers.iter().any(|speaker| speaker == owner)
                })
                .take(4)
                .collect();
        }
        VoiceStageAction::Start { topic, event_id } => {
            if !room.users.iter().any(|(u, _)| u == user) {
                return false;
            }
            room.stage.mode = "stage".into();
            room.stage.event_id = event_id.or(room.stage.event_id);
            room.stage.live = true;
            room.stage.topic = Some(topic);
            if !before.live {
                room.stage.speakers.insert(user.to_string());
                room.stage.hands.remove(user);
            }
        }
        VoiceStageAction::End => {
            room.stage.event_id = None;
            room.stage.live = false;
            room.stage.topic = None;
            room.stage.speakers.clear();
            room.stage.hands.clear();
            room.stage.invites.clear();
            room.stage.muted.clear();
            room.stage.spotlight.clear();
        }
    }
    room.stage.note_silence(at.div_euclid(1000));
    let changed = cancelled_invite || room.stage.wire() != before;
    if changed {
        if room.stage.live
            && (!before.live
                || room.stage.speakers.len() != before.speakers.len()
                || room.stage.muted.len() != before.muted.len())
        {
            room.quiet_listeners(channel_id, evs);
        }
        evs.push(stage_state(channel_id, room));
        if before.live && !room.stage.live {
            evs.push(room_snapshot(channel_id, room));
        }
    }
    changed
}

// A room as a snapshot shows it: with what the people in it say about their own audio, in the
// same event, so a snapshot stays one event per room.
fn room_snapshot(channel_id: i64, room: &Room) -> WsEvent {
    let audio = room
        .audio
        .iter()
        .map(|(user, audio)| {
            let Audio {
                muted,
                deafened,
                camera,
                screen,
            } = *audio;
            SeatAudio {
                username: user.clone(),
                muted,
                deafened,
                camera,
                screen,
            }
        })
        .collect();
    WsEvent::VoiceState {
        server: room.server.clone(),
        channel_id,
        users: room.users.iter().map(|(u, _)| u.clone()).collect(),
        audio: Some(audio),
    }
}

// A relayed rtc signal is checked when sent. But the target can leave or switch rooms before the
// broadcast applies. So signals for a session the two users no longer share are dropped here, in
// log order with the joins and leaves.
fn stale_signal(replica: &Replica, ev: &WsEvent) -> bool {
    match ev {
        WsEvent::RtcSignal {
            to,
            from,
            channel_id,
            dm_id,
            payload: _,
        } => !replica.rtc_shared(from, to, *channel_id, *dm_id),
        WsEvent::E2eeCall {
            scope,
            from,
            device: _,
            payload: _,
            to: _,
        } => !crate::e2ee::calls::dm_of(scope)
            .and_then(|dm| replica.calls.get(&dm))
            .is_some_and(|call| call.occupants.iter().any(|(u, _)| u == from)),
        _ => false,
    }
}

// An active P2P call also names its id and the peer id of each side, so the caller dials the
// tab that accepted and that tab answers only the caller.
fn call_state(dm_id: i64, call: &Call, state: CallPhase) -> WsEvent {
    let bound =
        state == CallPhase::Active && call.kind == CallKind::P2p && !call.call_id.is_empty();
    WsEvent::CallState {
        dm_id,
        dm_users: call.dm_users.clone(),
        state,
        from: call.from.clone(),
        kind: call.kind,
        video: call.video,
        call_id: bound.then(|| call.call_id.clone()),
        answered_at: (state == CallPhase::Active && call.answered_at > 0)
            .then_some(call.answered_at),
        peers: match bound {
            true => call
                .peers
                .iter()
                .map(|(user, peer_id)| CallPeer {
                    user: user.clone(),
                    peer_id: peer_id.clone(),
                })
                .collect(),
            false => Vec::new(),
        },
        relays: match call.kind {
            CallKind::P2p => call
                .relays
                .iter()
                .filter(|(user, hosts)| !hosts.is_empty() && (call.active || *user == call.from))
                .map(|(user, hosts)| CallRelays {
                    user: user.clone(),
                    hosts: hosts.clone(),
                })
                .collect(),
            CallKind::Rtc => Vec::new(),
        },
    }
}

fn call_phase(call: &Call) -> CallPhase {
    match call.active {
        true => CallPhase::Active,
        false => CallPhase::Ringing,
    }
}

fn shown_ev(username: &str, online: bool) -> WsEvent {
    WsEvent::UserShown {
        username: username.to_string(),
        online,
    }
}

fn presence_ev(server: &str, username: &str, online: bool, online_count: usize) -> WsEvent {
    WsEvent::PresenceChanged {
        server: server.to_string(),
        username: username.to_string(),
        online,
        online_count: online_count as i64,
    }
}

impl Replica {
    pub(super) fn detached(&self) -> Replica {
        Replica {
            seen: self.seen.clone(),
            rooms: self.rooms.clone(),
            calls: self.calls.clone(),
            p2p: self.p2p.clone(),
            peers: self.peers.clone(),
            clock: self.clock,
            voice_mutes: self.voice_mutes.clone(),
            voice_addrs: self.voice_addrs.clone(),
            voice_blocks: self.voice_blocks.clone(),
            legacy: self.legacy,
            index: Index::default(),
        }
    }

    pub(super) fn reindex(&mut self) {
        let mut index = Index::default();
        for (user, seen) in &self.seen {
            for server in &seen.servers {
                link(&mut index.scoped, server.clone(), user.clone());
                if seen.shows_in(server) {
                    link(&mut index.presence, server.clone(), user.clone());
                }
            }
            if seen.shows() {
                index.shown.insert(user.clone());
            }
            if seen.gone > 0 {
                index.lingering.insert((seen.gone, user.clone()));
            }
            if seen.wake > 0 {
                index.waking.insert((seen.wake, user.clone()));
            }
        }
        for (cid, room) in &self.rooms {
            link(&mut index.server_rooms, room.server.clone(), *cid);
            for (user, _) in &room.users {
                link(&mut index.user_rooms, user.clone(), *cid);
            }
        }
        for (id, call) in &self.calls {
            for user in call.people() {
                link(&mut index.user_calls, user, *id);
            }
        }
        index.voice = voice_index(&self.voice_mutes, &self.voice_blocks);
        self.index = index;
    }

    fn reindex_voice(&mut self) {
        self.index.voice = voice_index(&self.voice_mutes, &self.voice_blocks);
    }

    fn add_mute(&mut self, mute: VoiceMute) {
        self.index
            .voice
            .entry(mute.server.clone())
            .or_default()
            .mute(&mute);
        self.voice_mutes.insert(mute);
    }

    fn drop_mute(&mut self, mute: &VoiceMute) {
        if self.voice_mutes.remove(mute)
            && let Some(voice) = self.index.voice.get_mut(&mute.server)
        {
            voice.unmute(mute);
            if voice.is_empty() {
                self.index.voice.remove(&mute.server);
            }
        }
    }

    fn add_block(&mut self, block: VoiceBlock) {
        self.index
            .voice
            .entry(block.server.clone())
            .or_default()
            .blocks
            .insert(block.clone());
        self.voice_blocks.insert(block);
    }

    fn drop_block(&mut self, block: &VoiceBlock) {
        if self.voice_blocks.remove(block)
            && let Some(voice) = self.index.voice.get_mut(&block.server)
        {
            voice.blocks.remove(block);
            if voice.is_empty() {
                self.index.voice.remove(&block.server);
            }
        }
    }

    // The entry to end before `server` adds one: its own that ends first when it is at its cap,
    // else at the instance's cap the one that ends first in the server holding the most.
    fn mute_to_end(&self, server: &str) -> Option<VoiceMute> {
        let own = self.index.voice.get(server);
        match own.map_or(0, |v| v.mutes.len()) >= VOICE_MUTES_PER_SERVER {
            true => own.and_then(|v| v.mutes.first().cloned()),
            false if self.voice_mutes.len() >= VOICE_MUTES_MAX => self
                .index
                .voice
                .values()
                .max_by_key(|v| v.mutes.len())
                .and_then(|v| v.mutes.first().cloned()),
            false => None,
        }
    }

    fn block_to_end(&self, server: &str) -> Option<VoiceBlock> {
        let own = self.index.voice.get(server);
        match own.map_or(0, |v| v.blocks.len()) >= VOICE_BLOCKS_PER_SERVER {
            true => own.and_then(|v| v.blocks.first().cloned()),
            false if self.voice_blocks.len() >= VOICE_BLOCKS_MAX => self
                .index
                .voice
                .values()
                .max_by_key(|v| v.blocks.len())
                .and_then(|v| v.blocks.first().cloned()),
            false => None,
        }
    }

    pub(super) fn rooms_of(&self, user: &str) -> Vec<i64> {
        self.index
            .user_rooms
            .get(user)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    // The voice room whose seat of `user` its connection `conn` holds.
    pub(super) fn seat_of(&self, user: &str, conn: u64) -> Option<i64> {
        self.rooms_of(user).into_iter().find(|cid| {
            self.rooms
                .get(cid)
                .is_some_and(|r| r.users.iter().any(|(u, c)| u == user && *c == conn))
        })
    }

    // The voice room `user` is in inside `server`.
    pub(super) fn room_in(&self, user: &str, server: &str) -> Option<i64> {
        self.rooms_of(user)
            .into_iter()
            .find(|cid| self.rooms.get(cid).is_some_and(|r| r.server == server))
    }

    /// When the block on `user`, or on the address it joins from, in the voice of `server` ends,
    /// while one runs at `t_ms`.
    fn blocked_until(
        &self,
        server: &str,
        user: &str,
        addr: Option<&str>,
        t_ms: i64,
    ) -> Option<i64> {
        self.index
            .voice
            .get(server)
            .into_iter()
            .flat_map(|v| &v.blocks)
            .filter(|b| {
                b.until > t_ms
                    && match &b.who {
                        Blocked::Guest(name) => name == user,
                        Blocked::Addr(from) => Some(from.as_str()) == addr,
                    }
            })
            .map(|b| b.until)
            .max()
    }

    fn block(&mut self, server: &str, who: Blocked, until: i64) {
        let same: Vec<VoiceBlock> = self
            .index
            .voice
            .get(server)
            .into_iter()
            .flat_map(|v| &v.blocks)
            .filter(|b| b.who == who)
            .cloned()
            .collect();
        for old in &same {
            self.drop_block(old);
        }
        if let Some(first) = self.block_to_end(server) {
            self.drop_block(&first);
        }
        self.add_block(VoiceBlock {
            until,
            server: server.to_string(),
            who,
        });
    }

    fn expire_blocks(&mut self, t_ms: i64) {
        while let Some(first) = self
            .voice_blocks
            .first()
            .filter(|b| b.until <= t_ms)
            .cloned()
        {
            self.drop_block(&first);
        }
    }

    // After `user` left a room: forgets the address it came from once it is out of voice.
    fn left_voice(&mut self, user: &str) {
        if !self.index.user_rooms.contains_key(user) {
            self.voice_addrs.remove(user);
        }
    }

    /// Whether a staff mute covers `user`, from `addr`, in the voice of `server`.
    fn hushed_at(&self, server: &str, user: &str, addr: Option<&str>) -> bool {
        self.index
            .voice
            .get(server)
            .is_some_and(|v| v.covers(user, addr))
    }

    /// Whether a staff mute covers `user` in the voice of `server`.
    pub(super) fn hushed(&self, user: &str, server: &str) -> bool {
        let addr = self.voice_addrs.get(user).map(String::as_str);
        self.hushed_at(server, user, addr)
    }

    // Everyone in the voice of `server`: room, name, and the address a guest came from.
    fn voice_in(&self, server: &str) -> Vec<(i64, &str, Option<&str>)> {
        let cids = self.index.server_rooms.get(server).into_iter().flatten();
        cids.filter_map(|cid| self.rooms.get(cid).map(|room| (*cid, room)))
            .flat_map(|(cid, room)| {
                room.users.iter().map(move |(user, _)| {
                    let addr = self.voice_addrs.get(user).map(String::as_str);
                    (cid, user.as_str(), addr)
                })
            })
            .collect()
    }

    fn hush(&mut self, mute: VoiceMute, evs: &mut Vec<WsEvent>) {
        if let Some(first) = self.mute_to_end(&mute.server) {
            self.drop_mute(&first);
            self.unhushed(&[first], evs);
        }
        let server = &mute.server;
        let fresh: Vec<(i64, String)> = self
            .voice_in(server)
            .into_iter()
            .filter(|(_, user, addr)| {
                mute.covers(server, user, *addr) && !self.hushed_at(server, user, *addr)
            })
            .map(|(cid, user, _)| (cid, user.to_string()))
            .collect();
        for (cid, user) in fresh {
            evs.push(hush_ev(server, cid, &user, true));
        }
        self.add_mute(mute);
    }

    // Tells the listeners of each guest in voice that `ended` muted and no other mute covers.
    fn unhushed(&self, ended: &[VoiceMute], evs: &mut Vec<WsEvent>) {
        let mut told = BTreeSet::new();
        let servers: BTreeSet<&str> = ended.iter().map(|m| m.server.as_str()).collect();
        for server in servers {
            for (cid, user, addr) in self.voice_in(server) {
                if ended.iter().any(|m| m.covers(server, user, addr))
                    && !self.hushed_at(server, user, addr)
                    && told.insert((cid, user))
                {
                    evs.push(hush_ev(server, cid, user, false));
                }
            }
        }
    }

    fn expire_mutes(&mut self, t_ms: i64, evs: &mut Vec<WsEvent>) {
        let mut ended = Vec::new();
        while let Some(first) = self
            .voice_mutes
            .first()
            .filter(|m| m.until <= t_ms)
            .cloned()
        {
            self.drop_mute(&first);
            ended.push(first);
        }
        if !ended.is_empty() {
            self.unhushed(&ended, evs);
        }
    }

    // A room as a new listener learns it: who is in it and what they say about their own audio,
    // and whom staff muted there.
    fn room_events(&self, cid: i64, room: &Room, evs: &mut Vec<WsEvent>) {
        evs.push(room_snapshot(cid, room));
        push_live_stage_state(evs, cid, room);
        if self.voice_mutes.is_empty() {
            return;
        }
        for (user, _) in &room.users {
            if self.hushed(user, &room.server) {
                evs.push(hush_ev(&room.server, cid, user, true));
            }
        }
    }

    fn calls_of(&self, user: &str) -> Vec<i64> {
        self.index
            .user_calls
            .get(user)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    fn take_room(&mut self, cid: i64) -> Option<Room> {
        let room = self.rooms.remove(&cid)?;
        unlink(&mut self.index.server_rooms, room.server.as_str(), &cid);
        for (user, _) in &room.users {
            unlink(&mut self.index.user_rooms, user.as_str(), &cid);
            self.left_voice(user);
        }
        Some(room)
    }

    fn add_call(&mut self, id: i64, call: Call) {
        self.take_call(id);
        for user in call.people() {
            link(&mut self.index.user_calls, user, id);
        }
        self.calls.insert(id, call);
    }

    fn take_call(&mut self, id: i64) -> Option<Call> {
        let call = self.calls.remove(&id)?;
        for user in call.people() {
            unlink(&mut self.index.user_calls, user.as_str(), &id);
        }
        Some(call)
    }

    fn leave_rooms<F: Fn(&str, &str, u64) -> bool>(
        &mut self,
        cids: Vec<i64>,
        gone: F,
        t: i64,
        evs: &mut Vec<WsEvent>,
    ) {
        for cid in cids {
            let Some(room) = self.rooms.get_mut(&cid) else {
                continue;
            };
            let Room {
                server,
                users,
                lone_since,
                audio,
                stage,
            } = room;
            let mut left = Vec::new();
            users.retain(|(u, c)| match gone(server, u, *c) {
                true => {
                    left.push(u.clone());
                    false
                }
                false => true,
            });
            if left.is_empty() {
                continue;
            }
            for user in &left {
                audio.remove(user);
                stage.speakers.remove(user);
                stage.hands.remove(user);
                stage
                    .invites
                    .retain(|target, by| target != user && by != user);
                if stage.room_mutes.get(user).is_some_and(|value| *value < 0) {
                    stage.room_mutes.remove(user);
                }
                stage
                    .spotlight
                    .retain(|key| key.split(':').next() != Some(user.as_str()));
                unlink(&mut self.index.user_rooms, user.as_str(), &cid);
            }
            stage.note_silence(t);
            if users.len() == 1 {
                *lone_since = t;
            }
            evs.push(room_state(cid, room));
            push_live_stage_state(evs, cid, room);
            if room.users.is_empty() {
                self.take_room(cid);
            }
            for user in &left {
                self.left_voice(user);
            }
        }
    }

    fn end_calls<F: Fn(&Call) -> bool>(
        &mut self,
        ids: Vec<i64>,
        pred: F,
        evs: &mut Vec<WsEvent>,
    ) -> Vec<CallEnd> {
        let ids: Vec<i64> = ids
            .into_iter()
            .filter(|id| self.calls.get(id).is_some_and(&pred))
            .collect();
        let mut ends = Vec::new();
        for id in ids {
            if let Some(call) = self.take_call(id) {
                evs.push(call_state(id, &call, CallPhase::Ended));
                ends.push(CallEnd::of(&call));
            }
        }
        ends
    }

    /// Whether `user` is in any DM call, ringing or answered, of any kind: a new call to or from
    /// them is busy.
    pub(super) fn in_call(&self, user: &str) -> bool {
        self.calls_of(user).iter().any(|id| {
            self.calls
                .get(id)
                .is_some_and(|c| c.dm_users.iter().any(|u| u == user))
        })
    }

    fn show_in(&mut self, server: &str, user: &str, evs: &mut Vec<WsEvent>) {
        let users = self.index.presence.entry(server.to_string()).or_default();
        if users.insert(user.to_string()) {
            evs.push(presence_ev(server, user, true, users.len()));
        }
    }

    fn unshow(&mut self, server: &str, user: &str, evs: &mut Vec<WsEvent>) {
        if let Some(users) = self.index.presence.get_mut(server)
            && users.remove(user)
        {
            evs.push(presence_ev(server, user, false, users.len()));
            if users.is_empty() {
                self.index.presence.remove(server);
            }
        }
    }

    fn set_gone(&mut self, user: &str, gone: i64) {
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        if seen.gone == gone {
            return;
        }
        if seen.gone > 0 {
            self.index.lingering.remove(&(seen.gone, user.to_string()));
        }
        seen.gone = gone;
        if gone > 0 {
            self.index.lingering.insert((gone, user.to_string()));
        }
    }

    fn set_wake(&mut self, user: &str, wake: i64) {
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        if seen.wake == wake {
            return;
        }
        if seen.wake > 0 {
            self.index.waking.remove(&(seen.wake, user.to_string()));
        }
        seen.wake = wake;
        if wake > 0 {
            self.index.waking.insert((wake, user.to_string()));
        }
    }

    // Past `PRESENCE_SERVERS_MAX`, a server joins only in place of the last one by name.
    fn scope_add(&mut self, user: &str, server: &str, evs: &mut Vec<WsEvent>) {
        let Some(seen) = self.seen.get(user) else {
            return;
        };
        if seen.servers.contains(server) {
            return;
        }
        if seen.servers.len() >= PRESENCE_SERVERS_MAX {
            match seen.servers.last() {
                Some(last) if server < last.as_str() => {
                    let last = last.clone();
                    self.scope_remove(user, &last, evs);
                }
                _ => return,
            }
        }
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        seen.servers.insert(server.to_string());
        let shown = seen.shows_in(server);
        link(&mut self.index.scoped, server.to_string(), user.to_string());
        if shown {
            self.show_in(server, user, evs);
        }
    }

    // Puts a member server in the scope, shown as `showing`.
    fn scope_show(&mut self, user: &str, server: &str, showing: Showing, evs: &mut Vec<WsEvent>) {
        self.scope_add(user, server, evs);
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        if !seen.servers.contains(server) || seen.showing(server) == showing {
            return;
        }
        seen.always.remove(server);
        seen.never.remove(server);
        match showing {
            Showing::Always => seen.always.insert(server.to_string()),
            Showing::Never => seen.never.insert(server.to_string()),
            Showing::Account => false,
        };
        match seen.shows_in(server) {
            true => self.show_in(server, user, evs),
            false => self.unshow(server, user, evs),
        }
    }

    // Brings the site's and each member server's presence in line with what the user shows.
    fn place(&mut self, user: &str, evs: &mut Vec<WsEvent>) {
        let Some(seen) = self.seen.get(user) else {
            return;
        };
        let site = seen.shows();
        let servers: Vec<(String, bool)> = seen
            .servers
            .iter()
            .map(|server| (server.clone(), seen.shows_in(server)))
            .collect();
        if site && self.index.shown.insert(user.to_string()) {
            evs.push(shown_ev(user, true));
        }
        for (server, on) in servers {
            match on {
                true => self.show_in(&server, user, evs),
                false => self.unshow(&server, user, evs),
            }
        }
        if !site && self.index.shown.remove(user) {
            evs.push(shown_ev(user, false));
        }
    }

    fn scope_remove(&mut self, user: &str, server: &str, evs: &mut Vec<WsEvent>) {
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        if !seen.servers.remove(server) {
            return;
        }
        seen.always.remove(server);
        seen.never.remove(server);
        unlink(&mut self.index.scoped, server, user);
        self.unshow(server, user, evs);
    }

    fn rescope(&mut self, user: &str, scope: Scope, evs: &mut Vec<WsEvent>) {
        let Scope {
            mut servers,
            hidden,
            seq,
            always,
            never,
        } = scope;
        servers.sort_unstable();
        servers.dedup();
        servers.truncate(PRESENCE_SERVERS_MAX);
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        let was = seen.hidden;
        seen.take_mode(hidden, seq);
        let flipped = was != seen.hidden;
        let want: BTreeSet<String> = servers.into_iter().collect();
        let always: BTreeSet<String> = always.into_iter().collect();
        let never: BTreeSet<String> = never.into_iter().collect();
        let showing = |server: &String| match (always.contains(server), never.contains(server)) {
            (true, _) => Showing::Always,
            (false, true) => Showing::Never,
            (false, false) => Showing::Account,
        };
        let stale: Vec<String> = seen.servers.difference(&want).cloned().collect();
        let moved: Vec<(String, Showing)> = want
            .iter()
            .map(|server| (server, showing(server)))
            .filter(|(server, showing)| {
                !seen.servers.contains(*server) || seen.showing(server) != *showing
            })
            .map(|(server, showing)| (server.clone(), showing))
            .collect();
        for server in stale {
            self.scope_remove(user, &server, evs);
        }
        for (server, showing) in moved {
            self.scope_show(user, &server, showing, evs);
        }
        if flipped {
            self.place(user, evs);
        }
    }

    // Shows `user` when they become visible, at once unless they came online too often
    // lately (`SHOW_BURST`), then when the rate allows (`expire`). Appear offline hides them at
    // once. Otherwise, when they stop being visible (last connection closed, dark), they stay
    // online until `PRESENCE_GRACE_MS` after `t`, so a reconnect inside the grace emits nothing.
    fn settle_user(&mut self, user: &str, t: i64, evs: &mut Vec<WsEvent>) {
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        match (seen.visible(), seen.up) {
            (true, true) => {
                self.set_gone(user, 0);
                self.set_wake(user, 0);
            }
            (true, false) => {
                let due = seen.shows.saturating_sub((SHOW_BURST - 1) * SHOW_EVERY_MS);
                if due > t {
                    self.set_wake(user, due);
                    return;
                }
                seen.shows = seen.shows.max(t).saturating_add(SHOW_EVERY_MS);
                seen.up = true;
                self.set_wake(user, 0);
                self.place(user, evs);
            }
            (false, true) if seen.hidden && seen.always.is_empty() => self.hide_now(user, t, evs),
            (false, true) if seen.gone == 0 => self.set_gone(user, t.max(1)),
            (false, true) => {}
            (false, false) if seen.conns.is_empty() => self.retire(user, t, evs),
            (false, false) => self.set_wake(user, 0),
        }
    }

    fn hide_now(&mut self, user: &str, t: i64, evs: &mut Vec<WsEvent>) {
        self.set_gone(user, 0);
        let Some(seen) = self.seen.get_mut(user) else {
            return;
        };
        let was_up = std::mem::take(&mut seen.up);
        let empty = seen.conns.is_empty();
        if was_up {
            self.place(user, evs);
        }
        if empty {
            self.retire(user, t, evs);
        }
    }

    // A user with no connections left is forgotten, except for their rate state and
    // appear-offline version while the rates have not drained: reconnecting then still counts
    // against the cluster-wide limits. `expire` forgets them at `wake`.
    fn retire(&mut self, user: &str, t: i64, evs: &mut Vec<WsEvent>) {
        let Some(seen) = self.seen.get(user) else {
            return;
        };
        let drained = seen.opened.max(seen.shows);
        let rates = Seen {
            hidden: seen.hidden,
            mode: seen.mode,
            shows: seen.shows,
            opened: seen.opened,
            ..Seen::default()
        };
        self.forget(user, evs);
        if drained > t {
            self.seen.insert(user.to_string(), rates);
            self.set_wake(user, drained);
        }
    }

    fn forget(&mut self, user: &str, evs: &mut Vec<WsEvent>) {
        self.set_gone(user, 0);
        self.set_wake(user, 0);
        let Some(seen) = self.seen.remove(user) else {
            return;
        };
        for server in &seen.servers {
            unlink(&mut self.index.scoped, server.as_str(), user);
            self.unshow(server, user, evs);
        }
        if self.index.shown.remove(user) {
            evs.push(shown_ev(user, false));
        }
    }

    pub(super) fn expire(&mut self, t: i64, evs: &mut Vec<WsEvent>) {
        while let Some((wake, user)) = self.index.waking.first().cloned()
            && wake <= t
        {
            self.set_wake(&user, 0);
            self.settle_user(&user, t, evs);
        }
        while let Some((gone, user)) = self.index.lingering.first().cloned()
            && t - gone >= PRESENCE_GRACE_MS
        {
            self.hide_now(&user, t, evs);
        }
    }

    // An open connection of `user`, `lit` unless it is waiting for the database. With `cap`,
    // the user's oldest connections past it are closed.
    #[allow(clippy::too_many_arguments)]
    fn connect(
        &mut self,
        user: &str,
        conn: u64,
        lit: bool,
        cap: usize,
        scope: Option<Scope>,
        t: i64,
        evs: &mut Vec<WsEvent>,
    ) -> Vec<u64> {
        let seen = self.seen.entry(user.to_string()).or_default();
        seen.conns.entry(conn).or_insert(Tab { lit, at: t }).lit = lit;
        let mut evicted = Vec::new();
        if cap > 0 && seen.conns.len() > cap {
            let mut oldest: Vec<(i64, u64)> = seen
                .conns
                .iter()
                .filter(|(c, _)| **c != conn)
                .map(|(c, tab)| (tab.at, *c))
                .collect();
            oldest.sort_unstable();
            for (_, c) in oldest.into_iter().take(seen.conns.len() - cap) {
                seen.conns.remove(&c);
                evicted.push(c);
            }
        }
        if let Some(scope) = scope {
            self.rescope(user, scope, evs);
        }
        self.settle_user(user, t, evs);
        evicted
    }

    fn disconnect(&mut self, user: &str, conn: u64, t: i64, evs: &mut Vec<WsEvent>) {
        if let Some(seen) = self.seen.get_mut(user)
            && seen.conns.remove(&conn).is_some()
        {
            self.settle_user(user, t, evs);
        }
    }

    // `Viewing` and `Present` come from nodes that predate site-wide presence: the connection
    // views one server, or none and is offline.
    fn legacy_view(
        &mut self,
        user: &str,
        conn: u64,
        server: Option<&str>,
        t: i64,
        evs: &mut Vec<WsEvent>,
    ) {
        match server {
            Some(s) => {
                let seen = self.seen.entry(user.to_string()).or_default();
                seen.conns
                    .entry(conn)
                    .or_insert(Tab { lit: true, at: t })
                    .lit = true;
                self.scope_add(user, s, evs);
                self.settle_user(user, t, evs);
            }
            None => self.disconnect(user, conn, t, evs),
        }
    }

    fn clear_host(&mut self, user: &str, conn: u64) -> P2pDrop {
        let left = self.p2p.get_mut(user).and_then(|hosts| {
            hosts
                .remove(&conn)
                .map(|_| hosts.last_key_value().map(|(_, h)| h.clone()))
        });
        match left {
            None => P2pDrop::Kept,
            Some(Some(P2pHost {
                peer_id,
                ids,
                relays: _,
            })) => P2pDrop::Remaining(peer_id, ids),
            Some(None) => {
                self.p2p.remove(user);
                P2pDrop::Offline
            }
        }
    }

    fn kick(&mut self, server: &str, username: &str, t: i64, extra: &mut Vec<WsEvent>) {
        // A departure from the server ends the membership. A future
        // account with that username must not inherit a stage mute.
        if let Some(ids) = self.index.server_rooms.get(server) {
            for id in ids {
                if let Some(room) = self.rooms.get_mut(id) {
                    room.stage.muted.remove(username);
                    room.stage.room_mutes.remove(username);
                }
            }
        }
        let rooms = self.rooms_of(username);
        self.leave_rooms(rooms, |s, u, _| s == server && u == username, t, extra);
    }

    fn rename_server(&mut self, old_name: &str, new_name: &str) {
        if let Some(users) = self.index.scoped.remove(old_name) {
            for user in &users {
                if let Some(seen) = self.seen.get_mut(user) {
                    seen.servers.remove(old_name);
                    seen.servers.insert(new_name.to_string());
                    for set in [&mut seen.always, &mut seen.never] {
                        if set.remove(old_name) {
                            set.insert(new_name.to_string());
                        }
                    }
                }
            }
            self.index
                .scoped
                .entry(new_name.to_string())
                .or_default()
                .extend(users);
        }
        if let Some(users) = self.index.presence.remove(old_name) {
            self.index
                .presence
                .entry(new_name.to_string())
                .or_default()
                .extend(users);
        }
        if let Some(cids) = self.index.server_rooms.remove(old_name) {
            for cid in &cids {
                if let Some(room) = self.rooms.get_mut(cid) {
                    room.server = new_name.to_string();
                }
            }
            self.index
                .server_rooms
                .entry(new_name.to_string())
                .or_default()
                .extend(cids);
        }
        self.voice_mutes = std::mem::take(&mut self.voice_mutes)
            .into_iter()
            .map(|mute| match mute.server == old_name {
                true => VoiceMute {
                    server: new_name.to_string(),
                    ..mute
                },
                false => mute,
            })
            .collect();
        self.voice_blocks = std::mem::take(&mut self.voice_blocks)
            .into_iter()
            .map(|VoiceBlock { until, server, who }| VoiceBlock {
                until,
                server: match server == old_name {
                    true => new_name.to_string(),
                    false => server,
                },
                who,
            })
            .collect();
        self.reindex_voice();
    }

    fn side_effects(&mut self, ev: &WsEvent, t_ms: i64, extra: &mut Vec<WsEvent>) {
        let t = t_ms.div_euclid(1000);
        match ev {
            WsEvent::E2eeCall {
                scope,
                from,
                device,
                payload,
                to: _,
            } => {
                if let Some(call) =
                    crate::e2ee::calls::dm_of(scope).and_then(|dm| self.calls.get_mut(&dm))
                {
                    crate::e2ee::calls::keep(
                        &mut call.kept,
                        crate::e2ee::calls::Kept {
                            from: from.clone(),
                            device: device.clone(),
                            payload: payload.clone(),
                        },
                    );
                }
            }
            WsEvent::ServerRenamed { old_name, server } => {
                self.rename_server(old_name, &server.name);
            }
            WsEvent::ServerDeleted { name } => {
                for user in self.index.scoped.remove(name).unwrap_or_default() {
                    if let Some(seen) = self.seen.get_mut(&user) {
                        seen.servers.remove(name);
                        seen.always.remove(name);
                        seen.never.remove(name);
                    }
                }
                self.index.presence.remove(name);
                let cids: Vec<i64> = self
                    .index
                    .server_rooms
                    .get(name)
                    .map(|set| set.iter().copied().collect())
                    .unwrap_or_default();
                for cid in cids {
                    self.take_room(cid);
                }
                self.voice_mutes.retain(|m| m.server != *name);
                self.voice_blocks.retain(|b| b.server != *name);
                self.index.voice.remove(name.as_str());
            }
            WsEvent::ChannelDeleted {
                server: _,
                channel_id,
                rules: _,
            } => {
                self.take_room(*channel_id);
            }
            WsEvent::MemberLeft { server, username }
            | WsEvent::MemberKicked {
                server,
                username,
                banned: _,
            } => {
                self.kick(server, username, t, extra);
                self.scope_remove(username, server, extra);
            }
            WsEvent::ServerBanned { server, username } => {
                self.scope_remove(username, server, extra);
            }
            WsEvent::MembersPurged { server, usernames } => {
                for username in usernames {
                    self.kick(server, username, t, extra);
                    self.scope_remove(username, server, extra);
                }
            }
            WsEvent::MemberJoined { server, member } => {
                self.scope_add(&member.user.username, server, extra);
            }
            WsEvent::MembersChanged {
                server,
                joined,
                left,
            } => {
                for name in left {
                    self.kick(server, name, t, extra);
                    self.scope_remove(name, server, extra);
                }
                for name in joined {
                    self.scope_add(name, server, extra);
                }
            }
            WsEvent::ServerCreated { server } => {
                if let Some(creator) = &server.creator {
                    self.scope_add(creator, &server.name, extra);
                }
            }
            WsEvent::PresenceMode {
                username,
                appear_offline,
                seq,
            } => {
                if let Some(seen) = self.seen.get_mut(username) {
                    seen.take_mode(*appear_offline, *seq);
                }
                self.settle_user(username, t_ms, extra);
                self.place(username, extra);
            }
            WsEvent::Banned { username } => {
                for room in self.rooms.values_mut() {
                    room.stage.muted.remove(username);
                    room.stage.room_mutes.remove(username);
                }
                self.hide_now(username, t_ms, extra);
                self.forget(username, extra);
                self.p2p.remove(username);
                let rooms = self.rooms_of(username);
                self.leave_rooms(rooms, |_, u, _| u == username, t, extra);
                let calls = self.calls_of(username);
                self.end_calls(calls, |c| c.dm_users.iter().any(|u| u == username), extra);
            }
            _ => {}
        }
    }

    // A departing instance's users get the offline grace, since its connections move to other
    // instances. A dead one's were gone for `DEAD_AFTER_MS` already.
    fn purge(
        &mut self,
        id: u32,
        t_ms: i64,
        grace: bool,
        evs: &mut Vec<WsEvent>,
        purge: &mut Purge,
    ) {
        let t = t_ms.div_euclid(1000);
        self.peers.remove(&id);
        let users: Vec<String> = self
            .seen
            .iter_mut()
            .filter_map(|(user, seen)| {
                let before = seen.conns.len();
                seen.conns.retain(|c, _| owner(*c) != id);
                (seen.conns.len() != before).then(|| user.clone())
            })
            .collect();
        for user in users {
            self.settle_user(&user, t_ms, evs);
            if !grace && self.seen.get(&user).is_some_and(|seen| !seen.visible()) {
                self.hide_now(&user, t_ms, evs);
            }
        }
        let rooms: Vec<i64> = self.rooms.keys().copied().collect();
        self.leave_rooms(rooms, |_, _, c| owner(c) == id, t, evs);
        let calls: Vec<i64> = self.calls.keys().copied().collect();
        let ends = self.end_calls(
            calls,
            |c| c.occupants.iter().any(|(_, cn)| owner(*cn) == id),
            evs,
        );
        purge.ends.extend(ends);
        for (user, hosts) in self.p2p.iter_mut() {
            let before = hosts.len();
            hosts.retain(|c, _| owner(*c) != id);
            if hosts.len() != before {
                let drop = match hosts.last_key_value() {
                    Some((_, h)) => P2pDrop::Remaining(h.peer_id.clone(), h.ids.clone()),
                    None => P2pDrop::Offline,
                };
                purge.p2p.push((user.clone(), drop));
            }
        }
        self.p2p.retain(|_, hosts| !hosts.is_empty());
    }

    pub fn admit(&mut self, origin: u32, seq: u64) -> bool {
        let peer = self.peers.entry(origin).or_default();
        if seq <= peer.seq {
            return false;
        }
        if peer.seq > 0 && seq > peer.seq + 1 {
            peer.gaps.push((peer.seq + 1, seq - 1));
            if peer.gaps.len() > GAPS_KEPT {
                peer.gaps.remove(0);
            }
        }
        peer.seq = seq;
        true
    }

    pub(super) fn kept(&self, origin: u32, seq: u64) -> bool {
        self.peers.get(&origin).is_some_and(|p| {
            seq <= p.seq && !p.gaps.iter().any(|(from, to)| (*from..=*to).contains(&seq))
        })
    }

    fn holds<F: Fn(&str, u64) -> bool>(&self, mine: F) -> bool {
        let slots = |users: &[(String, u64)]| users.iter().any(|(u, c)| mine(u, *c));
        self.seen
            .iter()
            .any(|(u, seen)| seen.conns.keys().any(|c| mine(u, *c)))
            || self.rooms.values().any(|r| slots(&r.users))
            || self.calls.values().any(|c| slots(&c.occupants))
            || self
                .p2p
                .iter()
                .any(|(u, hosts)| hosts.keys().any(|c| mine(u, *c)))
    }

    fn ended_since<F: Fn(&str, u64) -> bool>(&self, before: &Replica, mine: F) -> Vec<CallEnd> {
        before
            .calls
            .iter()
            .filter(|(id, call)| {
                call.occupants.iter().any(|(u, c)| mine(u, *c))
                    && self
                        .calls
                        .get(id)
                        .is_none_or(|now| now.log_id != call.log_id)
            })
            .map(|(_, call)| CallEnd::of(call))
            .collect()
    }

    fn host_drop(&self, user: &str) -> P2pDrop {
        match self.p2p.get(user).and_then(|hosts| hosts.last_key_value()) {
            Some((_, h)) => P2pDrop::Remaining(h.peer_id.clone(), h.ids.clone()),
            None => P2pDrop::Offline,
        }
    }

    pub(super) fn recovered(&self, before: &Replica, me: u32, op: &Op) -> Option<Outcome> {
        match op {
            Op::DropConn { user, conn } => {
                let mine = |u: &str, c: u64| u == user && c == *conn;
                match self.holds(mine) {
                    true => None,
                    false => Some(Outcome::Dropped(
                        self.ended_since(before, mine),
                        self.host_drop(user),
                    )),
                }
            }
            Op::Depart => {
                let mine = |_: &str, c: u64| owner(c) == me;
                match self.holds(mine) {
                    true => None,
                    false => Some(Outcome::Departed(Purge {
                        ends: self.ended_since(before, mine),
                        p2p: before
                            .p2p
                            .iter()
                            .filter(|(_, hosts)| hosts.keys().any(|c| owner(*c) == me))
                            .map(|(u, _)| (u.clone(), self.host_drop(u)))
                            .collect(),
                    })),
                }
            }
            _ => Some(Outcome::Done),
        }
    }

    fn sweep_dead(&mut self, origin: u32, t_ms: i64) -> Vec<u32> {
        let last = self.clock;
        self.clock = last.max(t_ms);
        self.peers.entry(origin).or_default().seen = t_ms;
        if last != 0 && t_ms - last > DEAD_AFTER_MS {
            for peer in self.peers.values_mut() {
                peer.seen = peer.seen.max(t_ms);
            }
            return Vec::new();
        }
        if last != 0 && t_ms.div_euclid(1000) == last.div_euclid(1000) {
            return Vec::new();
        }
        self.peers
            .iter()
            .filter(|(_, p)| t_ms - p.seen > DEAD_AFTER_MS)
            .map(|(id, _)| *id)
            .collect()
    }

    /// What every live copy other than `me` last announced: `None` for one that announced
    /// nothing within `COPY_STALE_MS`.
    pub fn copies(&self, me: u32) -> Vec<Option<CopyNote>> {
        self.copy_notes(me).map(|note| note.cloned()).collect()
    }

    pub(super) fn copy_notes(&self, me: u32) -> impl Iterator<Item = Option<&CopyNote>> {
        self.peers
            .iter()
            .filter(move |(id, _)| **id != me)
            .map(|(_, peer)| {
                peer.copy
                    .as_ref()
                    .filter(|note| self.clock - note.at <= COPY_STALE_MS)
            })
    }

    pub fn apply(&mut self, origin: u32, op: Op, t_ms: i64) -> Applied {
        let t = t_ms.div_euclid(1000);
        let mut evs = Vec::new();
        let mut purge = Purge::default();
        let mut evicted = Vec::new();
        let purged = self.sweep_dead(origin, t_ms);
        for id in &purged {
            self.purge(*id, t_ms, false, &mut evs, &mut purge);
        }
        self.expire(self.clock, &mut evs);
        self.expire_mutes(self.clock, &mut evs);
        let outcome = match op {
            Op::Broadcast { event } if stale_signal(self, &event) => Outcome::Done,
            Op::Broadcast { event } => {
                let mut extra = Vec::new();
                self.side_effects(&event, t_ms, &mut extra);
                evs.push(event);
                evs.append(&mut extra);
                Outcome::Done
            }
            Op::Viewing {
                user,
                conn,
                old,
                new,
            } => {
                if old != new {
                    self.legacy_view(&user, conn, new.as_deref(), t_ms, &mut evs);
                }
                Outcome::Done
            }
            Op::Present { user, conn, server } => {
                self.legacy_view(&user, conn, server.as_deref(), t_ms, &mut evs);
                Outcome::Done
            }
            Op::Online {
                user,
                conn,
                lit,
                cap,
                scope,
                every,
            } => {
                let seen = self.seen.entry(user.clone()).or_default();
                if every > 0 && !seen.conns.contains_key(&conn) {
                    seen.opened = seen.opened.max(t_ms).saturating_add(every as i64);
                }
                evicted = self.connect(&user, conn, lit, cap, scope, t_ms, &mut evs);
                Outcome::Done
            }
            Op::Rescope {
                user,
                add,
                remove,
                always,
                never,
                hidden,
                seq,
            } => {
                for server in &remove {
                    self.scope_remove(&user, server, &mut evs);
                }
                for (servers, showing) in [
                    (&add, Showing::Account),
                    (&always, Showing::Always),
                    (&never, Showing::Never),
                ] {
                    for server in servers {
                        self.scope_show(&user, server, showing, &mut evs);
                    }
                }
                if let (Some(hidden), Some(seen)) = (hidden, self.seen.get_mut(&user)) {
                    seen.take_mode(hidden, seq);
                }
                self.settle_user(&user, t_ms, &mut evs);
                if hidden.is_some() {
                    self.place(&user, &mut evs);
                }
                Outcome::Done
            }
            Op::Reannounce => Outcome::Done,
            Op::ForceOffline { server, user } => {
                self.scope_remove(&user, &server, &mut evs);
                Outcome::Done
            }
            Op::VoiceJoin {
                user,
                conn,
                server,
                channel_id,
                cap,
                addr,
                muted,
                deafened,
            } => match self.blocked_until(&server, &user, addr.as_deref(), t_ms) {
                Some(until) => Outcome::Blocked(until - t_ms),
                None => {
                    let hushed = self.hushed_at(&server, &user, addr.as_deref());
                    let full = self.rooms.get(&channel_id).is_some_and(|room| {
                        (cap > 0 && room.users.len() >= cap)
                            || (crate::ws::is_guest(&user) && room.stage.live)
                    });
                    let slot = self
                        .rooms
                        .get_mut(&channel_id)
                        .and_then(|room| room.users.iter_mut().find(|(u, _)| *u == user));
                    let audio = Audio::sound(muted, deafened);
                    match (slot, full) {
                        (Some(slot), _) => {
                            let moved = slot.1 != conn;
                            slot.1 = conn;
                            if let Some(room) = self.rooms.get_mut(&channel_id) {
                                if moved {
                                    evs.push(room_state(channel_id, room));
                                }
                                room.publish_audio(channel_id, &user, audio, &mut evs);
                                push_live_stage_state(&mut evs, channel_id, room);
                            }
                            if let Some(addr) = addr {
                                self.voice_addrs.insert(user, addr);
                            }
                            Outcome::Ends(Vec::new())
                        }
                        (None, true) => Outcome::Full,
                        (None, false) => {
                            let rooms = self.rooms_of(&user);
                            self.leave_rooms(rooms, |_, u, _| u == user, t, &mut evs);
                            let calls = self.calls_of(&user);
                            let ends =
                                self.end_calls(calls, |c| c.dm_users.contains(&user), &mut evs);
                            if !self.rooms.contains_key(&channel_id) {
                                link(&mut self.index.server_rooms, server.clone(), channel_id);
                            }
                            link(&mut self.index.user_rooms, user.clone(), channel_id);
                            let room = self.rooms.entry(channel_id).or_insert_with(|| Room {
                                server,
                                users: Vec::new(),
                                lone_since: 0,
                                audio: BTreeMap::new(),
                                stage: StageState::default(),
                            });
                            room.users.push((user.clone(), conn));
                            room.touch(t);
                            evs.push(room_state(channel_id, room));
                            push_live_stage_state(&mut evs, channel_id, room);
                            if hushed {
                                evs.push(hush_ev(&room.server, channel_id, &user, true));
                            }
                            room.publish_audio(channel_id, &user, audio, &mut evs);
                            if let Some(addr) = addr {
                                self.voice_addrs.insert(user, addr);
                            }
                            Outcome::Ends(ends)
                        }
                    }
                }
            },
            Op::VoiceLeave { user } => {
                let rooms = self.rooms_of(&user);
                self.leave_rooms(rooms, |_, u, _| u == user, t, &mut evs);
                Outcome::Done
            }
            Op::VoiceAudio {
                user,
                conn,
                muted,
                deafened,
                camera,
                screen,
            } => {
                let audio = Audio {
                    muted,
                    deafened,
                    camera,
                    screen,
                };
                if let Some(cid) = self.seat_of(&user, conn)
                    && let Some(room) = self.rooms.get_mut(&cid)
                {
                    room.publish_audio(cid, &user, audio, &mut evs);
                }
                Outcome::Done
            }
            Op::VoiceStage {
                user,
                channel_id,
                action,
            } => {
                if matches!(action, VoiceStageAction::Start { .. })
                    && self.seated(channel_id, &user)
                    && !crate::ws::is_guest(&user)
                {
                    self.leave_stage_guests(channel_id, t, &mut evs);
                }
                if let Some(room) = self.rooms.get_mut(&channel_id)
                    && !crate::ws::is_guest(&user)
                    && room.users.iter().any(|(u, _)| u == &user)
                {
                    apply_stage_action(room, &user, action, t_ms, &mut evs, channel_id);
                }
                Outcome::Done
            }
            Op::RoomControl {
                channel_id,
                control,
            } => {
                // A departed member will read the committed mute at the next
                // join. A missing seat is a completed sync, never a lost op.
                let durable = matches!(control, RoomControl::Mute { .. });
                let applied = self
                    .rooms
                    .get_mut(&channel_id)
                    .is_some_and(|room| room.control(channel_id, control, &mut evs));
                if applied || durable {
                    Outcome::Done
                } else {
                    Outcome::Lost
                }
            }
            Op::CallStart {
                user,
                conn,
                dm_id,
                dm_users,
                kind,
                video,
                log_id,
                call_id,
                peer_id,
                relays,
            } => Outcome::Started('start: {
                if self.in_call(&user) {
                    break 'start Err("You are already in a call".to_string());
                }
                let other = dm_users.iter().find(|u| **u != user).cloned();
                match &other {
                    Some(name) if self.in_call(name) => {
                        break 'start Err(format!("{name} is already in a call"));
                    }
                    Some(_) => {}
                    None => break 'start Err("Cannot call yourself".to_string()),
                }
                let rooms = self.rooms_of(&user);
                self.leave_rooms(rooms, |_, u, _| u == user, t, &mut evs);
                let user_name = user.clone();
                let peers = self
                    .call_peer(&user, conn, peer_id)
                    .map(|p| (user.clone(), p))
                    .into_iter()
                    .collect();
                let call = Call {
                    dm_users,
                    from: user.clone(),
                    occupants: vec![(user, conn)],
                    active: false,
                    kind,
                    video,
                    log_id,
                    lone_since: t,
                    call_id,
                    answered_at: 0,
                    peers,
                    relays: vec![(user_name, relays)],
                    kept: Vec::new(),
                };
                evs.push(call_state(dm_id, &call, CallPhase::Ringing));
                self.add_call(dm_id, call);
                Ok(())
            }),
            Op::CallAccept {
                kind,
                user,
                conn,
                dm_id,
                peer_id,
                relays,
            } => Outcome::Accepted('accept: {
                let valid = self.calls.get(&dm_id).is_some_and(|c| {
                    !c.active
                        && c.from != user
                        && c.dm_users.contains(&user)
                        && kind.is_none_or(|expected| c.kind == expected)
                });
                if !valid {
                    break 'accept Err("No incoming call".to_string());
                }
                let rooms = self.rooms_of(&user);
                self.leave_rooms(rooms, |_, u, _| u == user, t, &mut evs);
                let peer = self.call_peer(&user, conn, peer_id);
                let Some(call) = self.calls.get_mut(&dm_id) else {
                    break 'accept Err("No incoming call".to_string());
                };
                call.active = true;
                call.answered_at = t;
                if let Some(peer) = peer {
                    call.peers.retain(|(u, _)| *u != user);
                    call.peers.push((user.clone(), peer));
                }
                call.relays.retain(|(u, _)| *u != user);
                match call.kind {
                    CallKind::P2p => call.relays.push((user.clone(), relays)),
                    CallKind::Rtc => {}
                }
                call.occupants.push((user.clone(), conn));
                evs.push(call_state(dm_id, call, CallPhase::Active));
                evs.extend(crate::e2ee::calls::replay(dm_id, &call.kept, &user));
                let res = Ok((call.log_id, call.dm_users.clone()));
                link(&mut self.index.user_calls, user, dm_id);
                res
            }),
            Op::CallEnd { user, dm_id } => {
                let involved = self
                    .calls
                    .get(&dm_id)
                    .is_some_and(|c| c.dm_users.contains(&user));
                let call = match involved {
                    true => self.take_call(dm_id),
                    false => None,
                };
                Outcome::Ended(match call {
                    Some(call) => {
                        evs.push(call_state(dm_id, &call, CallPhase::Ended));
                        Ok(CallEnd::of(&call))
                    }
                    None => Err("No such call".to_string()),
                })
            }
            Op::DropConn { user, conn } => {
                let rooms = self.rooms_of(&user);
                self.leave_rooms(rooms, |_, u, c| u == user && c == conn, t, &mut evs);
                let calls = self.calls_of(&user);
                let ends = self.end_calls(
                    calls,
                    |c| c.occupants.iter().any(|(u, cn)| *u == user && *cn == conn),
                    &mut evs,
                );
                self.disconnect(&user, conn, t_ms, &mut evs);
                Outcome::Dropped(ends, self.clear_host(&user, conn))
            }
            Op::SweepVoice { idle } => {
                for (id, room) in &mut self.rooms {
                    if room.stage.silent_since.is_some_and(|at| t - at >= 600) {
                        apply_stage_action(room, "", VoiceStageAction::End, t_ms, &mut evs, *id);
                    }
                }
                let mut ends = Vec::new();
                let lone = |len: usize, since: i64| len == 1 && t - since >= idle;
                let cids: Vec<i64> = self
                    .rooms
                    .iter()
                    .filter(|(_, r)| lone(r.users.len(), r.lone_since))
                    .map(|(id, _)| *id)
                    .collect();
                for cid in cids {
                    if let Some(room) = self.take_room(cid) {
                        evs.push(WsEvent::VoiceState {
                            server: room.server.clone(),
                            channel_id: cid,
                            users: crate::bounded::Bounded::cut(Vec::new()),
                            audio: None,
                        });
                        evs.push(WsEvent::VoiceEnded {
                            at: crate::ws::At {
                                server: Some(room.server),
                                channel_id: Some(cid),
                                dm_id: None,
                                dm_users: None,
                            },
                            reason: format!("Voice ended after {idle}s alone"),
                        });
                    }
                }
                let ids: Vec<i64> = self
                    .calls
                    .iter()
                    .filter(|(_, c)| lone(c.occupants.len(), c.lone_since))
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    if let Some(call) = self.take_call(id) {
                        ends.push(CallEnd::of(&call));
                        evs.push(call_state(id, &call, CallPhase::Ended));
                        evs.push(WsEvent::VoiceEnded {
                            at: crate::ws::At {
                                server: None,
                                channel_id: None,
                                dm_id: Some(id),
                                dm_users: Some(call.dm_users),
                            },
                            reason: format!("Call ended after {idle}s with one participant"),
                        });
                    }
                }
                Outcome::Ends(ends)
            }
            Op::SetP2p {
                user,
                conn,
                peer_id,
                ids,
                relays,
            } => {
                self.p2p.entry(user).or_default().insert(
                    conn,
                    P2pHost {
                        peer_id,
                        ids,
                        relays,
                    },
                );
                Outcome::Done
            }
            Op::EvictVoice {
                user,
                channel_id,
                reason,
            } => {
                let hit = match self.rooms.get_mut(&channel_id) {
                    Some(room) => {
                        let before = room.users.len();
                        room.users.retain(|(u, _)| *u != user);
                        match room.users.len() != before {
                            true => {
                                room.audio.remove(&user);
                                room.touch(t);
                                evs.push(room_state(channel_id, room));
                                true
                            }
                            false => false,
                        }
                    }
                    None => false,
                };
                if hit {
                    unlink(&mut self.index.user_rooms, user.as_str(), &channel_id);
                    if self
                        .rooms
                        .get(&channel_id)
                        .is_some_and(|r| r.users.is_empty())
                    {
                        self.take_room(channel_id);
                    }
                    self.left_voice(&user);
                    evs.push(WsEvent::VoiceEnded {
                        at: crate::ws::At {
                            server: None,
                            channel_id: Some(channel_id),
                            dm_id: None,
                            dm_users: Some(vec![user]),
                        },
                        reason: reason.unwrap_or_else(|| {
                            "You no longer have access to this voice channel".to_string()
                        }),
                    });
                }
                Outcome::Done
            }
            Op::VoiceKick {
                user,
                server,
                reason,
                block_ms,
                addr,
            } => {
                let addr = addr.or_else(|| self.voice_addrs.get(&user).cloned());
                let mut out = BTreeSet::from([user]);
                if block_ms > 0
                    && let Some(addr) = &addr
                {
                    let same: Vec<String> = self
                        .voice_in(&server)
                        .into_iter()
                        .filter(|(_, _, from)| *from == Some(addr.as_str()))
                        .map(|(_, user, _)| user.to_string())
                        .collect();
                    out.extend(same);
                }
                let seats: Vec<(i64, &String)> = out
                    .iter()
                    .filter_map(|user| self.room_in(user, &server).map(|cid| (cid, user)))
                    .collect();
                let cids: BTreeSet<i64> = seats.iter().map(|(cid, _)| *cid).collect();
                let ended: Vec<WsEvent> = seats
                    .into_iter()
                    .map(|(cid, user)| WsEvent::VoiceEnded {
                        at: crate::ws::At {
                            server: None,
                            channel_id: Some(cid),
                            dm_id: None,
                            dm_users: Some(vec![user.clone()]),
                        },
                        reason: reason.clone(),
                    })
                    .collect();
                self.leave_rooms(
                    cids.into_iter().collect(),
                    |_, u, _| out.contains(u),
                    t,
                    &mut evs,
                );
                evs.extend(ended);
                if block_ms > 0 {
                    let until = t_ms.saturating_add(block_ms);
                    if let Some(addr) = addr {
                        self.block(&server, Blocked::Addr(addr), until);
                    }
                    for user in out {
                        self.block(&server, Blocked::Guest(user), until);
                    }
                }
                Outcome::Done
            }
            Op::VoiceHush {
                user,
                server,
                muted,
                addr,
            } => {
                let addr = addr.or_else(|| self.voice_addrs.get(&user).cloned());
                match muted {
                    true if self.hushed_at(&server, &user, addr.as_deref()) => {}
                    true => {
                        let until = t_ms.saturating_add(STAFF_MUTE_MS);
                        let mute = VoiceMute {
                            until,
                            server,
                            guest: user,
                            addr,
                        };
                        self.hush(mute, &mut evs);
                    }
                    false => {
                        let ended: Vec<VoiceMute> = self
                            .index
                            .voice
                            .get(&server)
                            .into_iter()
                            .flat_map(|v| &v.mutes)
                            .filter(|m| m.covers(&server, &user, addr.as_deref()))
                            .cloned()
                            .collect();
                        for mute in &ended {
                            self.drop_mute(mute);
                        }
                        self.unhushed(&ended, &mut evs);
                    }
                }
                Outcome::Done
            }
            Op::Heartbeat | Op::OauthKeysChanged | Op::Placement { .. } => Outcome::Done,
            Op::GroupBroadcast { .. } => Outcome::Lost,
            Op::Copy {
                build,
                seal,
                bus,
                protobuf,
                keks,
                identity,
                placement,
            } => {
                self.peers.entry(origin).or_default().copy = Some(CopyNote {
                    build,
                    seal,
                    bus,
                    protobuf,
                    keks,
                    identity,
                    placement,
                    at: t_ms,
                });
                Outcome::Done
            }
            Op::Depart => {
                self.purge(origin, t_ms, true, &mut evs, &mut purge);
                Outcome::Departed(std::mem::take(&mut purge))
            }
        };
        self.expire_blocks(t_ms);
        Applied {
            events: evs,
            outcome,
            purge,
            purged,
            evicted,
        }
    }

    pub(super) fn rtc_shared(
        &self,
        a: &str,
        b: &str,
        channel_id: Option<i64>,
        dm_id: Option<i64>,
    ) -> bool {
        let both = |users: &[(String, u64)]| {
            users.iter().any(|(u, _)| u == a) && users.iter().any(|(u, _)| u == b)
        };
        match (channel_id, dm_id) {
            (Some(cid), None) => self.rooms.get(&cid).is_some_and(|r| both(&r.users)),
            (None, Some(id)) => self
                .calls
                .get(&id)
                .is_some_and(|c| c.active && c.kind == CallKind::Rtc && both(&c.occupants)),
            (_, _) => false,
        }
    }

    pub(super) fn in_room(&self, server: &str, channel_id: i64, user: &str) -> bool {
        self.rooms
            .get(&channel_id)
            .is_some_and(|r| r.server == server && r.users.iter().any(|(u, _)| u == user))
    }

    pub(super) fn seated(&self, channel_id: i64, user: &str) -> bool {
        self.rooms
            .get(&channel_id)
            .is_some_and(|room| room.users.iter().any(|(u, _)| u == user))
    }

    pub(super) fn stage_can_send_audio(&self, channel_id: i64, user: &str) -> bool {
        self.rooms
            .get(&channel_id)
            .is_none_or(|room| room.stage.allows(user))
    }

    pub(super) fn in_active_call(&self, dm_id: i64, user: &str) -> bool {
        self.calls.get(&dm_id).is_some_and(|c| {
            c.active && c.kind == CallKind::Rtc && c.occupants.iter().any(|(u, _)| u == user)
        })
    }

    pub(super) fn in_p2p_call(&self, a: &str, b: &str) -> bool {
        self.calls.values().any(|c| {
            c.kind == CallKind::P2p
                && c.dm_users.iter().any(|u| u == a)
                && c.occupants.iter().any(|(u, _)| u == b)
        })
    }

    // The peer id a tab named for a call, or for older apps that don't name one, the id it
    // announced for hosting.
    fn call_peer(&self, user: &str, conn: u64, named: Option<String>) -> Option<String> {
        named.or_else(|| {
            self.p2p
                .get(user)
                .and_then(|hosts| hosts.get(&conn))
                .map(|h| h.peer_id.clone())
        })
    }

    pub(super) fn voice_snapshot(&self) -> Vec<WsEvent> {
        let mut evs = Vec::new();
        for (cid, room) in &self.rooms {
            self.room_events(*cid, room, &mut evs);
        }
        for (id, call) in self.calls.iter() {
            evs.push(call_state(*id, call, call_phase(call)));
        }
        evs
    }

    pub(super) fn voice_snapshot_for<'a, I: IntoIterator<Item = &'a String>>(
        &self,
        servers: I,
        user: Option<&str>,
    ) -> Vec<WsEvent> {
        let cids: BTreeSet<i64> = servers
            .into_iter()
            .filter_map(|s| self.index.server_rooms.get(s))
            .flatten()
            .copied()
            .collect();
        let mut evs = Vec::new();
        for cid in &cids {
            if let Some(room) = self.rooms.get(cid) {
                self.room_events(*cid, room, &mut evs);
            }
        }
        if let Some(user) = user {
            for id in self.calls_of(user) {
                if let Some(call) = self.calls.get(&id) {
                    evs.push(call_state(id, call, call_phase(call)));
                }
            }
        }
        evs
    }
}
