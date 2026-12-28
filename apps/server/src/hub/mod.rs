use crate::api::access::switches::On;
use crate::ws::calls::CallRight;
use rchat_place::presence::Showing;
use rchat_settings::features::Calls;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::warn;

use crate::fanout::{Channels, Inbox, Router, Topic};
use crate::infrastructure::placement::sockets::{
    Id as GroupPosition, Position, Registry as GroupRegistry,
};
use crate::limits::bucket::{Keyed, Policy};
use crate::ws::{CallKind, WsEvent};

mod feed;
mod limits;
mod link;
mod replica;

pub use feed::Feed;
use feed::{FeedTx, feed};
use limits::{Pacing, connect_policy, signal_burst_for, signal_policy};
use link::{Link, Posted, Reply, Resolved, Store, late_purge};

pub use limits::{
    ACCEPT_BURST, ACCEPT_EVERY, AUDIO_BURST, AUDIO_EVERY, AUTH_WAIT, AddrSlot, CALL_BURST,
    CALL_EVERY, CONNECT_BURST, CONNECTS_PER_MINUTE, CONNS_PER_USER, DM_CALL_BURST, DM_CALL_EVERY,
    GUESTS_MAX, GUESTS_PER_IP, Limits, PACED_USERS_MAX, SIGNAL_BURST, SIGNAL_BYTES_PER_SEC,
    SOCKETS_PER_IP, TYPING_USER_BURST, TYPING_USER_EVERY, VOICE_BURST, VOICE_EVERY,
};
/// Why a realtime socket was not counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotRefused {
    /// This instance holds `sockets_max` sockets.
    Instance,
    Draining,
    /// The address holds `sockets_per_ip` sockets on this instance.
    Address,
}

pub use replica::{
    Aftermath, Applied, Audio, CallEnd, CopyNote, Envelope, Op, Outcome, P2pDrop, PlacementChange,
    Purge, Replica, RoomControl, Scope,
};

pub const DEAD_AFTER_MS: i64 = 30_000;
pub const PRESENCE_GRACE_MS: i64 = 10_000;
pub const PRESENCE_SERVERS_MAX: usize = 1000;
// Coming back online (after appear offline, or a dark or closed spell) is allowed
// `SHOW_BURST` times at once, then once per `SHOW_EVERY_MS`; a show past that waits and the
// state at the end wins. Going offline by appear offline is never delayed.
pub const SHOW_BURST: i64 = 4;
pub const SHOW_EVERY_MS: i64 = PRESENCE_GRACE_MS;
const REANNOUNCE_EVERY: Duration = Duration::from_secs(10);
const GAPS_KEPT: usize = 32;
const OUT_CAP: usize = 10_000;
const PENDING_CAP: usize = 50_000;
pub const CALL_TIMEOUT: Duration = match cfg!(test) {
    true => Duration::from_secs(2),
    false => Duration::from_secs(10),
};
pub const READ_FLUSH: Duration = Duration::from_millis(500);
pub const RELEASE_BURST: u32 = 30;
pub const RELEASE_EVERY: Duration = Duration::from_secs(2);
// Unconfirmed RTC signals kept for a repost, per call or voice room; older ones are dropped.
const SIGNALS_PENDING: usize = 64;
const SIGNAL_CALLS_MAX: usize = 1024;

static DROPPED: AtomicU64 = AtomicU64::new(0);

pub fn owner(conn: u64) -> u32 {
    (conn >> 32) as u32
}

fn now_ms() -> i64 {
    crate::clock::Clock::system().unix_ms()
}

/// A voice room someone is in: the address a guest came from (`budget::group`), and whether
/// staff muted it there.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSeat {
    pub channel_id: i64,
    pub addr: Option<String>,
    pub hushed: bool,
}

/// Why a guest can't join a server's voice for `left_ms` more: staff took it out.
pub fn voice_blocked_text(left_ms: i64) -> String {
    let secs = (left_ms.max(1) + 999) / 1000;
    let left = match secs {
        1 => "1 second".to_string(),
        2..60 => format!("{secs} seconds"),
        _ => match (secs + 59) / 60 {
            1 => "1 minute".to_string(),
            mins => format!("{mins} minutes"),
        },
    };
    format!("{}. Try again in {left}", crate::ws::REMOVED_BY_STAFF)
}

#[derive(Debug)]
pub(crate) enum VoiceJoinError {
    Full,
    Blocked(i64),
    Unavailable,
}

impl VoiceJoinError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Full => "This channel is full".into(),
            Self::Blocked(left) => voice_blocked_text(left),
            Self::Unavailable => "Realtime service unavailable".into(),
        }
    }
}

pub fn stream_pos(id: &str) -> (u64, u64) {
    let (ms, seq) = id.split_once('-').unwrap_or((id, "0"));
    (ms.parse().unwrap_or(0), seq.parse().unwrap_or(0))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Epoch {
    pub count: u64,
    pub lossy: u64,
}

struct Inner {
    instance: u32,
    tx: broadcast::Sender<WsEvent>,
    store: Mutex<Store>,
    order: Mutex<()>,
    router: Router,
    channels: Channels,
    protections: crate::api::two_factor::requirements::SessionCache,
    conns: AtomicU64,
    oauth_generation: AtomicU64,
    placement: crate::infrastructure::placement::Runtime,
    group_sockets: Arc<GroupRegistry>,
    link: Option<Link>,
    epoch: watch::Sender<Epoch>,
    settings: watch::Sender<u64>,
    aftermath: FeedTx<Aftermath>,
    aftermath_rx: Mutex<Option<Feed<Aftermath>>>,
    shown: FeedTx<(String, bool)>,
    shown_rx: Mutex<Option<Feed<(String, bool)>>>,
    release: Keyed,
    connects: Keyed,
    pacing: Pacing,
    addrs: Mutex<HashMap<IpAddr, (usize, usize)>>,
    guests: AtomicUsize,
    sockets: AtomicUsize,
    batch_lag: AtomicU64,
    drain: watch::Sender<Option<Instant>>,
    empty: tokio::sync::Notify,
    limits: Mutex<Limits>,
    auth_wait: Mutex<Duration>,
    reannounced: Mutex<(Option<Instant>, bool)>,
    tap: std::sync::OnceLock<mpsc::Sender<WsEvent>>,
}

enum Waited {
    Got(Outcome),
    TimedOut,
}

#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    fn build(link: Option<Link>) -> Hub {
        let (aftermath, aftermath_rx) = feed(0);
        let (shown, shown_rx) = feed(0);
        Hub {
            inner: Arc::new(Inner {
                instance: rand::random(),
                tx: broadcast::channel(1024).0,
                store: Mutex::new(Store {
                    replica: Replica::default(),
                    last_id: String::new(),
                    own: 0,
                    dirty: true,
                }),
                order: Mutex::new(()),
                router: Router::default(),
                channels: Channels::default(),
                protections: Default::default(),
                conns: AtomicU64::new(0),
                oauth_generation: AtomicU64::new(0),
                placement: Default::default(),
                group_sockets: Default::default(),
                link,
                epoch: watch::channel(Epoch::default()).0,
                settings: watch::channel(0).0,
                aftermath,
                aftermath_rx: Mutex::new(Some(aftermath_rx)),
                shown,
                shown_rx: Mutex::new(Some(shown_rx)),
                release: Keyed::new(
                    Policy::every(f64::from(RELEASE_BURST), RELEASE_EVERY),
                    PACED_USERS_MAX,
                ),
                connects: Keyed::new(connect_policy(Limits::default()), PACED_USERS_MAX),
                pacing: Pacing::default(),
                addrs: Mutex::new(HashMap::new()),
                guests: AtomicUsize::new(0),
                sockets: AtomicUsize::new(0),
                batch_lag: AtomicU64::new(0),
                drain: watch::channel(None).0,
                empty: tokio::sync::Notify::new(),
                limits: Mutex::new(Limits::default()),
                auth_wait: Mutex::new(AUTH_WAIT),
                reannounced: Mutex::new((None, false)),
                tap: std::sync::OnceLock::new(),
            }),
        }
    }

    pub fn new() -> Hub {
        Self::build(None)
    }

    pub fn replicated() -> (Hub, mpsc::Receiver<Envelope>) {
        let (out, rx) = mpsc::channel(OUT_CAP);
        let link = Link {
            out,
            seq: Mutex::new(0),
            pending: Mutex::new(BTreeMap::new()),
            publishing: AtomicBool::new(false),
            following: AtomicBool::new(false),
            caught_up: AtomicBool::new(false),
            diverged: AtomicBool::new(false),
            overflow: AtomicBool::new(false),
            reads: Mutex::new(None),
            signals: Mutex::new(HashMap::new()),
        };
        (Self::build(Some(link)), rx)
    }

    pub fn instance(&self) -> u32 {
        self.inner.instance
    }

    pub fn next_conn(&self) -> u64 {
        let seq = self.inner.conns.fetch_add(1, Ordering::Relaxed) & 0xffff_ffff;
        ((self.inner.instance as u64) << 32) | seq
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WsEvent> {
        self.inner.tx.subscribe()
    }

    pub fn open(&self, conn: u64, topics: &HashSet<Topic>) -> Inbox {
        self.inner.router.open(conn, topics)
    }

    pub(crate) fn open_group(&self, conn: u64) -> Inbox {
        self.inner.router.open_for(conn, &HashSet::new(), true)
    }

    pub(crate) fn group_sockets(&self) -> &Arc<GroupRegistry> {
        &self.inner.group_sockets
    }

    /// Only the dispatcher, never a client-supplied id, sets this watermark.
    pub(crate) fn group_position(&self, key: &str) -> Option<GroupPosition> {
        let _order = self.inner.order.lock().unwrap();
        self.placement().streams.position(key)
    }

    pub(crate) fn attach_group(
        &self,
        conn: u64,
        key: &str,
        topics: &HashSet<Topic>,
        added: Vec<String>,
    ) -> Option<GroupPosition> {
        let _order = self.inner.order.lock().unwrap();
        let from = self.placement().streams.position(key)?;
        self.inner.router.reconcile(conn, topics, u64::MAX);
        if !added.is_empty() {
            self.inner.router.group_marker(conn, from, added);
        }
        Some(from)
    }

    pub(crate) fn group_ping(&self, conn: u64, key: &str) -> Option<()> {
        let _order = self.inner.order.lock().unwrap();
        let at = self.placement().streams.position(key)?;
        self.inner.router.group_marker(conn, at, Vec::new());
        Some(())
    }

    pub fn close(&self, conn: u64) {
        self.inner.router.close(conn);
    }

    pub fn listen(&self, conn: u64, topics: &[Topic]) {
        self.inner.router.add(conn, topics);
    }

    pub fn reconcile(&self, conn: u64, want: &HashSet<Topic>, through: u64) {
        self.inner.router.reconcile(conn, want, through);
    }

    pub fn topics(&self, conn: u64) -> HashSet<Topic> {
        self.inner.router.topics(conn)
    }

    pub fn connections(&self) -> usize {
        self.inner.router.connections()
    }

    /// Whether `user` has an open signed-in connection on any instance, whatever they view.
    /// It is true for users who appear offline: callers must check `appear_offline` before
    /// showing it to anyone else. This instance's connections are read from the router, so a
    /// closed one counts as gone at once: unlike server presence, there is no grace here.
    pub fn is_online_anywhere(&self, user: &str) -> bool {
        let me = self.inner.instance;
        self.inner.router.has_user(user)
            || self.replica(|r| {
                r.seen
                    .get(user)
                    .is_some_and(|seen| seen.conns.keys().any(|c| owner(*c) != me))
            })
    }

    /// Whether `user` is shown online on the site: connected anywhere (or inside the offline
    /// grace) and not appearing offline. Friends see this.
    pub fn shown_anywhere(&self, user: &str) -> bool {
        self.replica(|r| r.seen.get(user).is_some_and(|seen| seen.shows()))
    }

    /// Delivers `ev` to this instance's connections only. Each instance sends it itself, for
    /// events every instance derives from the replica.
    pub fn deliver_local(&self, ev: WsEvent) {
        if self.inner.tx.receiver_count() > 0 {
            let _ = self.inner.tx.send(ev.clone());
        }
        self.inner.router.deliver(ev);
    }

    /// Whether `user` has an open connection on this instance.
    pub fn listens_here(&self, user: &str) -> bool {
        self.inner.router.has_user(user)
    }

    pub(crate) fn protections(&self) -> &crate::api::two_factor::requirements::SessionCache {
        &self.inner.protections
    }

    pub fn channels(&self) -> &Channels {
        &self.inner.channels
    }

    pub fn epoch(&self) -> watch::Receiver<Epoch> {
        self.inner.epoch.subscribe()
    }

    /// Counts the `settings_changed` events this process saw, its own and those from the bus.
    pub fn settings_changes(&self) -> watch::Receiver<u64> {
        self.inner.settings.subscribe()
    }

    pub fn is_replicated(&self) -> bool {
        self.inner.link.is_some()
    }

    /// Age of the newest entry in the last nonempty batch, when dispatched. A clock
    /// difference between Redis and this host can affect this gauge.
    pub(crate) fn note_batch(&self, last: &str) {
        let ms = stream_pos(last).0;
        self.inner.batch_lag.store(
            (now_ms().max(0) as u64).saturating_sub(ms),
            Ordering::Relaxed,
        );
    }

    pub(crate) fn batch_lag_ms(&self) -> u64 {
        self.inner.batch_lag.load(Ordering::Relaxed)
    }

    pub fn ready(&self) -> bool {
        self.inner.link.as_ref().is_none_or(|l| {
            l.publishing.load(Ordering::Relaxed)
                && l.following.load(Ordering::Relaxed)
                && l.caught_up.load(Ordering::Relaxed)
                && !l.diverged.load(Ordering::Relaxed)
        })
    }

    fn flag(&self, pick: fn(&Link) -> &AtomicBool, on: bool) {
        if let Some(link) = &self.inner.link {
            pick(link).store(on, Ordering::Relaxed);
        }
    }

    pub fn set_publishing(&self, up: bool) {
        self.flag(|l| &l.publishing, up);
    }

    pub fn set_following(&self, up: bool) {
        self.flag(|l| &l.following, up);
    }

    pub fn set_caught_up(&self, done: bool) {
        self.flag(|l| &l.caught_up, done);
    }

    pub fn set_diverged(&self, gap: bool) {
        self.flag(|l| &l.diverged, gap);
    }

    pub fn resync(&self, lossy: bool) {
        if lossy {
            self.placement().changed();
        }
        self.protections().clear();
        self.inner.channels.clear();
        self.inner.epoch.send_modify(|e| {
            e.count += 1;
            e.lossy += lossy as u64;
        });
    }

    pub fn take_aftermath(&self) -> Option<Feed<Aftermath>> {
        self.inner.aftermath_rx.lock().unwrap().take()
    }

    /// Users who became visible on the site (`true`) or stopped being visible (`false`), in
    /// order, as this instance's replica sees it (`WsEvent::UserShown`, never delivered).
    pub fn take_shown(&self) -> Option<Feed<(String, bool)>> {
        self.inner.shown_rx.lock().unwrap().take()
    }

    fn dispatch(&self, events: Vec<WsEvent>, live: bool) {
        self.dispatch_at(events, live, None);
    }

    fn dispatch_at(&self, events: Vec<WsEvent>, live: bool, source: Option<(Option<&str>, &str)>) {
        for ev in events {
            self.protections().observe(&ev);
            self.inner.channels.observe(&ev);
            if !live {
                continue;
            }
            self.placement().observe(&ev);
            if let WsEvent::UserShown { username, online } = ev {
                self.inner.shown.send((username, online));
                continue;
            }
            if let WsEvent::SettingsChanged { settings: _ } | WsEvent::BrandChanged { brand: _ } =
                ev
            {
                self.inner.settings.send_modify(|n| *n += 1);
            }
            if self.inner.tx.receiver_count() > 0 {
                let _ = self.inner.tx.send(ev.clone());
            }
            let position = source.and_then(|(key, id)| Position::event(&ev, key, id));
            self.inner.router.deliver_at(ev, position);
        }
    }

    fn local(&self, op: Op) -> Outcome {
        let mut store = self.inner.store.lock().unwrap();
        let Applied {
            events,
            outcome,
            purge,
            purged: _,
            evicted,
        } = store.replica.apply(self.inner.instance, op, now_ms());
        let order = self.inner.order.lock().unwrap();
        drop(store);
        self.dispatch(events, true);
        drop(order);
        self.evict(&evicted);
        if !purge.is_empty() {
            self.inner.aftermath.send(Aftermath::Settle(purge));
        }
        outcome
    }

    fn post(&self, op: Op) {
        match &self.inner.link {
            None => {
                self.local(op);
            }
            Some(link) => {
                let mut seq = link.seq.lock().unwrap();
                self.send(link, &mut seq, op, Reply::Forget);
            }
        }
    }

    fn send(&self, link: &Link, seq: &mut u64, op: Op, reply: Reply) {
        if let Op::Broadcast { event } = &op
            && let Some((group, maxlen)) = self.placement().publish_to(event)
            && let Op::Broadcast { event } = op
        {
            let waiter = match reply {
                Reply::Forget => None,
                Reply::Waiter(tx) => Some(tx),
            };
            let gseq = self.placement().streams.next(&group, waiter);
            let env = Envelope {
                origin: self.instance(),
                seq: gseq,
                op: Op::GroupBroadcast {
                    group: group.clone(),
                    maxlen,
                    event,
                },
            };
            if link.out.try_send(env).is_err() {
                self.placement()
                    .streams
                    .confirm(&group, gseq, Outcome::Lost);
                link.overflow.store(true, Ordering::Relaxed);
            }
            return;
        }
        *seq += 1;
        let keep = match reply {
            Reply::Forget => op.repostable(),
            Reply::Waiter(_) => true,
        };
        if keep {
            let mut pending = link.pending.lock().unwrap();
            if let Some(key) = op.signal_key() {
                let mut signals = link.signals.lock().unwrap();
                if signals.len() >= SIGNAL_CALLS_MAX {
                    signals.retain(|_, kept| kept.iter().any(|s| pending.contains_key(s)));
                }
                let kept = signals.entry(key).or_default();
                kept.retain(|s| pending.contains_key(s));
                while kept.len() >= SIGNALS_PENDING {
                    if let Some(old) = kept.pop_front() {
                        pending.remove(&old);
                    }
                }
                kept.push_back(*seq);
            }
            while pending.len() >= PENDING_CAP {
                let Some((_, evicted)) = pending.pop_first() else {
                    break;
                };
                if let Reply::Waiter(waiter) = evicted.reply {
                    let _ = waiter.send(Outcome::Lost);
                }
                link.overflow.store(true, Ordering::Relaxed);
            }
            pending.insert(
                *seq,
                Posted {
                    op: op.clone(),
                    reply,
                },
            );
        }
        let env = Envelope {
            origin: self.inner.instance,
            seq: *seq,
            op,
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = link.out.try_send(env) {
            let n = DROPPED.fetch_add(1, Ordering::Relaxed);
            if n.is_multiple_of(1000) {
                warn!(
                    "realtime publish queue is full ({OUT_CAP} ops); dropped {} op(s) so far, they are reposted or re-announced once the bus recovers",
                    n + 1
                );
            }
        }
    }

    fn settle_own<F: FnMut(u64, &Op) -> Option<Outcome>>(
        &self,
        link: &Link,
        through: u64,
        applied: F,
    ) {
        let mut seq = link.seq.lock().unwrap();
        let Resolved {
            reposts,
            retry,
            late,
        } = link.resolve(link.take_through(through), applied);
        for op in retry {
            warn!("a realtime cleanup op was lost on the bus; posting it again");
            let (waiter, _) = oneshot::channel();
            self.send(link, &mut seq, op, Reply::Waiter(waiter));
        }
        if !reposts.is_empty() {
            let (now, checked): (Vec<Op>, Vec<Op>) =
                reposts.into_iter().partition(|op| op.hoster().is_some());
            warn!(
                "{} realtime ops were lost on the bus; posting them again ({} after a database check)",
                now.len() + checked.len(),
                checked.len()
            );
            for op in now {
                self.send(link, &mut seq, op, Reply::Forget);
            }
            if !checked.is_empty() {
                self.inner.aftermath.send(Aftermath::Repost(checked));
            }
        }
        drop(seq);
        for (op, outcome) in late {
            let purge = late_purge(op, outcome);
            if !purge.is_empty() {
                self.inner.aftermath.send(Aftermath::Settle(purge));
            }
        }
    }

    async fn call(&self, op: Op) -> Waited {
        let link = match &self.inner.link {
            None => return Waited::Got(self.local(op)),
            Some(link) => link,
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut seq = link.seq.lock().unwrap();
            self.send(link, &mut seq, op, Reply::Waiter(tx));
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(outcome)) => Waited::Got(outcome),
            Ok(Err(_)) => Waited::Got(Outcome::Done),
            Err(_) => Waited::TimedOut,
        }
    }

    async fn ask(&self, op: Op) -> Outcome {
        match self.call(op).await {
            Waited::Got(outcome) => outcome,
            Waited::TimedOut => {
                warn!("realtime bus did not confirm an op in time");
                Outcome::Lost
            }
        }
    }

    async fn call_applied(&self, op: Op) -> Outcome {
        loop {
            match self.call(op.clone()).await {
                Waited::Got(Outcome::Lost) => {
                    warn!("realtime op was lost on the bus, posting it again")
                }
                Waited::Got(outcome) => return outcome,
                Waited::TimedOut => {
                    warn!(
                        "realtime bus did not confirm a cleanup op in time; it finishes once the bus recovers"
                    );
                    return Outcome::Done;
                }
            }
        }
    }

    pub fn ingest(&self, id: &str, env: Envelope, live: bool) {
        let link = match &self.inner.link {
            Some(link) => link,
            None => return,
        };
        let Envelope { origin, seq, op } = env;
        let mine = origin == self.inner.instance;
        let (t_ms, _) = stream_pos(id);
        let mut store = self.inner.store.lock().unwrap();
        store.last_id = id.to_string();
        if !store.replica.admit(origin, seq) {
            return;
        }
        if !mine && (live || t_ms as i64 >= now_ms().saturating_sub(120_000)) {
            self.placement()
                .note_origin(origin, &op, (t_ms / 1000) as i64);
        }
        if let Op::Placement { change } = &op {
            self.placement().notice(change, (t_ms / 1000) as i64);
        }
        let skipped = mine && seq > store.own + 1;
        if mine {
            store.own = store.own.max(seq);
        }
        let beat = matches!(op, Op::Heartbeat);
        let reannounce = matches!(op, Op::Reannounce);
        if !mine && matches!(op, Op::OauthKeysChanged) {
            self.inner.oauth_generation.fetch_add(1, Ordering::Release);
        }
        let Applied {
            events,
            outcome,
            purge,
            purged,
            evicted,
        } = store.replica.apply(origin, op, t_ms as i64);
        store.dirty |= !beat || !events.is_empty() || !purged.is_empty();
        let order = self.inner.order.lock().unwrap();
        drop(store);
        self.dispatch_at(events, live, Some((None, id)));
        drop(order);
        self.evict(&evicted);
        if reannounce && live {
            self.reannounce();
        }
        if mine {
            let mut outcome = Some(outcome);
            self.settle_own(link, seq, |s, _| match s == seq {
                true => outcome.take(),
                false => None,
            });
            if !purge.is_empty() {
                self.inner.aftermath.send(Aftermath::Settle(purge));
            }
            if link.overflow.swap(false, Ordering::Relaxed) {
                warn!("realtime ops were dropped while the bus was unreachable; resyncing clients");
                self.resync(true);
            }
        }
        if skipped {
            warn!("realtime ops before {seq} from this instance were lost; re-announcing");
            self.resync(false);
        }
        if live && purged.contains(&self.inner.instance) {
            self.resync(false);
        }
    }

    pub fn snapshot_state(&self, force: bool) -> Option<(String, Replica)> {
        let mut store = self.inner.store.lock().unwrap();
        let gap = self
            .inner
            .link
            .as_ref()
            .is_some_and(|l| l.diverged.load(Ordering::Relaxed));
        if store.last_id.is_empty() || gap || !(force || store.dirty) {
            return None;
        }
        store.dirty = false;
        Some((store.last_id.clone(), store.replica.detached()))
    }

    pub fn mark_dirty(&self) {
        self.inner.store.lock().unwrap().dirty = true;
    }

    pub fn snapshot(&self) -> Option<(String, String)> {
        let (id, replica) = self.snapshot_state(true)?;
        serde_json::to_string(&replica).ok().map(|json| (id, json))
    }

    pub fn restore(&self, last_id: &str, json: &str) -> serde_json::Result<()> {
        let replica: Replica = serde_json::from_str(json)?;
        let legacy = replica.legacy;
        let me = self.inner.instance;
        let applied = replica.peers.get(&me).map_or(0, |p| p.seq);
        let mut store = self.inner.store.lock().unwrap();
        let before = std::mem::replace(&mut store.replica, replica);
        store.last_id = last_id.to_string();
        store.own = store.own.max(applied);
        store.dirty = true;
        self.inner.channels.clear();
        let after = &store.replica;
        if let Some(link) = &self.inner.link {
            self.settle_own(link, applied, |seq, op| match after.kept(me, seq) {
                true => after.recovered(&before, me, op),
                false => None,
            });
        }
        drop(store);
        if legacy {
            warn!(
                "restored a realtime snapshot from an older version; asking every instance to announce its connections again"
            );
            self.post(Op::Reannounce);
        }
        Ok(())
    }

    fn evict(&self, conns: &[u64]) {
        for conn in conns {
            if owner(*conn) == self.inner.instance {
                self.inner.router.evict(*conn);
            }
        }
    }

    // Every connection on this instance announces itself again. Repeated requests within
    // `REANNOUNCE_EVERY` are folded into one more at its end.
    fn reannounce(&self) {
        let now = Instant::now();
        let mut at = self.inner.reannounced.lock().unwrap();
        let wait = match at.0 {
            Some(last) if now.duration_since(last) < REANNOUNCE_EVERY => {
                REANNOUNCE_EVERY - now.duration_since(last)
            }
            _ => {
                at.0 = Some(now);
                drop(at);
                self.resync(false);
                return;
            }
        };
        if std::mem::replace(&mut at.1, true) {
            return;
        }
        drop(at);
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.inner.reannounced.lock().unwrap().1 = false;
            return;
        };
        let hub = self.clone();
        rt.spawn(async move {
            tokio::time::sleep(wait).await;
            *hub.inner.reannounced.lock().unwrap() = (Some(Instant::now()), false);
            hub.resync(false);
        });
    }

    /// Tells the other copies what this one runs and which root keys it holds.
    pub fn announce_copy(&self, seal: bool, bus: bool, keks: Vec<String>) {
        if self.is_replicated() {
            self.post(Op::Copy {
                build: env!("CARGO_PKG_VERSION").to_owned(),
                seal,
                bus,
                protobuf: true,
                keks,
                identity: crate::api::two_factor::IDENTITY_LEVEL,
                placement: self.placement().level(),
            });
        }
    }

    /// The last announcement of every other live copy, `None` for a copy that made none.
    pub fn other_copies(&self) -> Vec<Option<CopyNote>> {
        let store = self.inner.store.lock().unwrap();
        store.replica.copies(self.inner.instance)
    }

    /// Check the current peers on each publish batch. A new origin, a stale
    /// announcement or a replay in progress all require legacy writes.
    pub(crate) fn bus_protobuf(&self) -> bool {
        self.ready()
            && self
                .inner
                .store
                .lock()
                .unwrap()
                .replica
                .copy_notes(self.instance())
                .all(|note| note.is_some_and(|note| note.protobuf))
    }

    pub(crate) fn placement(&self) -> &crate::infrastructure::placement::Runtime {
        &self.inner.placement
    }

    pub(crate) fn placement_changed(&self, change: PlacementChange) {
        self.post(Op::Placement { change });
    }

    /// Group events have no replica effects and never advance its clock.
    pub(crate) fn deliver_group(&self, key: &str, id: &str, event: WsEvent) {
        let _order = self.inner.order.lock().unwrap();
        self.dispatch_at(vec![event], true, Some((Some(key), id)));
        self.placement().streams.advance(key, id.to_owned());
    }

    pub(crate) fn group_gap(&self, key: &str) {
        let servers = self.placement().affected_servers(key);
        let _order = self.inner.order.lock().unwrap();
        self.inner.router.lag_servers(&servers);
    }

    pub(crate) fn oauth_generation(&self) -> u64 {
        self.inner.oauth_generation.load(Ordering::Acquire)
    }

    /// Invalidate this copy immediately and announce the change to all peers.
    /// This operation carries no key data and never reaches WebSocket clients.
    pub(crate) fn oauth_keys_changed(&self) {
        self.inner.oauth_generation.fetch_add(1, Ordering::Release);
        if self.is_replicated() {
            self.post(Op::OauthKeysChanged);
        }
    }

    pub fn heartbeat(&self) {
        if self.is_replicated() {
            self.post(Op::Heartbeat);
        }
    }

    /// Ends the offline grace of users whose time is up. Replicated hubs do it on every op
    /// (heartbeats keep them coming), so this only acts without a bus.
    pub fn tick(&self) {
        if !self.is_replicated() {
            self.local(Op::Heartbeat);
        }
    }

    #[cfg(test)]
    fn pending_len(&self) -> (usize, bool) {
        let link = self.inner.link.as_ref().expect("replicated");
        (
            link.pending.lock().unwrap().len(),
            link.overflow.load(Ordering::Relaxed),
        )
    }

    #[cfg(test)]
    pub(crate) fn expire_presence(&self) {
        let mut store = self.inner.store.lock().unwrap();
        let mut evs = Vec::new();
        let t = store.replica.clock.max(now_ms()) + PRESENCE_GRACE_MS;
        store.replica.expire(t, &mut evs);
        let order = self.inner.order.lock().unwrap();
        drop(store);
        self.dispatch(evs, true);
        drop(order);
    }

    pub async fn flush(&self) {
        if self.is_replicated() {
            self.call(Op::Heartbeat).await;
        }
    }

    pub async fn depart(&self) -> Option<Purge> {
        if !self.is_replicated() {
            return None;
        }
        match self.call_applied(Op::Depart).await {
            Outcome::Departed(purge) => Some(purge),
            _ => None,
        }
    }

    pub fn coalesce_reads(&self) {
        if let Some(link) = &self.inner.link {
            link.reads.lock().unwrap().get_or_insert_default();
        }
    }

    pub fn flush_reads(&self) {
        let Some(link) = &self.inner.link else {
            return;
        };
        let batch = match link.reads.lock().unwrap().as_mut() {
            Some(reads) => std::mem::take(reads),
            None => return,
        };
        for ((username, scope), (last_read, pings_until)) in batch {
            self.post(Op::Broadcast {
                event: WsEvent::ReadUpdated {
                    username,
                    scope,
                    last_read,
                    pings_until,
                },
            });
        }
    }

    /// Sends a copy of every event this process broadcasts (not those replicated from other
    /// processes) to `tx`, when `wanted` says so. Full taps drop events. Set once.
    pub fn set_tap(&self, tx: mpsc::Sender<WsEvent>) {
        let _ = self.inner.tap.set(tx);
    }

    fn tapped(&self, ev: &WsEvent) {
        if let Some(tx) = self.inner.tap.get()
            && crate::api::webhooks::wanted(ev)
            && tx.try_send(ev.clone()).is_err()
        {
            tracing::warn!("outgoing webhook queue is full; an event was dropped");
        }
    }

    pub fn broadcast(&self, ev: WsEvent) {
        if self.inner.link.is_some() {
            self.protections().observe(&ev);
            if let WsEvent::SiteAdminChanged {
                username: Some(name),
                ..
            } = &ev
            {
                self.inner.router.notify_local_user(name, &ev);
            }
        }
        self.tapped(&ev);
        if let (
            WsEvent::ReadUpdated {
                username,
                scope,
                last_read,
                pings_until,
            },
            Some(link),
        ) = (&ev, &self.inner.link)
            && let Some(reads) = link.reads.lock().unwrap().as_mut()
        {
            let at = reads
                .entry((username.clone(), scope.clone()))
                .or_insert((*last_read, *pings_until));
            *at = (at.0.max(*last_read), at.1.max(*pings_until));
            return;
        }
        self.post(Op::Broadcast { event: ev });
    }

    pub async fn broadcast_confirmed(&self, ev: WsEvent) -> bool {
        if self.inner.link.is_some() {
            self.protections().observe(&ev);
        }
        self.tapped(&ev);
        !matches!(self.ask(Op::Broadcast { event: ev }).await, Outcome::Lost)
    }

    #[cfg(test)]
    pub async fn voice_join(
        &self,
        user: &str,
        conn: u64,
        server: &str,
        channel_id: i64,
    ) -> Vec<CallEnd> {
        self.voice_join_capped(user, conn, server, channel_id, 0)
            .await
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub async fn voice_join_capped(
        &self,
        user: &str,
        conn: u64,
        server: &str,
        channel_id: i64,
        cap: usize,
    ) -> Result<Vec<CallEnd>, String> {
        self.join_room(
            user,
            conn,
            (server, channel_id),
            cap,
            None,
            Audio::default(),
        )
        .await
        .map_err(VoiceJoinError::message)
    }

    /// `voice_join_capped`, with what the user says about their own `audio` from the start.
    pub(crate) async fn voice_join_with(
        &self,
        _on: &On<'_, Calls>,
        user: &str,
        conn: u64,
        (server, channel_id): (&str, i64),
        cap: usize,
        audio: Audio,
    ) -> Result<Vec<CallEnd>, VoiceJoinError> {
        self.join_room(user, conn, (server, channel_id), cap, None, audio)
            .await
    }

    /// `voice_join_capped` for the guest connection named `name`, from `addr`: refused while
    /// staff keep that name or address out of the server's voice.
    #[cfg(test)]
    pub async fn guest_voice_join(
        &self,
        name: &str,
        conn: u64,
        server: &str,
        channel_id: i64,
        cap: usize,
        addr: Option<IpAddr>,
    ) -> Result<Vec<CallEnd>, String> {
        self.guest_join_with(
            &On::fixture(),
            (name, addr),
            conn,
            (server, channel_id),
            cap,
            Audio::default(),
        )
        .await
        .map_err(VoiceJoinError::message)
    }

    /// `guest_voice_join`, with what the guest says about its own `audio` from the start.
    pub(crate) async fn guest_join_with(
        &self,
        _on: &On<'_, Calls>,
        (name, addr): (&str, Option<IpAddr>),
        conn: u64,
        (server, channel_id): (&str, i64),
        cap: usize,
        audio: Audio,
    ) -> Result<Vec<CallEnd>, VoiceJoinError> {
        let addr = addr.map(|a| crate::api::budget::group(a).to_string());
        self.join_room(name, conn, (server, channel_id), cap, addr, audio)
            .await
    }

    async fn join_room(
        &self,
        user: &str,
        conn: u64,
        (server, channel_id): (&str, i64),
        cap: usize,
        addr: Option<String>,
        audio: Audio,
    ) -> Result<Vec<CallEnd>, VoiceJoinError> {
        let Audio {
            muted,
            deafened,
            camera: _,
            screen: _,
        } = audio;
        let op = Op::VoiceJoin {
            user: user.to_string(),
            conn,
            server: server.to_string(),
            channel_id,
            cap,
            addr,
            muted,
            deafened,
        };
        match self.ask(op).await {
            Outcome::Ends(ends) => Ok(ends),
            Outcome::Full => Err(VoiceJoinError::Full),
            Outcome::Blocked(left) => Err(VoiceJoinError::Blocked(left)),
            Outcome::Lost => Err(VoiceJoinError::Unavailable),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn voice_leave(&self, user: &str) {
        let op = Op::VoiceLeave {
            user: user.to_string(),
        };
        self.call_applied(op).await;
    }

    /// What `user` says about their own `audio` for the voice seat its connection `conn` holds.
    /// Without a seat it does nothing.
    pub fn voice_audio(&self, user: &str, conn: u64, audio: Audio) {
        if self.replica(|r| r.seat_of(user, conn)).is_none() {
            return;
        }
        let Audio {
            muted,
            deafened,
            camera,
            screen,
        } = audio;
        self.post(Op::VoiceAudio {
            user: user.to_string(),
            conn,
            muted,
            deafened,
            camera,
            screen,
        });
    }

    pub(crate) fn stage_live(&self, channel: i64) -> bool {
        self.replica(|r| r.rooms.get(&channel).is_some_and(|room| room.stage.live))
    }

    pub(crate) fn live_event(&self, channel: i64) -> Option<i64> {
        self.replica(|r| r.rooms.get(&channel).and_then(|room| room.stage.event_id))
    }

    /// Apply a hosted stage command for a user already seated in `channel_id`.
    pub fn voice_stage(&self, user: &str, channel_id: i64, action: rchat_wire::VoiceStageAction) {
        if !self.replica(|r| r.seated(channel_id, user)) {
            return;
        }
        self.post(Op::VoiceStage {
            user: user.to_string(),
            channel_id,
            action,
        });
    }

    /// Whether the hosted room currently allows this seat to publish microphone audio. Open
    /// rooms allow everyone. A stage only allows the speakers tracked in the shared stage state.
    pub fn stage_can_send_audio(&self, channel_id: i64, user: &str) -> bool {
        self.replica(|r| r.stage_can_send_audio(channel_id, user))
    }

    /// The voice channel of the seat connection `conn` of `user` holds.
    pub fn seat_of(&self, user: &str, conn: u64) -> Option<i64> {
        self.replica(|r| r.seat_of(user, conn))
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub async fn call_start(
        &self,
        user: &str,
        conn: u64,
        dm_id: i64,
        dm_users: Vec<String>,
        kind: CallKind,
        video: bool,
        log_id: i64,
        peer_id: Option<String>,
    ) -> Result<(), String> {
        let side = (peer_id, Vec::new());
        self.call_start_from(
            user,
            conn,
            dm_id,
            dm_users,
            (&CallRight::fixture(kind), video),
            log_id,
            side,
        )
        .await
    }

    // `side` is the caller's tab peer id and the relay hosts it declared.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn call_start_from(
        &self,
        user: &str,
        conn: u64,
        dm_id: i64,
        dm_users: Vec<String>,
        (on, video): (&CallRight<'_>, bool),
        log_id: i64,
        (peer_id, relays): (Option<String>, Vec<String>),
    ) -> Result<(), String> {
        let op = Op::CallStart {
            user: user.to_string(),
            conn,
            dm_id,
            dm_users,
            kind: on.kind(),
            video,
            log_id,
            call_id: crate::identity::random_id(),
            peer_id,
            relays,
        };
        match self.ask(op).await {
            Outcome::Started(res) => res,
            _ => Err("Realtime service unavailable".to_string()),
        }
    }

    #[cfg(test)]
    pub async fn call_accept(
        &self,
        user: &str,
        conn: u64,
        dm_id: i64,
        peer_id: Option<String>,
    ) -> Result<(i64, Vec<String>), String> {
        let kind = self
            .call_kind(dm_id)
            .ok_or_else(|| "No incoming call".to_string())?;
        self.call_accept_from(
            &CallRight::fixture(kind),
            user,
            conn,
            dm_id,
            (peer_id, Vec::new()),
        )
        .await
    }

    pub(crate) async fn call_accept_from(
        &self,
        on: &CallRight<'_>,
        user: &str,
        conn: u64,
        dm_id: i64,
        (peer_id, relays): (Option<String>, Vec<String>),
    ) -> Result<(i64, Vec<String>), String> {
        let op = Op::CallAccept {
            kind: Some(on.kind()),
            user: user.to_string(),
            conn,
            dm_id,
            peer_id,
            relays,
        };
        match self.ask(op).await {
            Outcome::Accepted(res) => res,
            _ => Err("Realtime service unavailable".to_string()),
        }
    }

    pub async fn call_end(&self, user: &str, dm_id: i64) -> Result<CallEnd, String> {
        let op = Op::CallEnd {
            user: user.to_string(),
            dm_id,
        };
        match self.ask(op).await {
            Outcome::Ended(res) => res,
            _ => Err("Realtime service unavailable".to_string()),
        }
    }

    fn replica<R>(&self, read: impl FnOnce(&Replica) -> R) -> R {
        read(&self.inner.store.lock().unwrap().replica)
    }

    pub fn rtc_shared(
        &self,
        a: &str,
        b: &str,
        channel_id: Option<i64>,
        dm_id: Option<i64>,
    ) -> bool {
        self.replica(|r| r.rtc_shared(a, b, channel_id, dm_id))
    }

    pub fn in_p2p_call(&self, a: &str, b: &str) -> bool {
        self.replica(|r| r.in_p2p_call(a, b))
    }

    /// The other people of the call of DM `dm_id` (also the ones it rings), when `user` is in
    /// it, ringing or answered.
    pub fn call_others(&self, dm_id: i64, user: &str) -> Option<Vec<String>> {
        self.replica(|r| {
            let call = r.calls.get(&dm_id)?;
            call.occupants
                .iter()
                .any(|(u, _)| u == user)
                .then(|| call.people().into_iter().filter(|u| u != user).collect())
        })
    }

    /// Whether the call of DM `dm_id` was offered end-to-end encrypted.
    pub fn call_encrypted(&self, dm_id: i64) -> bool {
        self.replica(|r| {
            r.calls
                .get(&dm_id)
                .is_some_and(|c| crate::e2ee::calls::encrypted(&c.kept))
        })
    }

    /// The encrypted call frames kept for joiners of the call of DM `dm_id`.
    pub fn kept_frames(&self, dm_id: i64) -> Vec<crate::e2ee::calls::Kept> {
        self.replica(|r| {
            r.calls
                .get(&dm_id)
                .map(|c| c.kept.clone())
                .unwrap_or_default()
        })
    }

    /// The kind of the call in DM `dm_id`, while there is one.
    pub fn call_kind(&self, dm_id: i64) -> Option<CallKind> {
        self.replica(|r| r.calls.get(&dm_id).map(|c| c.kind))
    }

    #[cfg(test)]
    pub fn call_relays(&self, dm_id: i64) -> Option<Vec<(String, Vec<String>)>> {
        self.replica(|r| r.calls.get(&dm_id).map(|c| c.relays.clone()))
    }

    /// The servers with a voice room in use.
    pub fn room_servers(&self) -> Vec<String> {
        self.replica(|r| {
            r.index
                .server_rooms
                .iter()
                .filter(|(_, rooms)| !rooms.is_empty())
                .map(|(server, _)| server.clone())
                .collect()
        })
    }

    /// The voice rooms `user` is in, with their servers.
    pub fn rooms_of(&self, user: &str) -> Vec<(i64, String)> {
        self.replica(|r| {
            r.rooms_of(user)
                .into_iter()
                .filter_map(|cid| r.rooms.get(&cid).map(|room| (cid, room.server.clone())))
                .collect()
        })
    }

    /// Whether `user` is in the voice room `channel_id` of `server` now.
    /// The voice channels `user` is in.
    pub fn voice_rooms_of(&self, user: &str) -> Vec<i64> {
        self.replica(|r| r.rooms_of(user))
    }

    pub fn in_room(&self, server: &str, channel_id: i64, user: &str) -> bool {
        self.replica(|r| r.in_room(server, channel_id, user))
    }

    /// Whether `user` has joined the answered RTC call in DM `dm_id` (see `rtc_shared`).
    pub fn in_active_call(&self, dm_id: i64, user: &str) -> bool {
        self.replica(|r| r.in_active_call(dm_id, user))
    }

    /// The server of the voice room `channel_id`, while anyone is in it.
    pub fn room_server(&self, channel_id: i64) -> Option<String> {
        self.replica(|r| r.rooms.get(&channel_id).map(|room| room.server.clone()))
    }

    pub async fn drop_conn(&self, user: &str, conn: u64) -> (Vec<CallEnd>, P2pDrop) {
        let op = Op::DropConn {
            user: user.to_string(),
            conn,
        };
        match self.call_applied(op).await {
            Outcome::Dropped(ends, drop) => (ends, drop),
            _ => (Vec::new(), P2pDrop::Kept),
        }
    }

    pub async fn sweep_voice(&self, idle: i64) -> Vec<CallEnd> {
        match self.ask(Op::SweepVoice { idle }).await {
            Outcome::Ends(ends) => ends,
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn set_p2p(&self, user: &str, conn: u64, peer_id: String, ids: Vec<String>) {
        self.set_p2p_relayed(user, conn, peer_id, ids, BTreeMap::new());
    }

    pub fn set_p2p_relayed(
        &self,
        user: &str,
        conn: u64,
        peer_id: String,
        ids: Vec<String>,
        relays: BTreeMap<String, Vec<String>>,
    ) {
        self.post(Op::SetP2p {
            user: user.to_string(),
            conn,
            peer_id,
            ids,
            relays,
        });
    }

    // The ids `user` hosts across all their tabs.
    pub fn p2p_ids(&self, user: &str) -> Option<Vec<String>> {
        self.replica(|r| {
            let mut ids: Vec<String> = Vec::new();
            for id in r.p2p.get(user)?.values().flat_map(|h| h.ids.iter()) {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            Some(ids)
        })
    }

    // The peer id of the newest tab of `user` that hosts the file `id`, and the relay hosts
    // that tab declared for it.
    pub fn p2p_host_of(&self, user: &str, id: &str) -> Option<(String, Vec<String>)> {
        self.replica(|r| {
            r.p2p
                .get(user)?
                .values()
                .rev()
                .find(|h| h.ids.iter().any(|x| x == id))
                .map(|h| {
                    (
                        h.peer_id.clone(),
                        h.relays.get(id).cloned().unwrap_or_default(),
                    )
                })
        })
    }

    // Peer id requests for downloads: a burst of RELEASE_BURST, then one every RELEASE_EVERY,
    // per user and per process.
    pub fn release_ok(&self, user: &str) -> bool {
        self.inner.release.take(user, 1.0, Instant::now())
    }

    /// Whether `user` may open another realtime connection now: within the burst and rate
    /// both on this instance and across the cluster. The cluster part reads the connections
    /// the replica has seen open, against the replica clock (the last op, at most a heartbeat
    /// old), and starts over once the user has been offline past the grace.
    pub fn connect_ok(&self, user: &str) -> bool {
        let Limits {
            conns_per_user: _,
            connect_burst,
            connect_every,
            sockets_per_ip: _,
            guests_per_ip: _,
            guests_max: _,
            voice_room_max: _,
            inbox_frames: _,
            channel_slots: _,
            paced_users_max: _,
            aftermath_max: _,
            shown_max: _,
            sockets_max: _,
        } = self.limits();
        let every = connect_every.as_millis() as i64;
        let (opened, clock) =
            self.replica(|r| (r.seen.get(user).map_or(0, |seen| seen.opened), r.clock));
        if opened.saturating_sub((i64::from(connect_burst) - 1) * every) > clock {
            return false;
        }
        self.inner.connects.take(user, 1.0, Instant::now())
    }

    pub fn limits(&self) -> Limits {
        *self.inner.limits.lock().unwrap()
    }

    /// Publish the deadline under the admission lock. A request either owns a live
    /// slot before shutdown or sees the refusal, even during a WebSocket upgrade.
    pub(crate) fn begin_drain(&self, deadline: Instant) {
        let _guard = self.inner.addrs.lock().unwrap();
        self.inner.drain.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            *current = Some(deadline);
            true
        });
    }

    pub(crate) fn draining(&self) -> bool {
        self.inner.drain.borrow().is_some()
    }

    pub(crate) fn drain_deadline(&self) -> watch::Receiver<Option<Instant>> {
        self.inner.drain.subscribe()
    }

    pub(crate) fn sockets(&self) -> usize {
        self.inner.sockets.load(Ordering::Relaxed)
    }

    pub(crate) async fn wait_for_sockets(&self) {
        while self.sockets() != 0 {
            self.inner.empty.notified().await;
        }
    }

    /// Counts a new realtime socket from `addr` (an IPv6 /64 counts as one address). Refused
    /// when this instance holds `sockets_max` sockets, or the address `sockets_per_ip`.
    pub fn addr_slot(&self, addr: IpAddr) -> Result<AddrSlot, SlotRefused> {
        let addr = crate::api::budget::group(addr);
        let limits = self.limits();
        let mut addrs = self.inner.addrs.lock().unwrap();
        if self.draining() {
            return Err(SlotRefused::Draining);
        }
        if self.full_with(limits) {
            return Err(SlotRefused::Instance);
        }
        let entry = addrs.entry(addr).or_insert((0, 0));
        if entry.0 >= limits.sockets_per_ip {
            if entry.0 == 0 {
                addrs.remove(&addr);
            }
            return Err(SlotRefused::Address);
        }
        entry.0 += 1;
        self.inner.sockets.fetch_add(1, Ordering::Relaxed);
        drop(addrs);
        Ok(AddrSlot {
            hub: self.clone(),
            addr,
            guest: false,
        })
    }

    fn full_with(&self, limits: Limits) -> bool {
        limits.sockets_max > 0 && self.inner.sockets.load(Ordering::Relaxed) >= limits.sockets_max
    }

    /// Whether this instance holds as many realtime sockets as `WS_SOCKETS_MAX` allows.
    pub fn sockets_full(&self) -> bool {
        self.full_with(self.limits())
    }

    /// Whether this instance holds as many guest sockets as `guests_max` allows.
    pub fn guests_full(&self) -> bool {
        self.inner.guests.load(Ordering::Relaxed) >= self.limits().guests_max
    }

    /// Whether `user` may join or leave voice now.
    pub fn voice_ok(&self, user: &str) -> bool {
        self.voice_ok_at(user, Instant::now())
    }

    /// Whether `user` may join or leave voice at `now`.
    pub fn voice_ok_at(&self, user: &str, now: Instant) -> bool {
        self.inner.pacing.voice.take(user, 1.0, now)
    }

    /// How long a new realtime socket has to send its `auth` frame.
    pub fn auth_wait(&self) -> Duration {
        *self.inner.auth_wait.lock().unwrap()
    }

    #[cfg(test)]
    pub fn set_auth_wait(&self, wait: Duration) {
        *self.inner.auth_wait.lock().unwrap() = wait;
    }

    /// Realtime sockets open from `addr` on this instance: all, and those of guests.
    #[cfg(test)]
    pub fn addr_open(&self, addr: IpAddr) -> (usize, usize) {
        let addr = crate::api::budget::group(addr);
        let addrs = self.inner.addrs.lock().unwrap();
        addrs.get(&addr).copied().unwrap_or((0, 0))
    }

    /// Whether `user` may start a call on DM `dm_id` now: paced per account and per DM.
    pub fn call_ok(&self, user: &str, dm_id: i64) -> bool {
        let Pacing {
            voice: _,
            calls,
            dm_calls,
            accepts: _,
            signals: _,
            typing: _,
            audio: _,
        } = &self.inner.pacing;
        let now = Instant::now();
        calls.remaining(user, now) >= 1.0
            && dm_calls.take(&format!("{user}\0{dm_id}"), 1.0, now)
            && calls.take(user, 1.0, now)
    }

    /// Whether `user` may answer a call now, apart from their voice hops.
    pub fn accept_ok(&self, user: &str) -> bool {
        self.inner.pacing.accepts.take(user, 1.0, Instant::now())
    }

    /// Whether `user` may send `bytes` more of RTC signalling now.
    pub fn signal_ok(&self, user: &str, bytes: usize) -> bool {
        self.inner
            .pacing
            .signals
            .take(user, bytes as f64, Instant::now())
    }

    /// Whether `user` may show a typing indicator now, across all their connections.
    pub fn typing_ok(&self, user: &str) -> bool {
        self.inner.pacing.typing.take(user, 1.0, Instant::now())
    }

    /// Whether `user` may change what they say about their own voice audio now.
    pub fn audio_ok(&self, user: &str) -> bool {
        self.audio_ok_at(user, Instant::now())
    }

    /// Whether `user` may change what they say about their own voice audio at `now`, across all
    /// their connections.
    pub fn audio_ok_at(&self, user: &str, now: Instant) -> bool {
        self.inner.pacing.audio.take(user, 1.0, now)
    }

    /// Why a call between `user` and `other` would be refused now, read from the replica.
    pub fn call_busy(&self, user: &str, other: &str) -> Option<String> {
        self.replica(|r| match (r.in_call(user), r.in_call(other)) {
            (true, _) => Some("You are already in a call".to_string()),
            (false, true) => Some(format!("{other} is already in a call")),
            (false, false) => None,
        })
    }

    pub(crate) fn set_limits(&self, limits: Limits) {
        let inner = &self.inner;
        inner
            .pacing
            .signals
            .set_policy(signal_policy(limits.voice_room_max));
        inner.connects.set_policy(connect_policy(limits));
        inner.router.set_inbox(limits.inbox_frames);
        inner.channels.set_kept(limits.channel_slots);
        for keyed in [&inner.release, &inner.connects]
            .into_iter()
            .chain(inner.pacing.each())
        {
            keyed.set_max_keys(limits.paced_users_max);
        }
        inner.aftermath.set_bound(limits.aftermath_max);
        inner.shown.set_bound(limits.shown_max);
        *inner.limits.lock().unwrap() = limits;
    }

    /// The signalling bytes one account may send at once (see `signal_burst_for`).
    pub fn signal_burst(&self) -> usize {
        signal_burst_for(self.limits().voice_room_max)
    }

    pub fn p2p_of(&self, user: &str) -> Option<(String, Vec<String>)> {
        self.replica(|r| {
            r.p2p
                .get(user)
                .and_then(|hosts| hosts.last_key_value())
                .map(|(_, h)| (h.peer_id.clone(), h.ids.clone()))
        })
    }

    fn presence<R>(&self, server: &str, read: impl FnOnce(&BTreeSet<String>) -> R) -> Option<R> {
        self.replica(|r| r.index.presence.get(server).map(read))
    }

    pub fn online_set(&self, server: &str) -> HashSet<String> {
        self.presence(server, |users| users.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn online_after(&self, server: &str, after: Option<&str>, n: usize) -> Vec<String> {
        self.presence(server, |users| {
            let range = match after {
                Some(a) => users
                    .range::<str, _>((std::ops::Bound::Excluded(a), std::ops::Bound::Unbounded)),
                None => users.range::<str, _>(..),
            };
            range.take(n).cloned().collect()
        })
        .unwrap_or_default()
    }

    pub fn online_among<'a>(&self, server: &str, names: &'a [String]) -> HashSet<&'a str> {
        self.presence(server, |users| {
            names
                .iter()
                .filter(|n| users.contains(n.as_str()))
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn online_count(&self, server: &str) -> i64 {
        self.presence(server, |users| users.len() as i64)
            .unwrap_or(0)
    }

    pub fn is_online(&self, server: &str, username: &str) -> bool {
        self.presence(server, |users| users.contains(username))
            .unwrap_or(false)
    }

    /// Announces an open connection of `user`, `lit` unless it waits for the database. With
    /// `scope`, it also replaces the user's member servers and appear-offline flag, which all
    /// their connections share.
    pub fn announce(&self, user: &str, conn: u64, lit: bool, scope: Option<Scope>) {
        self.post(Op::Online {
            user: user.to_string(),
            conn,
            lit,
            cap: self.limits().conns_per_user,
            scope,
            every: self.limits().connect_every.as_millis() as usize,
        });
    }

    pub fn set_online<S: AsRef<str>>(&self, user: &str, conn: u64, servers: &[S]) {
        let servers = servers.iter().map(|s| s.as_ref().to_string()).collect();
        let scope = Scope {
            servers,
            ..Scope::default()
        };
        self.announce(user, conn, true, Some(scope));
    }

    /// Changes the member servers or appear-offline flag (with its version) of `user` by a
    /// delta: the servers of `shown` join the scope or change how they show the user, those of
    /// `remove` leave it.
    pub fn rescope(
        &self,
        user: &str,
        shown: Vec<(String, Showing)>,
        remove: Vec<String>,
        hidden: Option<(bool, i64)>,
    ) {
        if shown.is_empty() && remove.is_empty() && hidden.is_none() {
            return;
        }
        let pick = |showing: Showing| -> Vec<String> {
            shown
                .iter()
                .filter(|(_, s)| *s == showing)
                .map(|(server, _)| server.clone())
                .collect()
        };
        self.post(Op::Rescope {
            user: user.to_string(),
            add: pick(Showing::Account),
            always: pick(Showing::Always),
            never: pick(Showing::Never),
            remove,
            hidden: hidden.map(|(hidden, _)| hidden),
            seq: hidden.map_or(0, |(_, seq)| seq),
        });
    }

    pub fn reannounce_all(&self) {
        self.post(Op::Reannounce);
    }

    pub fn force_offline(&self, server: &str, user: &str) {
        self.post(Op::ForceOffline {
            server: server.to_string(),
            user: user.to_string(),
        });
    }

    pub(crate) fn owns_voice(&self, user: &str, channel: i64, conn: u64) -> bool {
        self.replica(|r| {
            r.rooms
                .get(&channel)
                .is_some_and(|room| room.users.iter().any(|(u, c)| u == user && *c == conn))
        })
    }

    pub fn rooms_in(&self, server: &str, channel_id: Option<i64>) -> Vec<(i64, Vec<String>)> {
        self.replica(|replica| {
            replica
                .index
                .server_rooms
                .get(server)
                .into_iter()
                .flatten()
                .filter(|cid| channel_id.is_none_or(|c| c == **cid))
                .filter_map(|cid| {
                    replica
                        .rooms
                        .get(cid)
                        .map(|room| (*cid, room.users.iter().map(|(u, _)| u.clone()).collect()))
                })
                .collect()
        })
    }

    pub fn evict_voice(&self, user: &str, channel_id: i64) {
        self.post(Op::EvictVoice {
            user: user.to_string(),
            channel_id,
            reason: None,
        });
    }

    /// Takes `user` out of the voice room `channel_id`, telling them `reason`.
    pub fn end_voice(&self, user: &str, channel_id: i64, reason: &str) {
        self.post(Op::EvictVoice {
            user: user.to_string(),
            channel_id,
            reason: Some(reason.to_string()),
        });
    }

    /// Takes `user` out of the voice of `server`, telling them `reason`. With a `block` (none
    /// when zero), every guest from the address it came from (`addr`, read while it was in
    /// voice; else the one it is in voice from) goes too, and those names and that address stay
    /// out of that server's voice for `block`.
    pub fn kick_from_voice(
        &self,
        user: &str,
        server: &str,
        addr: Option<&str>,
        reason: &str,
        block: Duration,
    ) {
        self.post(Op::VoiceKick {
            user: user.to_string(),
            server: server.to_string(),
            reason: reason.to_string(),
            block_ms: i64::try_from(block.as_millis()).unwrap_or(i64::MAX),
            addr: addr.map(str::to_string),
        });
    }

    /// Mutes the guest `user`, and every guest from the address it came from (`addr`, as for
    /// `kick_from_voice`), for everyone in the voice of `server`; or ends every mute covering it.
    pub fn hush_voice(&self, user: &str, server: &str, addr: Option<&str>, muted: bool) {
        self.post(Op::VoiceHush {
            user: user.to_string(),
            server: server.to_string(),
            muted,
            addr: addr.map(str::to_string),
        });
    }

    /// Whether staff muted `user` for everyone in the voice of `server`.
    pub fn hushed(&self, user: &str, server: &str) -> bool {
        self.replica(|r| r.hushed(user, server))
    }

    /// The voice room `user` is in inside `server`.
    pub fn room_in(&self, user: &str, server: &str) -> Option<i64> {
        self.voice_seat(user, server).map(|seat| seat.channel_id)
    }

    /// Where `user` is in the voice of `server`, read at once.
    pub fn voice_seat(&self, user: &str, server: &str) -> Option<VoiceSeat> {
        self.replica(|r| {
            r.room_in(user, server).map(|channel_id| VoiceSeat {
                channel_id,
                addr: r.voice_addrs.get(user).cloned(),
                hushed: r.hushed(user, server),
            })
        })
    }

    /// Every voice room with the users in it.
    pub fn rooms(&self) -> Vec<(i64, Vec<String>)> {
        self.replica(|replica| {
            replica
                .rooms
                .iter()
                .map(|(cid, room)| (*cid, room.users.iter().map(|(u, _)| u.clone()).collect()))
                .collect()
        })
    }

    /// Every DM call, ringing or answered: its DM, its kind and one of its two users.
    pub fn calls(&self) -> Vec<(i64, CallKind, String)> {
        self.replica(|replica| {
            replica
                .calls
                .iter()
                .filter_map(|(dm_id, call)| {
                    call.dm_users
                        .first()
                        .map(|user| (*dm_id, call.kind, user.clone()))
                })
                .collect()
        })
    }

    pub fn voice_snapshot(&self) -> Vec<WsEvent> {
        self.replica(Replica::voice_snapshot)
    }

    pub fn voice_snapshot_for<'a, I: IntoIterator<Item = &'a String>>(
        &self,
        servers: I,
        user: Option<&str>,
    ) -> Vec<WsEvent> {
        self.replica(|r| r.voice_snapshot_for(servers, user))
    }
}

#[cfg(test)]
pub(crate) mod tests;
