//! Session budgets, tie-break, retry windows and per-identity verification challenges.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub sessions: usize,
    pub member_sessions: usize,
    pub member_sessions_per_room: usize,
    pub member_sessions_max: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub sessions: usize,
    pub member_sessions: usize,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    pub contact: bool,
    pub kept: bool,
    #[serde(default)]
    pub last_useful: f64,
}

impl Limits {
    pub fn budget(&self, rooms: usize) -> Budget {
        let members = self
            .member_sessions_per_room
            .saturating_mul(rooms)
            .min(self.member_sessions_max)
            .max(self.member_sessions);
        Budget {
            sessions: self.sessions.saturating_add(members - self.member_sessions),
            member_sessions: members,
        }
    }
}

impl Budget {
    /// A held voice session is never evicted. A member can only displace another member.
    /// No result means reject the newcomer, -1 means there is already room for it.
    pub fn victim(&self, held: &[Held], new: &Held) -> Option<i32> {
        let members = held.iter().filter(|s| !s.contact).count();
        let full = held.len() >= self.sessions;
        let priority = new.contact || new.kept;
        if !full && (priority || members < self.member_sessions) {
            return Some(-1);
        }
        held.iter()
            .enumerate()
            .filter(|(_, s)| !s.kept && ((full && priority) || !s.contact))
            .min_by(|(_, a), (_, b)| a.last_useful.total_cmp(&b.last_useful))
            .map(|(i, _)| i as i32)
    }
}

/// Keep the session started by the lower peer id. A new session from that same side
/// replaces a stale one. When the other side redials, probe the older session first.
pub fn probe_old(
    mine: &str,
    peer: &str,
    initiated: bool,
    other: &str,
    old_initiated: bool,
) -> bool {
    let new = if initiated { mine } else { peer };
    let old = if old_initiated { mine } else { other };
    new.encode_utf16().cmp(old.encode_utf16()).is_gt()
}

#[derive(Default)]
pub struct Dialer {
    active: HashMap<String, u32>,
    next: u32,
    waits: HashMap<String, (usize, f64)>,
    nonces: HashMap<String, VecDeque<String>>,
    classical: HashMap<String, f64>,
}

impl Dialer {
    pub fn dialing(&self, ik: &str) -> bool {
        self.active.contains_key(ik)
    }

    pub fn available(&self, ik: &str, now: f64, immediate: bool) -> bool {
        !self.dialing(ik) && (immediate || self.waits.get(ik).is_none_or(|(_, t)| *t <= now))
    }

    pub fn slots(&self, live: usize, max: usize, in_flight: usize, priority: bool) -> usize {
        let slots = in_flight.saturating_sub(self.active.len());
        if priority {
            slots
        } else {
            slots.min(max.saturating_sub(live).saturating_sub(self.active.len()))
        }
    }

    pub fn begin(&mut self, ik: &str) -> Option<u32> {
        if self.dialing(ik) {
            return None;
        }
        self.next = self.next.wrapping_add(1);
        self.active.insert(ik.to_owned(), self.next);
        Some(self.next)
    }

    pub fn current(&self, ik: &str, generation: u32) -> bool {
        self.active.get(ik) == Some(&generation)
    }

    pub fn end(&mut self, ik: &str, generation: u32, retry: bool, now: f64, backoff: &[f64]) {
        // A late attempt cannot cancel a dial that began after a pause or a key change.
        if !self.current(ik, generation) {
            return;
        }
        self.active.remove(ik);
        if retry && !backoff.is_empty() {
            let attempt = self
                .waits
                .get(ik)
                .map_or(0, |(n, _)| n + 1)
                .min(backoff.len() - 1);
            self.waits
                .insert(ik.to_owned(), (attempt, now + backoff[attempt]));
        } else {
            self.waits.remove(ik);
        }
    }

    pub fn ready(&mut self, ik: &str) {
        self.active.remove(ik);
        self.waits.remove(ik);
    }

    pub fn forget(&mut self, ik: &str) {
        self.waits.remove(ik);
        self.nonces.remove(ik);
    }

    pub fn halt(&mut self) {
        self.active.clear();
    }

    pub fn reset(&mut self) {
        self.halt();
        self.waits.clear();
        self.nonces.clear();
        self.classical.clear();
    }

    pub fn offered(&mut self, peer: &str, now: f64, pinned: bool) -> u8 {
        if pinned {
            return 2;
        }
        if self.classical.get(peer).is_some_and(|t| now < *t) {
            return 1;
        }
        self.classical.remove(peer);
        2
    }

    pub fn fallback(&mut self, peer: String, until: f64) {
        self.classical.insert(peer, until);
    }

    pub fn remember(&mut self, ik: String, nonce: String) {
        let queue = self.nonces.entry(ik).or_default();
        queue.push_back(nonce);
        while queue.len() > 4 {
            queue.pop_front();
        }
    }

    pub fn verified(&mut self, ik: &str, nonce: &str) -> bool {
        if self
            .nonces
            .get(ik)
            .is_none_or(|entries| !entries.iter().any(|n| n == nonce))
        {
            return false;
        }
        self.nonces.remove(ik);
        true
    }
}

#[derive(Default)]
pub struct OfferGate {
    held: HashMap<String, usize>,
    total: usize,
    checked: VecDeque<f64>,
}

impl OfferGate {
    pub fn check(&mut self, now: f64, per_minute: usize) -> bool {
        self.checked.retain(|t| now - t < 60_000.0);
        if self.checked.len() >= per_minute {
            return false;
        }
        self.checked.push_back(now);
        true
    }

    pub fn hold(&mut self, who: String, max: usize, per_peer: usize) -> bool {
        if self.total >= max || self.held.get(&who).copied().unwrap_or(0) >= per_peer {
            return false;
        }
        self.total += 1;
        *self.held.entry(who).or_default() += 1;
        true
    }

    pub fn release(&mut self, who: &str) {
        if let Some(n) = self.held.get_mut(who) {
            *n -= 1;
            self.total -= 1;
            if *n == 0 {
                self.held.remove(who);
            }
        }
    }
}
