use crate::api::SettingsExt as _;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message as Frame, WebSocket};
use axum::http::HeaderMap;
use rchat_p2p_proto::bridge as wire;
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

use crate::limits::bucket::{Policy, Single};
use crate::peerjs::Peers;
use crate::secret::Secret;
use crate::state::AppState;

/// The largest frame a member's pipe carries either way.
pub(crate) const FRAME_MAX: usize = 64 * 1024;
/// The largest frame of the bridge's link: a pipe frame with its header, or the list of rooms.
pub(crate) const LINK_FRAME_MAX: usize = wire::LINK_MAX;
/// Frames queued for the bridge, from every pipe together.
const LINK_OUT: usize = 4096;
/// Frames queued for one member that reads slowly; past it the pipe closes.
const PIPE_OUT: usize = 256;
/// Frames one member's pipe relays at once, and then each second.
const PIPE_BURST: u32 = 1000;
const PIPE_PER_SEC: u32 = 200;
/// A pipe silent this long is closed.
const PIPE_IDLE: Duration = Duration::from_secs(120);
const PING_EVERY: Duration = Duration::from_secs(30);
/// How long the bridge has to answer a request.
const CALL_WAIT: Duration = Duration::from_secs(75);
/// How long the bridge has to answer a question about a room.
const ASK_WAIT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const ID_MAX: usize = 128;
/// Notices about published rooms kept for a frame that reads slowly; past it the frame reads
/// its room again.
const FRAME_NOTICES: usize = 256;

fn control(protobuf: bool, value: Value) -> Frame {
    if protobuf && let Some(bytes) = wire::encode_server(&value) {
        return Frame::Binary(bytes.into());
    }
    Frame::Text(value.to_string().into())
}

/// Who the bridge on the link says it is: its P2P identity and the peer id members reach.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hello {
    pub ik: String,
    pub peer: String,
}

/// What the bridge says of a room it is published in. The name is as the room's members wrote
/// it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Fact {
    pub room: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub voice: bool,
}

/// Why the bridge did not join.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Refusal {
    /// It is in as many rooms as it may be.
    Full,
    /// The invite did not let it in, or was not made by someone who manages the room.
    Invite,
    /// No bridge is connected, or it did not answer in time.
    Down,
}

/// The room the bridge joined and the publication made for it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Joined {
    pub room: String,
    pub id: String,
}

type Answer = Result<Joined, Refusal>;

/// Why a question about a room has no answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Unanswered {
    /// No bridge is connected, or it did not answer in time.
    Down,
    /// The bridge shows nothing of it.
    Nothing,
}

/// What the instance asks its bridge about a room it is published in.
pub(crate) enum Question<'a> {
    /// How visitors see the room.
    View,
    /// A page of a channel's messages that ends before `before`.
    Page {
        ch: &'a str,
        before: Option<&'a str>,
    },
    /// The channel a frame of the room shows, as the room configured it.
    Frame { frame: &'a str },
    /// The newest messages of the channel a frame shows.
    FramePage { frame: &'a str },
    /// A forum frame's activity list, or one post and its replies.
    FrameForum {
        frame: &'a str,
        ch: &'a str,
        post: Option<&'a str>,
        cursor: Option<&'a str>,
    },
    /// Guest `g`'s text for a channel, to post in the room.
    Post {
        ch: &'a str,
        body: &'a str,
        reply: Option<&'a str>,
        g: &'a str,
    },
    /// A seat for guest `g` in a voice channel; `hushed`: its address is muted for everyone.
    Voice {
        ch: &'a str,
        g: &'a str,
        hushed: bool,
    },
}

/// Both encodings use the same dispatch. Unknown ops and fields are ignored.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum FromBridge {
    Hello {
        ik: String,
        peer: String,
    },
    Rooms {
        rooms: Vec<Fact>,
    },
    Reply {
        n: u64,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        room: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        why: String,
    },
    Dial {
        n: u64,
        to: String,
        #[serde(default)]
        kind: Option<String>,
    },
    Close {
        pipe: u32,
    },
    Answer {
        n: u64,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        data: Value,
    },
    Frames {
        room: String,
        #[serde(default)]
        frames: Vec<crate::api::widgets::frames::FrameFact>,
    },
    Paused {
        room: String,
        #[serde(default)]
        guests: Vec<PausedGuest>,
    },
    Content {
        room: String,
        #[serde(default)]
        ch: Option<String>,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        message: Option<Value>,
    },
    Vstate {
        room: String,
        ch: String,
        #[serde(default)]
        users: Vec<super::voice::RoomVoiceUser>,
    },
    Vrtc {
        room: String,
        g: String,
        from: String,
        payload: Value,
    },
    Vout {
        room: String,
        g: String,
    },
    Voiced {
        room: String,
        #[serde(default)]
        guests: Vec<super::voice::Moderated>,
    },
    #[serde(other)]
    Unknown,
}

struct Link {
    conn: u64,
    protobuf: bool,
    out: mpsc::Sender<Frame>,
    hello: Option<Hello>,
    pipes: HashMap<u32, mpsc::Sender<Bytes>>,
    calls: HashMap<u64, oneshot::Sender<Answer>>,
    asks: HashMap<u64, oneshot::Sender<Option<Value>>>,
    next_pipe: u32,
}

impl Link {
    fn say(&self, value: Value) -> bool {
        self.out.try_send(control(self.protobuf, value)).is_ok()
    }
}

/// A guest whose text the room's moderators paused, until a Unix time.
#[derive(Deserialize)]
struct PausedGuest {
    g: String,
    until: i64,
}

/// The most paused guests of one room the instance records at a time.
const PAUSED_MAX: usize = 100;

/// Records the pauses the room's moderators gave its guests on their sessions here, and through
/// them on their addresses.
async fn paused(db: &crate::db::Db, room: &str, guests: Vec<PausedGuest>) -> sqlx::Result<()> {
    let Some(publication) = super::publication_of(db, room).await else {
        return Ok(());
    };
    let place = crate::api::visitors::GuestPlace::Room(&publication);
    let mut tx = db.begin().await?;
    for PausedGuest { g, until } in guests.into_iter().take(PAUSED_MAX) {
        if g.len() == 16 && g.bytes().all(|b| b.is_ascii_hexdigit()) {
            crate::api::visitors::pause(&mut tx, &place, &g, until).await?;
        }
    }
    tx.commit().await
}

#[derive(Default)]
struct Inner {
    link: Option<Link>,
    /// The pipes each client address holds open.
    open: HashMap<IpAddr, usize>,
    conns: u64,
    calls: u64,
}

/// The instance's side of its widget bridge: the one link the bridge process holds, the pipes of
/// member devices relayed over it, and the requests waiting for the bridge's answer. It lives in
/// this process only.
pub struct Runtime {
    inner: Mutex<Inner>,
    secret: OnceLock<Option<Secret>>,
    peers: OnceLock<Option<Peers>>,
    /// What moved in a published room: the room, and the channel when it was one channel's
    /// content. Open frames of the room read it again.
    frames: broadcast::Sender<(String, Option<String>)>,
    /// Guests in the voice of published rooms.
    pub(super) voice: Mutex<super::voice::Seats>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            secret: OnceLock::new(),
            peers: OnceLock::new(),
            frames: broadcast::channel(FRAME_NOTICES).0,
            voice: Mutex::default(),
        }
    }
}

/// A request that showed the bridge's secret. Only `Runtime::admit` makes one, and the link is
/// served only to its holder.
pub(crate) struct LinkPass(());

/// Why a member's pipe was not opened.
#[derive(Debug, PartialEq)]
pub(crate) enum NoSeat {
    /// No bridge with that peer id is connected.
    Absent,
    /// The address or the relay holds as many pipes as it may.
    Busy,
}

/// How many pipes one client address and all of them together may hold; 0 is no cap.
#[derive(Clone, Copy)]
pub(crate) struct PipeCaps {
    pub per_addr: usize,
    pub total: usize,
}

/// One member's open pipe. Dropping it gives its place back and tells the bridge.
pub(crate) struct Seat {
    runtime: Arc<Runtime>,
    conn: u64,
    pipe: u32,
    addr: IpAddr,
    frames: mpsc::Receiver<Bytes>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut inner = self.runtime.inner();
        match inner.open.get_mut(&self.addr) {
            Some(n) if *n > 1 => *n -= 1,
            Some(_) | None => {
                inner.open.remove(&self.addr);
            }
        }
        if let Some(link) = inner.link.as_mut().filter(|l| l.conn == self.conn)
            && link.pipes.remove(&self.pipe).is_some()
        {
            link.say(json!({"op": "close", "pipe": self.pipe}));
        }
    }
}

impl Seat {
    /// Sends a member's frame to the bridge. False when the link is gone or its queue is full.
    fn up(&self, data: &[u8]) -> bool {
        let mut frame = Vec::with_capacity(4 + data.len());
        frame.extend_from_slice(&self.pipe.to_be_bytes());
        frame.extend_from_slice(data);
        let inner = self.runtime.inner();
        inner
            .link
            .as_ref()
            .filter(|l| l.conn == self.conn && l.pipes.contains_key(&self.pipe))
            .is_some_and(|l| l.out.try_send(Frame::Binary(frame.into())).is_ok())
    }
}

impl Runtime {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(inner) => inner,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Sets the secret the bridge shows and the signaling its dials go through. Once.
    pub fn configure(&self, secret: Option<Secret>, peers: Option<Peers>) {
        let _ = self.secret.set(secret);
        let _ = self.peers.set(peers);
    }

    /// The pass of a request whose `Authorization` header carries the bridge's secret. None
    /// without a secret set, so no request opens the link then.
    pub(crate) fn admit(&self, headers: &HeaderMap) -> Option<LinkPass> {
        let secret = self.secret.get()?.as_ref()?.expose().as_bytes();
        let shown = headers
            .get(axum::http::header::AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?
            .as_bytes();
        (!secret.is_empty() && bool::from(secret.ct_eq(shown))).then_some(LinkPass(()))
    }

    /// What moves in published rooms from now on, for the frames open on them.
    pub(crate) fn frame_notices(&self) -> broadcast::Receiver<(String, Option<String>)> {
        self.frames.subscribe()
    }

    /// The bridge connected now, once it said who it is.
    pub(crate) fn hello(&self) -> Option<Hello> {
        self.inner().link.as_ref()?.hello.clone()
    }

    /// Pipes open now.
    #[cfg(test)]
    pub(crate) fn pipes(&self) -> usize {
        self.inner().link.as_ref().map_or(0, |l| l.pipes.len())
    }

    fn attach(&self, protobuf: bool) -> (u64, mpsc::Receiver<Frame>) {
        let (out, frames) = mpsc::channel(LINK_OUT);
        let mut inner = self.inner();
        inner.conns += 1;
        let conn = inner.conns;
        inner.link = Some(Link {
            conn,
            protobuf,
            out,
            hello: None,
            pipes: HashMap::new(),
            calls: HashMap::new(),
            asks: HashMap::new(),
            next_pipe: 0,
        });
        (conn, frames)
    }

    fn detach(&self, conn: u64) {
        let mut inner = self.inner();
        if inner.link.as_ref().is_some_and(|l| l.conn == conn) {
            inner.link = None;
        }
    }

    fn tell(&self, conn: u64, value: Value) -> bool {
        self.inner()
            .link
            .as_ref()
            .filter(|l| l.conn == conn)
            .is_some_and(|l| l.say(value))
    }

    /// Says `value` on the link connected now. False without one, or when its queue is full.
    pub(super) fn say_any(&self, value: Value) -> bool {
        self.inner().link.as_ref().is_some_and(|l| l.say(value))
    }

    /// Asks the bridge to leave `room` and forget it.
    pub(crate) fn leave(&self, room: &str) {
        if let Some(link) = self.inner().link.as_ref() {
            link.say(json!({"op": "leave", "room": room}));
        }
    }

    /// Asks the bridge to join with the invite `code` and waits for its answer.
    pub(crate) async fn join(&self, code: &str) -> Answer {
        let (answer, heard) = oneshot::channel();
        let n = {
            let mut inner = self.inner();
            inner.calls += 1;
            let n = inner.calls;
            let link = inner
                .link
                .as_mut()
                .filter(|l| l.hello.is_some())
                .ok_or(Refusal::Down)?;
            if !link.say(json!({"op": "join", "n": n, "code": code})) {
                return Err(Refusal::Down);
            }
            link.calls.insert(n, answer);
            n
        };
        match tokio::time::timeout(CALL_WAIT, heard).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(Refusal::Down),
            Err(_) => {
                if let Some(link) = self.inner().link.as_mut() {
                    link.calls.remove(&n);
                }
                Err(Refusal::Down)
            }
        }
    }

    /// Asks the bridge about `room` and waits for what it shows of it.
    pub(crate) async fn ask(
        &self,
        room: &str,
        question: Question<'_>,
    ) -> Result<Value, Unanswered> {
        let (answer, heard) = oneshot::channel();
        let n = {
            let mut inner = self.inner();
            inner.calls += 1;
            let n = inner.calls;
            let link = inner
                .link
                .as_mut()
                .filter(|l| l.hello.is_some())
                .ok_or(Unanswered::Down)?;
            let mut ask = json!({"op": "ask", "n": n, "room": room});
            match question {
                Question::View => ask["what"] = json!("view"),
                Question::Page { ch, before } => {
                    ask["what"] = json!("page");
                    ask["ch"] = json!(ch);
                    if let Some(before) = before {
                        ask["before"] = json!(before);
                    }
                }
                Question::Frame { frame } => {
                    ask["what"] = json!("frame");
                    ask["frame"] = json!(frame);
                }
                Question::FramePage { frame } => {
                    ask["what"] = json!("frame_page");
                    ask["frame"] = json!(frame);
                }
                Question::FrameForum {
                    frame,
                    ch,
                    post,
                    cursor,
                } => {
                    ask["what"] = json!("frame_forum");
                    ask["frame"] = json!(frame);
                    ask["ch"] = json!(ch);
                    if let Some(post) = post {
                        ask["post"] = json!(post);
                    }
                    if let Some(cursor) = cursor {
                        ask["before"] = json!(cursor);
                    }
                }
                Question::Post { ch, body, reply, g } => {
                    ask["what"] = json!("post");
                    ask["ch"] = json!(ch);
                    ask["body"] = json!(body);
                    ask["g"] = json!(g);
                    if let Some(reply) = reply {
                        ask["reply"] = json!(reply);
                    }
                }
                Question::Voice { ch, g, hushed } => {
                    ask["what"] = json!("voice");
                    ask["ch"] = json!(ch);
                    ask["g"] = json!(g);
                    if hushed {
                        ask["hushed"] = json!(true);
                    }
                }
            }
            if !link.say(ask) {
                return Err(Unanswered::Down);
            }
            link.asks.insert(n, answer);
            n
        };
        match tokio::time::timeout(ASK_WAIT, heard).await {
            Ok(Ok(Some(data))) => Ok(data),
            Ok(Ok(None)) => Err(Unanswered::Nothing),
            Ok(Err(_)) => Err(Unanswered::Down),
            Err(_) => {
                if let Some(link) = self.inner().link.as_mut() {
                    link.asks.remove(&n);
                }
                Err(Unanswered::Down)
            }
        }
    }

    /// A place for a member's pipe from `addr` to the bridge peer `to`, announced to the bridge
    /// as coming from the peer id `src`.
    pub(crate) fn seat(
        self: &Arc<Self>,
        addr: IpAddr,
        caps: PipeCaps,
        src: &str,
        to: &str,
        bulk: bool,
        answer: Option<u64>,
    ) -> Result<Seat, NoSeat> {
        if src.is_empty() || src.len() > ID_MAX {
            return Err(NoSeat::Absent);
        }
        let mut guard = self.inner();
        let inner = &mut *guard;
        let held = inner.open.get(&addr).copied().unwrap_or(0);
        let Some(link) = inner.link.as_mut() else {
            return Err(NoSeat::Absent);
        };
        if link.hello.as_ref().is_none_or(|h| h.peer != to) {
            return Err(NoSeat::Absent);
        }
        if (caps.per_addr != 0 && held >= caps.per_addr)
            || (caps.total != 0 && link.pipes.len() >= caps.total)
        {
            return Err(NoSeat::Busy);
        }
        let pipe = (0..=u32::MAX)
            .map(|i| link.next_pipe.wrapping_add(i))
            .find(|id| {
                (!link.protobuf || *id != wire::CONTROL_PIPE) && !link.pipes.contains_key(id)
            })
            .ok_or(NoSeat::Busy)?;
        link.next_pipe = pipe.wrapping_add(1);
        let mut open = json!({"op": "open", "pipe": pipe, "src": src});
        if bulk {
            open["kind"] = json!("bulk");
        }
        if let Some(n) = answer {
            open["answer"] = json!(n);
        }
        if !link.say(open) {
            return Err(NoSeat::Busy);
        }
        let (out, frames) = mpsc::channel(PIPE_OUT);
        link.pipes.insert(pipe, out);
        let conn = link.conn;
        *inner.open.entry(addr).or_default() += 1;
        Ok(Seat {
            runtime: Arc::clone(self),
            conn,
            pipe,
            addr,
            frames,
        })
    }

    /// A frame of the bridge for one member's pipe: four bytes of pipe id, then the bytes. A
    /// member that reads too slowly loses its pipe.
    fn down(&self, conn: u64, frame: Bytes) {
        let Some(head) = frame.get(..4) else {
            return;
        };
        let pipe = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if frame.len() - 4 > FRAME_MAX {
            return;
        }
        let mut inner = self.inner();
        let Some(link) = inner.link.as_mut().filter(|l| l.conn == conn) else {
            return;
        };
        let full = link
            .pipes
            .get(&pipe)
            .is_some_and(|out| out.try_send(frame.slice(4..)).is_err());
        if full {
            link.pipes.remove(&pipe);
            link.say(json!({"op": "close", "pipe": pipe}));
        }
    }

    /// What the bridge sent over the link `conn`.
    async fn heard(&self, state: &AppState, conn: u64, msg: FromBridge) {
        match msg {
            FromBridge::Hello { ik, peer } => {
                if crate::identity::p2p_key(&ik).is_none() || peer.is_empty() || peer.len() > ID_MAX
                {
                    return;
                }
                if let Some(link) = self.inner().link.as_mut().filter(|l| l.conn == conn) {
                    link.hello = Some(Hello { ik, peer });
                }
            }
            FromBridge::Rooms { rooms } => {
                let t = state.clock.unix();
                match super::reconcile(&state.db, &rooms, t).await {
                    Ok(super::Reconciled { strays, changed }) => {
                        for room in strays {
                            self.tell(conn, json!({"op": "leave", "room": room}));
                        }
                        for publication in changed {
                            state
                                .hub
                                .broadcast(crate::ws::WsEvent::RoomUpdated { publication });
                        }
                    }
                    Err(e) => tracing::warn!("published rooms not recorded: {e}"),
                }
            }
            FromBridge::Reply {
                n,
                ok,
                room,
                name,
                why,
            } => {
                let answer = match ok {
                    true => self.joined(state, conn, &room, &name).await,
                    false if why == "full" => Err(Refusal::Full),
                    false => Err(Refusal::Invite),
                };
                let waiting = self
                    .inner()
                    .link
                    .as_mut()
                    .filter(|l| l.conn == conn)
                    .and_then(|l| l.calls.remove(&n));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            FromBridge::Dial { n, to, kind } => {
                let src = self
                    .inner()
                    .link
                    .as_ref()
                    .filter(|l| l.conn == conn)
                    .and_then(|l| l.hello.clone());
                let mut payload = json!({"n": n});
                if kind.as_deref() == Some("bulk") {
                    payload["kind"] = json!("bulk");
                }
                let asked = match (src, self.peers.get().and_then(Option::as_ref)) {
                    (Some(hello), Some(peers)) if to.len() <= ID_MAX => {
                        peers.ask_pipe(&to, &hello.peer, &payload)
                    }
                    (_, _) => false,
                };
                if !asked {
                    self.tell(conn, json!({"op": "dialed", "n": n, "ok": false}));
                }
            }
            FromBridge::Close { pipe } => {
                if let Some(link) = self.inner().link.as_mut().filter(|l| l.conn == conn) {
                    link.pipes.remove(&pipe);
                }
            }
            FromBridge::Answer { n, ok, data } => {
                let waiting = self
                    .inner()
                    .link
                    .as_mut()
                    .filter(|l| l.conn == conn)
                    .and_then(|l| l.asks.remove(&n));
                if let Some(waiting) = waiting {
                    let _ = waiting.send(ok.then_some(data));
                }
            }
            FromBridge::Frames { room, frames } => {
                match crate::api::widgets::frames::reconcile(&state.db, &room, frames).await {
                    Ok(Some(kept)) => {
                        self.tell(
                            conn,
                            json!({"op": "framed", "room": room, "frames": kept.links}),
                        );
                        if kept.changed {
                            let _ = self.frames.send((room, None));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("frames of a published room not recorded: {e}"),
                }
            }
            FromBridge::Paused { room, guests } => {
                if let Err(e) = paused(&state.db, &room, guests).await {
                    tracing::warn!("guest pauses of a published room not recorded: {e}");
                }
            }
            FromBridge::Content {
                room,
                ch,
                kind,
                message,
            } => {
                let _ = self.frames.send((room.clone(), ch.clone()));
                if let Some(ev) = crate::api::rooms::pushed(state, &room, ch, &kind, message).await
                {
                    state.hub.broadcast(ev);
                }
            }
            FromBridge::Vstate { room, ch, users } => self.voice_state(state, &room, &ch, users),
            FromBridge::Vrtc {
                room,
                g,
                from,
                payload,
            } => self.voice_rtc(state, &room, &g, &from, payload),
            FromBridge::Vout { room, g } => self.voice_out(state, &room, &g),
            FromBridge::Voiced { room, guests } => self.voiced(state, &room, guests).await,
            FromBridge::Unknown => {}
        }
    }

    /// Records the room the bridge says it joined, unless the instance publishes as many as it
    /// may: then the bridge is told to leave it again.
    async fn joined(&self, state: &AppState, conn: u64, room: &str, name: &str) -> Answer {
        let hello = self
            .inner()
            .link
            .as_ref()
            .filter(|l| l.conn == conn)
            .and_then(|l| l.hello.clone())
            .ok_or(Refusal::Down)?;
        let max = i64::from(state.limits.widget_bridge_servers_max);
        match super::publish(&state.db, &hello.ik, room, name, max, state.clock.unix()).await {
            Ok(Some(id)) => Ok(Joined {
                room: room.to_string(),
                id,
            }),
            Ok(None) => {
                self.tell(conn, json!({"op": "leave", "room": room}));
                Err(Refusal::Full)
            }
            Err(e) => {
                tracing::warn!("publication not recorded: {e}");
                self.tell(conn, json!({"op": "leave", "room": room}));
                Err(Refusal::Down)
            }
        }
    }
}

async fn sent(socket: &mut WebSocket, frame: Frame) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, socket.send(frame)).await,
        Ok(Ok(()))
    )
}

/// What the bridge is told about the instance: whether it serves, and how many rooms it may
/// be in.
async fn config(state: &AppState, protobuf: bool) -> Frame {
    let on = super::serves(&crate::api::Settings::load(&state.db).await);
    control(
        protobuf,
        json!({
            "op": "config",
            "on": on,
            "servers_max": state.limits.widget_bridge_servers_max,
        }),
    )
}

/// Serves the bridge's link until it closes or another link takes its place.
pub(crate) async fn serve_link(
    state: AppState,
    _pass: LinkPass,
    mut socket: WebSocket,
    protobuf: bool,
) {
    let runtime = Arc::clone(&state.bridge);
    let (conn, mut frames) = runtime.attach(protobuf);
    let mut changes = state.hub.settings_changes();
    let first = config(&state, protobuf).await;
    if sent(&mut socket, first).await {
        loop {
            tokio::select! {
                out = frames.recv() => {
                    let Some(frame) = out else { break };
                    if !sent(&mut socket, frame).await {
                        break;
                    }
                }
                got = socket.recv() => match got {
                    Some(Ok(Frame::Text(text))) => {
                        if let Ok(msg) = serde_json::from_str(&text) {
                            runtime.heard(&state, conn, msg).await;
                        }
                    }
                    Some(Ok(Frame::Binary(bytes))) if protobuf && bytes.starts_with(&wire::PREFIX) => {
                        if let Some(msg) = wire::decode_client(&bytes).and_then(|v| serde_json::from_value(v).ok()) {
                            runtime.heard(&state, conn, msg).await;
                        }
                    }
                    Some(Ok(Frame::Binary(bytes))) => runtime.down(conn, bytes),
                    Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => {}
                    Some(Ok(Frame::Close(_)) | Err(_)) | None => break,
                },
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let next = config(&state, protobuf).await;
                    if !sent(&mut socket, next).await {
                        break;
                    }
                }
            }
        }
    }
    runtime.detach(conn);
    runtime.voice_down(&state);
    let _ = tokio::time::timeout(SEND_TIMEOUT, socket.send(Frame::Close(None))).await;
}

/// Relays one member's pipe until either side closes it, the member passes its pace or reads
/// too slowly, or nothing crossed it for too long.
pub(crate) async fn serve_pipe(mut socket: WebSocket, mut seat: Seat) {
    let policy = Policy::Tokens {
        burst: f64::from(PIPE_BURST),
        per_sec: f64::from(PIPE_PER_SEC),
    };
    let mut pace = Single::new(policy, Instant::now());
    let mut until = Instant::now() + PIPE_IDLE;
    let mut pings = tokio::time::interval(PING_EVERY);
    loop {
        tokio::select! {
            out = seat.frames.recv() => {
                let Some(bytes) = out else {
                    break;
                };
                if !sent(&mut socket, Frame::Binary(bytes)).await {
                    break;
                }
                until = Instant::now() + PIPE_IDLE;
            }
            got = socket.recv() => match got {
                Some(Ok(Frame::Binary(bytes))) => {
                    if !pace.take(1.0, Instant::now()) || !seat.up(&bytes) {
                        break;
                    }
                    until = Instant::now() + PIPE_IDLE;
                }
                Some(Ok(Frame::Text(_) | Frame::Ping(_) | Frame::Pong(_))) => {}
                Some(Ok(Frame::Close(_)) | Err(_)) | None => break,
            },
            _ = pings.tick() => {
                if !sent(&mut socket, Frame::Ping(Bytes::new())).await {
                    break;
                }
            }
            () = tokio::time::sleep_until(until) => break,
        }
    }
    drop(seat);
    let _ = tokio::time::timeout(SEND_TIMEOUT, socket.send(Frame::Close(None))).await;
}
