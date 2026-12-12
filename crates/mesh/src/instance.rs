//! Uplink admission for one hosted scope. The index borrows the live roster,
//! so it cannot outlive a revocation or an access refresh. The delivery sink
//! rechecks authorization in the insertion transaction.

use crate::body::{Message, Target, decode_target};
use crate::frame::{Head, Kind, split};
use crate::ids::IdsPosts;
use crate::keys::{Address, Reader, Scope};
use crate::roots::{DayRoots, EndToEnd, Paired, Roster};
use crate::seal::{FrameHash, check_uplink, frame_hash};
use std::collections::{BTreeSet, HashMap};

pub const FASTEST: u32 = 10;
pub const HELD_MINUTES: u32 = 10;
pub const FUTURE_MINUTES: u32 = 10;
pub const GATEWAY_BATCH: usize = 16;

pub fn burst_for(rate_secs: u32) -> u32 {
    120u32.div_ceil(rate_secs.clamp(FASTEST, 3600)) + 1
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub rate_secs: u32,
    pub days_kept: u32,
    pub slow_minutes: u32,
    pub held_per_hour: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            rate_secs: 30,
            days_kept: 30,
            slow_minutes: 0,
            held_per_hour: 600,
        }
    }
}

impl Limits {
    pub(crate) fn cutoff(self, now: u32) -> u32 {
        now.saturating_sub(self.days_kept.clamp(1, 90) * 1440)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Generation {
    DayRoot(u64),
    Epoch(u64),
}

struct Entry<'a> {
    p: &'a Paired,
    generation: Generation,
    open: Option<Reader>,
}

type Plain<'a> = HashMap<([u8; 3], [u8; 3]), Vec<(u32, Entry<'a>)>>;

/// The delivery service builds one index from its authenticated device map.
/// A day root's ids stay valid after its day for senders still off-grid.
pub struct Index<'a, P = DayRoots> {
    roster: &'a Roster<P>,
    plain: Plain<'a>,
    encrypted: HashMap<Address, Vec<Entry<'a>>>,
}

impl<'a> Index<'a, DayRoots> {
    pub fn hosted(roster: &'a Roster) -> Self {
        let mut index = Self {
            roster,
            plain: HashMap::new(),
            encrypted: HashMap::new(),
        };
        for root in roster.roots() {
            for p in roster.paired.values().filter(|p| p.send) {
                let reader = root
                    .reader(roster.route, &roster.scope, &p.pairing, root.day)
                    .expect("same day");
                let a = reader.address();
                let entry = Entry {
                    p,
                    generation: Generation::DayRoot(root.row),
                    open: Some(reader),
                };
                index
                    .plain
                    .entry((a.space, a.sender))
                    .or_default()
                    .push((root.day, entry));
            }
        }
        index
    }
}

impl<'a> Index<'a, EndToEnd> {
    pub fn encrypted(roster: &'a Roster<EndToEnd>) -> Self {
        Self {
            roster,
            plain: HashMap::new(),
            encrypted: HashMap::new(),
        }
    }

    /// Use the epoch's verified leaf map. Peers supply ids roots only.
    pub fn add_epoch(
        &mut self,
        epoch: u64,
        day: u32,
        posts: &IdsPosts,
        mut leaf: impl FnMut(u64) -> Option<Vec<u8>>,
    ) {
        let values = posts.indexed();
        for p in self.roster.paired.values().filter(|p| p.send) {
            let Some(device) = leaf(p.device) else {
                continue;
            };
            for ids in &values {
                let Some(a) =
                    Address::e2e(self.roster.route, ids, &self.roster.scope, &device, day)
                else {
                    continue;
                };
                let entries = self.encrypted.entry(a).or_default();
                let generation = Generation::Epoch(epoch);
                if !entries
                    .iter()
                    .any(|e| e.p.device == p.device && e.generation == generation)
                {
                    entries.push(Entry {
                        p,
                        generation,
                        open: None,
                    });
                }
            }
        }
    }
}

impl<'a, P> Index<'a, P> {
    fn lookup(&self, a: Address, bytes: &[u8]) -> Result<&Entry<'a>, Uplink> {
        if a.p2p || self.roster.route != a.route {
            return Err(Uplink::NotOurs);
        }
        let plain = self
            .plain
            .get(&(a.space, a.sender))
            .into_iter()
            .flatten()
            .filter(|(first, _)| a.day >= *first)
            .map(|(_, entry)| entry);
        let encrypted = self.encrypted.get(&a).into_iter().flatten();
        let mut found = None;
        let mut reason = Uplink::NotOurs;
        for entry in plain.chain(encrypted) {
            reason = Uplink::Forged;
            let days = [Some(a.day), a.day.checked_sub(1), a.day.checked_add(1)];
            if !days
                .into_iter()
                .flatten()
                .any(|d| check_uplink(bytes, &entry.p.key.uplink(d)))
            {
                continue;
            }
            // Refuse ambiguous author or generation mappings. The short ids
            // alone never decide which account spends a counter.
            if found.replace(entry).is_some() {
                return Err(Uplink::Dropped);
            }
        }
        found.ok_or(reason)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uplink {
    Accepted,
    Ignored,
    NotOurs,
    Forged,
    Stale,
    Future,
    Duplicate,
    OverBurst,
    Later,
    SlowMode,
    Dropped,
}

pub enum Content<'a> {
    Opened(Message),
    Encrypted(&'a [u8]),
}

pub struct Delivery<'a> {
    pub scope: &'a Scope,
    pub account: u64,
    pub device: u64,
    pub generation: Generation,
    pub head: Head,
    pub hash: FrameHash,
    pub target: Option<Target>,
    pub content: Content<'a>,
}

pub enum WriteError {
    Forbidden,
    Retry,
}

type Seen = (u64, Generation, u32, u32);

pub struct Instance<P = DayRoots> {
    protection: std::marker::PhantomData<P>,
    scope: Scope,
    route: [u8; 4],
    limits: Limits,
    seen: HashMap<Seen, u32>,
    minutes: HashMap<(u64, u32), u32>,
    by_account: HashMap<u64, BTreeSet<u32>>,
    held: HashMap<(u64, u32), u32>,
}

impl<P> Instance<P> {
    pub fn new(roster: &Roster<P>, limits: Limits) -> Self {
        Self {
            protection: std::marker::PhantomData,
            scope: roster.scope.clone(),
            route: roster.route,
            limits,
            seen: HashMap::new(),
            minutes: HashMap::new(),
            by_account: HashMap::new(),
            held: HashMap::new(),
        }
    }

    fn fits(&self, device: u64, m: u32, limit: u32) -> bool {
        let count = |minute| self.minutes.get(&(device, minute)).copied().unwrap_or(0);
        let before = m.checked_sub(1).map(count).unwrap_or(0);
        count(m) + before.max(count(m + 1)) < limit
    }

    fn slow_ok(&self, account: u64, m: u32) -> bool {
        let Some(width) = self.limits.slow_minutes.checked_sub(1) else {
            return true;
        };
        let window = m.saturating_sub(width)..=m.saturating_add(width);
        !self
            .by_account
            .get(&account)
            .is_some_and(|minutes| minutes.range(window).next().is_some())
    }

    /// Gate and insert in one callback. This includes the ordinary target
    /// author check for deletes, and the hosted text filter for opened text.
    /// On refusal or write failure the replay and rate state stays unchanged.
    pub fn uplink(
        &mut self,
        index: &Index<'_, P>,
        bytes: &[u8],
        arrival: u32,
        deliver: impl FnOnce(Delivery<'_>) -> Result<(), WriteError>,
    ) -> Uplink {
        let Some(p) = split(bytes) else {
            return Uplink::Ignored;
        };
        if p.head.kind == Kind::Ack as u8 {
            return Uplink::Ignored;
        }
        if self.scope != index.roster.scope || self.route != index.roster.route {
            return Uplink::NotOurs;
        }
        let entry = match index.lookup(Address::of(&p.head), bytes) {
            Ok(e) => e,
            Err(outcome) => return outcome,
        };
        let m = p.head.minute;
        if m > arrival.saturating_add(FUTURE_MINUTES) {
            return Uplink::Future;
        }
        if m < self.limits.cutoff(arrival) {
            return Uplink::Stale;
        }
        let (account, device) = (entry.p.account, entry.p.device);
        let seen = (device, entry.generation, p.head.day(), p.head.counter);
        if self.seen.contains_key(&seen) {
            return Uplink::Duplicate;
        }
        let held = arrival.saturating_sub(m) > HELD_MINUTES;
        let hour = (account, arrival / 60);
        if held {
            if !self.fits(device, m, burst_for(FASTEST))
                || self.held.get(&hour).copied().unwrap_or(0)
                    >= self.limits.held_per_hour.clamp(10, 100_000)
            {
                return Uplink::Later;
            }
        } else if !self.fits(device, m, burst_for(self.limits.rate_secs)) {
            return Uplink::OverBurst;
        }
        if !self.slow_ok(account, m) {
            return Uplink::SlowMode;
        }
        let target = decode_target(p.target).map(|(t, _)| t);
        if target.is_some_and(|t| !t.valid_in(false)) {
            return Uplink::Dropped;
        }
        let content = match &entry.open {
            Some(k) => {
                let Some(body) = k.open_hosted(bytes) else {
                    return Uplink::Dropped;
                };
                Content::Opened(body)
            }
            None => Content::Encrypted(bytes),
        };
        let delivery = Delivery {
            scope: &self.scope,
            account,
            device,
            generation: entry.generation,
            head: p.head,
            hash: frame_hash(bytes),
            target,
            content,
        };
        match deliver(delivery) {
            Err(WriteError::Forbidden) => return Uplink::NotOurs,
            Err(WriteError::Retry) => return Uplink::Later,
            Ok(()) => {}
        }
        self.seen.insert(seen, m);
        *self.minutes.entry((device, m)).or_default() += 1;
        self.by_account.entry(account).or_default().insert(m);
        if held {
            *self.held.entry(hour).or_default() += 1;
        }
        Uplink::Accepted
    }

    pub fn highest(&self, device: u64, key: Generation, day: u32) -> Option<u32> {
        self.seen
            .keys()
            .filter(|(d, g, at, _)| {
                *d == device && *g == key && (*at == day || matches!(key, Generation::DayRoot(_)))
            })
            .map(|(_, _, _, counter)| *counter)
            .max()
    }

    pub fn sweep(&mut self, now: u32) {
        let cutoff = self.limits.cutoff(now);
        self.seen.retain(|_, m| *m >= cutoff);
        self.minutes.retain(|(_, m), _| *m >= cutoff);
        self.by_account.retain(|_, times| {
            *times = times.split_off(&cutoff);
            !times.is_empty()
        });
        self.held.retain(|(_, hour), _| *hour >= now / 60);
    }
}
