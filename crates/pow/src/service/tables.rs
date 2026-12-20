use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use super::{Error, Id, Request, SKEW};

const SPENT_MAX: usize = 500_000;
const REQUESTER_MAX: usize = 1_000;
const WIDE_MAX: usize = 50_000;
const BUCKETS: usize = 200_000;

struct Live<T> {
    rows: HashMap<Id, T>,
    deadlines: BinaryHeap<Reverse<(u64, Id)>>,
    capacity: usize,
}

impl<T> Live<T> {
    fn new(capacity: usize) -> Self {
        Self {
            rows: HashMap::new(),
            deadlines: BinaryHeap::new(),
            capacity,
        }
    }

    fn sweep(&mut self, now: u64, mut release: impl FnMut(T)) {
        while self
            .deadlines
            .peek()
            .is_some_and(|Reverse((end, _))| *end <= now)
        {
            if let Some(Reverse((_, id))) = self.deadlines.pop()
                && let Some(row) = self.rows.remove(&id)
            {
                release(row);
            }
        }
    }

    fn insert(&mut self, id: Id, value: T, until: u64) -> Result<&mut T, Error> {
        if self.rows.len() >= self.capacity {
            return Err(Error::Unavailable);
        }
        let std::collections::hash_map::Entry::Vacant(slot) = self.rows.entry(id) else {
            return Err(Error::Invalid);
        };
        self.deadlines.push(Reverse((until, id)));
        Ok(slot.insert(value))
    }
}

#[derive(Clone, Copy)]
struct Shares {
    requester: Id,
    wide: Id,
}

impl Shares {
    fn of(secret: &Id, req: &Request<'_>, scope: &[u8]) -> Self {
        let key = |part: &[u8], raw: &str| {
            let digest = crate::hmac_of(secret, &[b"trust-limit\0", scope, part, raw.as_bytes()]);
            digest[..16].try_into().expect("fixed digest prefix")
        };
        let requester = crate::requester(
            req.session.map(|s| s.stored),
            &req.group,
            req.client,
            req.ua,
        );
        Self {
            requester: key(b"\0requester\0", &requester),
            wide: key(b"\0wide\0", &req.wide),
        }
    }
}

pub(super) struct Spent {
    live: Live<Shares>,
    counts: HashMap<Id, usize>,
    per_requester: usize,
    per_network: usize,
}

impl Default for Spent {
    fn default() -> Self {
        Self {
            live: Live::new(SPENT_MAX),
            counts: HashMap::new(),
            per_requester: REQUESTER_MAX,
            per_network: WIDE_MAX,
        }
    }
}

impl Spent {
    fn sweep(&mut self, now: u64) {
        self.live.sweep(now, |shares| {
            for id in [shares.requester, shares.wide] {
                if let Some(n) = self.counts.get_mut(&id) {
                    *n -= 1;
                    if *n == 0 {
                        self.counts.remove(&id);
                    }
                }
            }
        });
    }

    pub(super) fn claim(
        &mut self,
        secret: &Id,
        req: &Request<'_>,
        nonce: Id,
        exp: u64,
        now: u64,
    ) -> Result<(), Error> {
        self.sweep(now);
        if self.live.rows.contains_key(&nonce) {
            return Err(Error::Invalid);
        }
        let shares = Shares::of(secret, req, b"spent");
        let count = |id| self.counts.get(&id).copied().unwrap_or(0);
        if count(shares.requester) >= self.per_requester || count(shares.wide) >= self.per_network {
            return Err(Error::Wait(60));
        }
        self.live
            .insert(nonce, shares, exp.checked_add(SKEW).ok_or(Error::Invalid)?)?;
        for id in [shares.requester, shares.wide] {
            *self.counts.entry(id).or_default() += 1;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Cost {
    Units(u32),
    All,
}

/// Units each token spent here, as far as this copy knows: what every copy had spent at the
/// last flush plus what this copy spent since (`pending`, not yet counted with the others).
pub(super) struct Meter(Live<u32>, HashMap<Id, (u32, u64)>, bool);

/// Units one token spent on this copy since the last flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spend {
    pub id: Id,
    pub units: u32,
    /// When the token stops being accepted, after which its count may go.
    pub until: u64,
}

impl Meter {
    pub(super) fn new(max: usize) -> Self {
        Self(Live::new(max), HashMap::new(), false)
    }

    /// Keeps what this copy spends for `drain`, while copies share their counts.
    pub(super) fn share(&mut self, on: bool) {
        self.2 = on;
        if !on {
            self.1.clear();
        }
    }

    /// What this copy spent since the last flush, to add to the shared counts. Until
    /// `settle` or `restore`, it is spent nowhere else.
    pub(super) fn drain(&mut self) -> Vec<Spend> {
        self.1
            .drain()
            .map(|(id, (units, until))| Spend { id, units, until })
            .collect()
    }

    /// The flush failed: what it took counts as unflushed again.
    pub(super) fn restore(&mut self, spends: &[Spend]) {
        for spend in spends {
            let entry = self.1.entry(spend.id).or_insert((0, spend.until));
            entry.0 = entry.0.saturating_add(spend.units);
        }
    }

    /// Every copy together spent `total` of the token `id` as of the flush. What this copy
    /// spent since stays on top.
    pub(super) fn settle(&mut self, id: Id, total: u32) {
        let since = self.1.get(&id).map_or(0, |p| p.0);
        if let Some(used) = self.0.rows.get_mut(&id) {
            *used = (*used).max(total.saturating_add(since));
        }
    }

    /// An idle copy also learns the count when it reads a token's status. A full table
    /// still reports the shared count without evicting another token.
    pub(super) fn seen(&mut self, id: Id, total: u32, until: u64) -> u32 {
        self.settle(id, total);
        if let Some(used) = self.0.rows.get(&id) {
            return *used;
        }
        let _ = self.0.insert(id, total, until);
        total
    }

    pub(super) fn remaining(&mut self, id: &Id, budget: u32, now: u64) -> u32 {
        self.0.sweep(now, |_| {});
        budget.saturating_sub(self.0.rows.get(id).copied().unwrap_or_default())
    }

    pub(super) fn charge(
        &mut self,
        id: Id,
        budget: u32,
        exp: u64,
        cost: Cost,
        now: u64,
    ) -> Result<u32, Error> {
        let before = self.remaining(&id, budget, now);
        let cost = match cost {
            Cost::Units(units) => units,
            Cost::All => before,
        };
        if before == 0 || cost > before {
            return Err(Error::Exhausted);
        }
        let after = before - cost;
        if cost != 0 {
            let until = exp.checked_add(SKEW).ok_or(Error::Invalid)?;
            if let Some(used) = self.0.rows.get_mut(&id) {
                *used = budget - after;
            } else {
                self.0.insert(id, cost, until)?;
            }
            if self.2 {
                let pending = self.1.entry(id).or_insert((0, until));
                pending.0 = pending.0.saturating_add(cost);
            }
        }
        Ok(after)
    }
}

#[derive(Clone, Copy)]
pub enum Bootstrap {
    Challenge,
    Token,
    Pass,
    Status,
    NetworkSelf,
}

impl Bootstrap {
    /// The path's name and how many requests one requester gets each minute. A wider network
    /// gets 100 times as many.
    pub fn cap(self) -> (&'static str, u32) {
        match self {
            Self::Challenge => ("challenge", 30),
            Self::Token => ("token", 60),
            Self::Pass => ("pass", 10),
            Self::Status => ("status", 30),
            Self::NetworkSelf => ("self", 30),
        }
    }
}

#[derive(Default)]
struct Wait {
    previous: u32,
    until: u64,
}

pub(super) struct Limits {
    caps: Live<u32>,
    waits: Live<Wait>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            caps: Live::new(BUCKETS),
            waits: Live::new(BUCKETS),
        }
    }
}

impl Limits {
    pub(super) fn check(
        &mut self,
        secret: &Id,
        req: &Request<'_>,
        path: Bootstrap,
        now: u64,
    ) -> Result<(), Error> {
        self.caps.sweep(now, |_| {});
        let (scope, limit) = path.cap();
        let shares = Shares::of(secret, req, scope.as_bytes());
        let counters = [(shares.wide, 100 * limit), (shares.requester, limit)];
        for (id, max) in counters {
            if self.caps.rows.get(&id).is_some_and(|n| *n >= max) {
                return Err(Error::Wait(60));
            }
        }
        for (id, _) in counters {
            if let Some(n) = self.caps.rows.get_mut(&id) {
                *n += 1;
            } else {
                self.caps
                    .insert(id, 1, now.checked_add(60).ok_or(Error::Unavailable)?)?;
            }
        }
        Ok(())
    }

    pub(super) fn wait(&mut self, secret: &Id, req: &Request<'_>, now: u64) -> Error {
        self.waits.sweep(now, |_| {});
        let id = Shares::of(secret, req, b"wait").requester;
        let wait = match self.waits.rows.get_mut(&id) {
            Some(w) => w,
            None => match self
                .waits
                .insert(id, Wait::default(), now.saturating_add(900))
            {
                Ok(w) => w,
                Err(e) => return e,
            },
        };
        if wait.until > now {
            return Error::Wait((wait.until - now) as u32);
        }
        wait.previous = (wait.previous * 2).clamp(60, 900);
        wait.until = now.saturating_add(u64::from(wait.previous));
        Error::Wait(wait.previous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_table_never_revives_paid_work() {
        let mut m = Meter::new(1);
        assert_eq!(m.charge([1; 16], 5, 100, Cost::Units(3), 30), Ok(2));
        assert_eq!(
            m.charge([1; 16], 5, 100, Cost::Units(3), 31),
            Err(Error::Exhausted)
        );
        assert_eq!(m.charge([1; 16], 5, 100, Cost::All, 32), Ok(0));
        assert_eq!(
            m.charge([2; 16], 5, 200, Cost::All, 129),
            Err(Error::Unavailable)
        );
        assert_eq!(
            m.charge([1; 16], 5, 100, Cost::All, 129),
            Err(Error::Exhausted)
        );
        assert_eq!(m.charge([2; 16], 5, 200, Cost::All, 130), Ok(0));
    }

    #[test]
    fn a_shorter_challenge_releases_both_shares_first() {
        let peer = |n| {
            Request::new(
                [192, 0, 2, n].into(),
                [192, 0, 2, 0].into(),
                None,
                "test",
                None,
            )
            .unwrap()
        };
        let mut s = Spent {
            live: Live::new(3),
            counts: HashMap::new(),
            per_requester: 1,
            per_network: 2,
        };
        let key = [9; 16];
        assert!(s.claim(&key, &peer(1), [1; 16], 200, 1).is_ok());
        assert_eq!(
            s.claim(&key, &peer(1), [2; 16], 100, 1),
            Err(Error::Wait(60))
        );
        assert!(s.claim(&key, &peer(2), [2; 16], 100, 1).is_ok());
        assert_eq!(
            s.claim(&key, &peer(3), [3; 16], 200, 129),
            Err(Error::Wait(60))
        );
        assert!(s.claim(&key, &peer(3), [3; 16], 200, 130).is_ok());
        assert_eq!(
            s.claim(&key, &peer(1), [1; 16], 200, 130),
            Err(Error::Invalid)
        );
        s.sweep(230);
        assert!(s.counts.is_empty());
    }
}
