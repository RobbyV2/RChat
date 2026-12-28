//! A single stream lease owns a stable stream id and increasing epochs for one
//! pair of instances. Clock inputs are milliseconds. Only health uses seconds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use prost::{Message, encoding::encoded_len_varint};

use super::{PUSH, REALTIME, Refusal, RemoteCaller};
use crate::call::{Origin, Signed, Signer};
use crate::health::Event;
use crate::levels::Service;
use crate::limits::relay as max;
use crate::outbox::{Outbound, Prepared, StartError, Wait};
use crate::outcomes::{Answer, Code, Job, outcome};
use crate::pb::{self, Item, PushRequest, PushResponse, RealtimeRequest};
use crate::policy::Incoming;
use crate::registry::WarmthStore;

const FLUSH_MS: i64 = 25;
const VCONN_MS: i64 = 60_000;
const IN_FLIGHT_MS: i64 = 30_000;
const MEMORY: usize = 32 * 1024 * 1024;
const RESYNC: &[u8] = br#"{"type":"resync"}"#;

pub type Conn = [u8; max::CONN];
pub type StreamId = [u8; max::STREAM];

#[derive(Clone, Copy)]
pub struct Limits {
    events: usize,
    age_ms: i64,
    host: usize,
    member: usize,
}

impl Limits {
    pub fn new(events: usize, seconds: i64, host: usize, member: usize) -> Option<Self> {
        if !(1000..=1_000_000).contains(&events)
            || !(10..=3600).contains(&seconds)
            || !(10..=1_000_000).contains(&host)
            || !(1..=32).contains(&member)
        {
            return None;
        }
        Some(Self {
            events,
            age_ms: seconds * 1000,
            host,
            member,
        })
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            events: 20_000,
            age_ms: 120_000,
            host: 20_000,
            member: 5,
        }
    }
}

struct Socket {
    caller: RemoteCaller,
    last_at: i64,
    after_seq: u64,
}

/// Result of applying the same frame allowlist and socket access gate as for
/// a local client. Only a subscribe frame can open a new connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameAction {
    Subscribe,
    Keep,
    Close,
    Ignore,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    UnknownConn,
    Forbidden,
    Full,
}

pub struct AcceptedFrame {
    pub action: FrameAction,
    pub caller: RemoteCaller,
    pub conn: Conn,
    pub bytes: Vec<u8>,
}

struct Queued {
    item: Item,
    at: i64,
    wire: usize,
    memory: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Exhausted,
    Stale,
    Malformed,
    Wait(Wait),
    WrongHost,
    Unavailable,
}

struct Attempt {
    token: [u8; 16],
    until: i64,
}

/// Keep this value with the HTTP request. Replies are accepted only for the
/// attempt that created it, including after a timeout within the same epoch.
pub struct Batch {
    host: Origin,
    stream: StreamId,
    epoch: u64,
    token: [u8; 16],
    count: usize,
    last: u64,
    wire: Vec<u8>,
    signed: Signed,
    deadline: i64,
}

impl Batch {
    pub fn host(&self) -> &Origin {
        &self.host
    }

    pub fn authorization(&self) -> &str {
        &self.signed.authorization
    }

    pub fn deadline(&self) -> i64 {
        self.deadline
    }

    pub fn body(&self) -> &[u8] {
        &self.wire
    }
}

pub struct Stream {
    host: Origin,
    id: StreamId,
    epoch: u64,
    limits: Limits,
    sockets: BTreeMap<Conn, Socket>,
    members: BTreeMap<String, usize>,
    expired_at: Option<i64>,
    pending: VecDeque<Queued>,
    memory: usize,
    wire: usize,
    seq: u64,
    resync: bool,
    flight: Option<Attempt>,
}

fn event_shape(event: &[u8]) -> bool {
    if event.is_empty() || event.len() > max::BATCH {
        return false;
    }
    if crate::negotiate::Payload::detect(event) == crate::negotiate::Payload::Protobuf {
        return pb::decode::<pb::RelayEvent>(event, max::FRAME)
            .is_ok_and(|v| v.channel_id > 0 && v.event.is_some());
    }
    serde_json::from_slice::<serde_json::Value>(event).is_ok_and(|value| {
        value
            .get("type")
            .and_then(|v| v.as_str())
            .is_some_and(|name| {
                (1..=128).contains(&name.len()) && !name.chars().any(char::is_control)
            })
    })
}

impl Stream {
    /// The lease owner reserves a fresh epoch before beginning a stream or
    /// taking one over. Persist epoch changes before sending a batch.
    pub fn new(host: Origin, id: StreamId, epoch: u64, limits: Limits) -> Option<Self> {
        if epoch == 0 || epoch == u64::MAX {
            return None;
        }
        Some(Self {
            host,
            id,
            epoch,
            limits,
            sockets: BTreeMap::new(),
            members: BTreeMap::new(),
            expired_at: None,
            pending: VecDeque::new(),
            memory: 0,
            wire: 0,
            seq: 0,
            resync: true,
            flight: None,
        })
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn members(&mut self, now: i64) -> usize {
        self.expire(now);
        self.members.len()
    }

    fn close(&mut self, conn: Conn) {
        if let Some(socket) = self.sockets.remove(&conn) {
            let user = socket.caller.username();
            if let Some(n) = self.members.get_mut(user) {
                *n -= 1;
                if *n == 0 {
                    self.members.remove(user);
                }
            }
        }
    }

    fn expire(&mut self, now: i64) {
        if self
            .expired_at
            .is_some_and(|at| now.saturating_sub(at) < 1000)
        {
            return;
        }
        self.expired_at = Some(now);
        let stale: Vec<Conn> = self
            .sockets
            .iter()
            .filter(|(_, socket)| now.saturating_sub(socket.last_at) >= VCONN_MS)
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            self.close(id);
        }
    }

    /// The callback classifies and authorizes a frame without side effects.
    /// Apply accepted actions to the local hub only after checking each result.
    pub fn realtime(
        &mut self,
        incoming: Incoming<'_>,
        now: i64,
        mut authorize: impl FnMut(&RemoteCaller, Conn, &[u8], bool) -> FrameAction,
    ) -> Result<Vec<Result<AcceptedFrame, FrameError>>, Refusal> {
        let (host, wire) = incoming.take(REALTIME).ok_or(Refusal::Hidden)?;
        if host != self.host {
            return Err(Refusal::Hidden);
        }
        let request: RealtimeRequest =
            pb::decode_ranged(wire, max::BODY).map_err(Refusal::Malformed)?;
        self.expire(now);
        let mut result = Vec::with_capacity(request.frames.len());
        for frame in request.frames {
            let conn: Conn = frame
                .conn
                .try_into()
                .map_err(|_| Refusal::Malformed(pb::Malformed::Range))?;
            if self
                .sockets
                .get(&conn)
                .is_some_and(|s| now.saturating_sub(s.last_at) >= VCONN_MS)
            {
                self.close(conn);
            }
            let old = self.sockets.get(&conn);
            if old.is_some_and(|s| s.caller.username != frame.username) {
                result.push(Err(FrameError::UnknownConn));
                continue;
            }
            let caller = RemoteCaller {
                host: host.clone(),
                username: frame.username,
            };
            let action = authorize(&caller, conn, &frame.msg, old.is_some());
            let outcome = match action {
                FrameAction::Deny => Err(FrameError::Forbidden),
                FrameAction::Ignore => Ok(action),
                FrameAction::Keep | FrameAction::Close if old.is_none() => {
                    Err(FrameError::UnknownConn)
                }
                FrameAction::Close => {
                    self.close(conn);
                    Ok(action)
                }
                FrameAction::Subscribe | FrameAction::Keep => {
                    if let Some(socket) = self.sockets.get_mut(&conn) {
                        socket.last_at = now;
                        Ok(action)
                    } else if self.sockets.len() >= self.limits.host
                        || self.members.get(caller.username()).copied().unwrap_or(0)
                            >= self.limits.member
                    {
                        Err(FrameError::Full)
                    } else {
                        *self.members.entry(caller.username.clone()).or_default() += 1;
                        self.sockets.insert(
                            conn,
                            Socket {
                                caller: RemoteCaller {
                                    host: host.clone(),
                                    username: caller.username.clone(),
                                },
                                last_at: now,
                                after_seq: self.seq,
                            },
                        );
                        Ok(action)
                    }
                }
            };
            result.push(outcome.map(|action| AcceptedFrame {
                action,
                caller,
                conn,
                bytes: frame.msg,
            }));
        }
        Ok(result)
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        self.epoch = self.epoch.checked_add(1).ok_or(Error::Exhausted)?;
        self.pending.clear();
        self.memory = 0;
        self.wire = 0;
        self.seq = 0;
        for socket in self.sockets.values_mut() {
            socket.after_seq = 0;
        }
        self.flight = None;
        self.resync = true;
        Ok(())
    }

    fn old(&self, now: i64) -> bool {
        self.pending
            .front()
            .is_some_and(|item| now.saturating_sub(item.at) > self.limits.age_ms)
    }

    /// A lagging virtual connection can refetch independently of the others.
    pub fn lagged(&mut self, conn: Conn, now: i64) -> Result<(), Error> {
        self.publish(RESYNC, now, |_, id, _| conn == id)
    }

    /// One event, coalesced only among the connections the socket filter selected.
    pub fn publish(
        &mut self,
        event: &[u8],
        now: i64,
        mut wants: impl FnMut(&RemoteCaller, Conn, &[u8]) -> bool,
    ) -> Result<(), Error> {
        if !event_shape(event) {
            return Err(Error::Malformed);
        }
        self.expire(now);
        if self.old(now) {
            self.reset()?;
        }
        let recipients: Vec<_> = self
            .sockets
            .iter()
            .filter_map(|(conn, socket)| {
                (now.saturating_sub(socket.last_at) < VCONN_MS
                    && wants(&socket.caller, *conn, event))
                .then_some(*conn)
            })
            .collect();
        for group in recipients.chunks(max::TO) {
            let Some(seq) = self.seq.checked_add(1) else {
                return self.reset();
            };
            let item = Item {
                seq,
                event: event.to_vec(),
                to: group.iter().map(|conn| conn.to_vec()).collect(),
            };
            let len = item.encoded_len();
            let wire = 1 + encoded_len_varint(len as u64) + len;
            let memory =
                wire + std::mem::size_of::<Queued>() + group.len() * std::mem::size_of::<Vec<u8>>();
            if self.pending.len() >= self.limits.events
                || self.memory + memory > MEMORY
                || wire + 32 > max::BATCH
            {
                return self.reset();
            }
            self.seq = seq;
            self.wire += wire;
            self.memory += memory;
            self.pending.push_back(Queued {
                item,
                at: now,
                wire,
                memory,
            });
        }
        Ok(())
    }

    /// Re-check access immediately before each send. If any recipient lost
    /// access, refetch from the holder instead of retrying stale bytes.
    pub fn begin<W: WarmthStore>(
        &mut self,
        now: i64,
        out: &mut Outbound<'_, W>,
        signer: &Signer,
        mut wants: impl FnMut(&RemoteCaller, Conn, &[u8]) -> bool,
    ) -> Result<Option<Batch>, Error> {
        if self.old(now) {
            self.reset()?;
        }
        if self.flight.as_ref().is_some_and(|f| now < f.until) {
            return Ok(None);
        }
        self.flight = None;
        if !self.resync {
            let Some(first) = self.pending.front() else {
                return Ok(None);
            };
            if self.pending.len() < max::ITEMS
                && self.wire < max::BATCH
                && now.saturating_sub(first.at) < FLUSH_MS
            {
                return Ok(None);
            }
        }
        self.expire(now);
        let mut request = PushRequest {
            stream: self.id.to_vec(),
            epoch: self.epoch,
            items: Vec::new(),
            resync: self.resync,
        };
        if !self.resync {
            let mut wire = request.encoded_len();
            let mut stale = false;
            for queued in self.pending.iter().take(max::ITEMS) {
                if wire + queued.wire > max::BATCH {
                    break;
                }
                let item = &queued.item;
                if !item.to.iter().all(|recipient| {
                    let Ok(conn) = Conn::try_from(recipient.as_slice()) else {
                        return false;
                    };
                    self.sockets.get(&conn).is_some_and(|socket| {
                        item.seq > socket.after_seq
                            && now.saturating_sub(socket.last_at) < VCONN_MS
                            && (item.event.as_slice() == RESYNC
                                || wants(&socket.caller, conn, &item.event))
                    })
                }) {
                    stale = true;
                    break;
                }
                request.items.push(item.clone());
                wire += queued.wire;
            }
            if stale {
                self.reset()?;
                request.items.clear();
                request.epoch = self.epoch;
                request.resync = true;
            }
        }
        let deadline = now.checked_add(IN_FLIGHT_MS).ok_or(Error::Exhausted)?;
        let wire = request.encode_to_vec();
        let Prepared { token, signed } = out
            .prepare(&self.host, PUSH, &wire, signer, now.div_euclid(1000))
            .map_err(|e| match e {
                StartError::Wait(why) => Error::Wait(why),
                StartError::Invalid => Error::Malformed,
                StartError::Random => Error::Unavailable,
            })?;
        self.flight = Some(Attempt {
            token,
            until: deadline,
        });
        Ok(Some(Batch {
            host: self.host.clone(),
            stream: self.id,
            epoch: self.epoch,
            token,
            count: request.items.len(),
            last: request.items.last().map_or(0, |i| i.seq),
            wire,
            signed,
            deadline,
        }))
    }

    /// Only a complete, valid acknowledgement consumes items. A lost answer
    /// retries the same sequence numbers. Busy and limit replies update the
    /// shared host state before any subsequent attempt can be made.
    pub fn finish<W: WarmthStore>(
        &mut self,
        now: i64,
        out: &mut Outbound<'_, W>,
        batch: Batch,
        response: Result<&[u8], Answer>,
    ) -> Result<Job, Error> {
        if batch.host != self.host
            || batch.stream != self.id
            || batch.epoch != self.epoch
            || self
                .flight
                .as_ref()
                .is_none_or(|f| f.token != batch.token || now >= f.until)
        {
            return Err(Error::Stale);
        }
        self.flight = None;
        out.release(batch.token);
        let fleet = &mut *out.fleet;
        let host = self.host.authority();
        let now = now.div_euclid(1000);
        let reply = match response {
            Ok(body) => pb::decode::<PushResponse>(body, 1024).ok(),
            Err(mut answer) => {
                if answer.code == Code::Ok {
                    answer.code = Code::BadReply;
                }
                answer.now = Some(now);
                let decision = outcome(Service::Servers, &answer);
                if let Some(event) = decision.event {
                    fleet.step(host, &event, now);
                }
                return Ok(decision.job);
            }
        };
        match reply {
            Some(r) if r.unknown_epoch => {
                fleet.step(
                    host,
                    &Event::OutOk {
                        svc: Service::Servers,
                    },
                    now,
                );
                self.reset()?;
                Ok(Job::Retry)
            }
            Some(r) if r.acked == batch.last => {
                for queued in self.pending.drain(..batch.count) {
                    self.wire -= queued.wire;
                    self.memory -= queued.memory;
                }
                self.resync = false;
                fleet.step(
                    host,
                    &Event::OutOk {
                        svc: Service::Servers,
                    },
                    now,
                );
                Ok(Job::Done)
            }
            _ => {
                fleet.step(
                    host,
                    &Event::OutBadReply {
                        svc: Service::Servers,
                    },
                    now,
                );
                Err(Error::Malformed)
            }
        }
    }
}

/// The receiving adapter enqueues the whole slice or none of it. Route conn
/// ids inside this holder's namespace and wrap every event as a remote event.
/// Never treat the embedded JSON as a local socket or admin event.
pub enum Delivery<'a> {
    Resync,
    Items(&'a [Item]),
}

pub struct Inbox {
    holder: Origin,
    cursor: Cursor,
}

/// Sequence and duplicate checks shared by adapters which verify signed pushes
/// using their own request middleware. Keep one cursor per authenticated stream.
#[derive(Default)]
pub struct Cursor {
    stream: Option<StreamId>,
    epoch: u64,
    acked: u64,
}

impl Inbox {
    pub fn new(holder: Origin) -> Self {
        Self {
            holder,
            cursor: Cursor::default(),
        }
    }

    pub fn receive(
        &mut self,
        incoming: Incoming<'_>,
        enqueue: impl FnOnce(&Origin, Delivery<'_>) -> bool,
    ) -> Result<PushResponse, Error> {
        let (holder, wire) = incoming.take(PUSH).ok_or(Error::WrongHost)?;
        if holder != self.holder {
            return Err(Error::WrongHost);
        }
        let request: PushRequest =
            pb::decode_ranged(wire, max::BATCH).map_err(|_| Error::Malformed)?;
        self.cursor
            .accept(request, |delivery| enqueue(&holder, delivery))
    }
}

impl Cursor {
    /// Caller supplies a range-checked request from a verified holder.
    pub fn accept(
        &mut self,
        request: PushRequest,
        enqueue: impl FnOnce(Delivery<'_>) -> bool,
    ) -> Result<PushResponse, Error> {
        let stream: StreamId = request.stream.try_into().map_err(|_| Error::Malformed)?;
        let gap = || {
            Ok(PushResponse {
                acked: 0,
                unknown_epoch: true,
            })
        };
        let ack = |acked| {
            Ok(PushResponse {
                acked,
                unknown_epoch: false,
            })
        };
        if self.stream.is_some_and(|id| id != stream) || request.epoch < self.epoch {
            return gap();
        }
        if request.resync {
            if !request.items.is_empty() {
                return Err(Error::Malformed);
            }
            if request.epoch > self.epoch {
                if !enqueue(Delivery::Resync) {
                    return Err(Error::Unavailable);
                }
                self.stream = Some(stream);
                self.epoch = request.epoch;
                self.acked = 0;
            }
            return ack(0);
        }
        if self.stream != Some(stream) || self.epoch != request.epoch || request.items.is_empty() {
            return gap();
        }
        let items = &request.items;
        let mut previous: Option<u64> = None;
        for item in items {
            if previous.is_some_and(|seq| seq.checked_add(1) != Some(item.seq)) {
                return gap();
            }
            if !event_shape(&item.event)
                || item.to.iter().collect::<BTreeSet<_>>().len() != item.to.len()
            {
                return Err(Error::Malformed);
            }
            previous = Some(item.seq);
        }
        let last = previous.ok_or(Error::Malformed)?;
        let start = items.partition_point(|item| item.seq <= self.acked);
        if let Some(first) = items.get(start) {
            if self.acked.checked_add(1) != Some(first.seq) {
                return gap();
            }
            if !enqueue(Delivery::Items(&items[start..])) {
                return Err(Error::Unavailable);
            }
            self.acked = last;
        }
        ack(last)
    }
}
