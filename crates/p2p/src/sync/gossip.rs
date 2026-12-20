//! Per-room link budgets count pending requests and outstanding dials. One overlay also
//! accounts for typing relays across all the rooms sharing a session.

use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub prefer_ms: f64,
    pub prefer_max: usize,
    pub ask_ms: f64,
    pub busy_ms: f64,
    pub typing_ms: f64,
    pub typing_relay_ms: f64,
    pub typing_per_sec: usize,
}

#[derive(Default)]
pub struct Room {
    out: Vec<String>,
    asked: HashMap<String, f64>,
    busy: HashMap<String, f64>,
    preferred: Vec<(String, f64)>,
    needed: HashMap<String, f64>,
}

impl Room {
    pub fn prefer(&mut self, ik: String, now: f64, limits: &Limits) {
        self.settled(&ik);
        self.preferred.push((ik, now + limits.prefer_ms));
        if self.preferred.len() > limits.prefer_max {
            self.preferred.remove(0);
        }
    }

    pub fn settled(&mut self, ik: &str) {
        self.preferred.retain(|(id, _)| id != ik);
    }

    pub fn preferred(&self, now: f64) -> Vec<&str> {
        self.preferred
            .iter()
            .filter(|(_, until)| *until > now)
            .map(|(id, _)| id.as_str())
            .collect()
    }

    pub fn prefers(&self, ik: &str, now: f64) -> bool {
        self.preferred
            .iter()
            .any(|(id, until)| id == ik && *until > now)
    }

    /// A needed member's grace period begins once. Repeated requests do not renew it.
    pub fn keeps(&mut self, ik: &str, now: f64, needs: bool, duration: f64) -> bool {
        self.prefers(ik, now)
            || (needs && *self.needed.entry(ik.to_owned()).or_insert(now + duration) > now)
    }

    pub fn ask(&mut self, ik: String, until: f64) {
        self.asked.insert(ik, until);
    }

    pub fn answered(&mut self, ik: &str, busy_until: Option<f64>) {
        if self.asked.remove(ik).is_some()
            && let Some(until) = busy_until
        {
            self.busy.insert(ik.to_owned(), until);
        }
    }

    pub fn busy(&self, ik: &str, now: f64) -> bool {
        self.busy.get(ik).is_some_and(|until| *until > now)
    }

    pub fn requested(&self, ik: &str, now: f64) -> bool {
        self.asked.get(ik).is_some_and(|until| *until > now)
    }

    pub fn outgoing(&mut self, ik: &str, linked: bool) {
        if !linked {
            self.out.retain(|id| id != ik);
        } else if !self.out.iter().any(|id| id == ik) {
            self.out.push(ik.to_owned());
        }
    }

    pub fn need(&self, now: f64, cap: usize, target: usize, live: usize, flying: usize) -> usize {
        let pending = self.asked.values().filter(|until| **until > now).count();
        cap.saturating_sub(live)
            .min(target.saturating_sub(self.out.len()))
            .saturating_sub(pending.saturating_add(flying))
    }

    /// Keep links we asked for longest. Within either group, drop the lowest ranked first.
    pub fn victims(&self, ranked: &[String], links: &[(String, bool)], count: usize) -> Vec<usize> {
        let order: HashMap<_, _> = ranked.iter().enumerate().map(|(i, id)| (id, i)).collect();
        let mut eligible: Vec<_> = links
            .iter()
            .enumerate()
            .filter(|(_, (_, keep))| !keep)
            .collect();
        eligible.sort_by_key(|(_, (ik, _))| {
            (
                self.out.contains(ik),
                std::cmp::Reverse(order.get(ik).copied().unwrap_or(0)),
            )
        });
        eligible.into_iter().take(count).map(|(i, _)| i).collect()
    }

    pub fn resample(&self, keep: &[String], now: f64) -> Vec<&str> {
        let keep: HashSet<_> = keep.iter().collect();
        self.out
            .iter()
            .filter(|ik| !keep.contains(ik) && !self.prefers(ik, now))
            .map(String::as_str)
            .collect()
    }

    fn prune(&mut self, now: f64) {
        self.preferred.retain(|(_, until)| *until > now);
        self.asked.retain(|_, until| *until > now);
        self.busy.retain(|_, until| *until > now);
    }
}

#[derive(Default)]
struct Budget {
    second: u64,
    incoming: usize,
    outgoing: usize,
}

pub struct Overlay {
    pub limits: Limits,
    rooms: HashMap<String, Room>,
    budgets: HashMap<u32, Budget>,
    relayed: HashMap<String, (f64, bool)>,
}

impl Overlay {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            rooms: Default::default(),
            budgets: Default::default(),
            relayed: Default::default(),
        }
    }

    pub fn room(&mut self, room: &str) -> &mut Room {
        self.rooms.entry(room.to_owned()).or_default()
    }

    pub fn leave(&mut self, room: &str) {
        self.rooms.remove(room);
    }

    pub fn close(&mut self, ik: &str) {
        for room in self.rooms.values_mut() {
            room.outgoing(ik, false);
        }
    }

    pub fn prefer(&mut self, room: &str, ik: String, now: f64) {
        self.rooms
            .entry(room.to_owned())
            .or_default()
            .prefer(ik, now, &self.limits);
    }

    pub fn prune(&mut self, now: f64) {
        for room in self.rooms.values_mut() {
            room.prune(now);
        }
        self.budgets
            .retain(|_, b| b.second == (now / 1000.0) as u64);
        self.relayed
            .retain(|_, (at, _)| now - *at <= self.limits.typing_ms);
    }

    pub fn allow(&mut self, session: u32, now: f64, incoming: bool) -> bool {
        let second = (now / 1000.0) as u64;
        let b = self.budgets.entry(session).or_default();
        if b.second != second {
            *b = Budget {
                second,
                ..Default::default()
            };
        }
        let n = if incoming {
            &mut b.incoming
        } else {
            &mut b.outgoing
        };
        if *n >= self.limits.typing_per_sec {
            return false;
        }
        *n += 1;
        true
    }

    pub fn relay(&mut self, key: &str, now: f64, on: bool, changed: bool, direct: bool) -> bool {
        if !direct {
            return false;
        }
        let last = self.relayed.get(key);
        if on {
            if last.is_some_and(|(at, _)| now - *at < self.limits.typing_relay_ms) {
                return false;
            }
        } else if !changed || !last.is_some_and(|(_, was_on)| *was_on) {
            return false;
        }
        self.relayed.insert(key.to_owned(), (now, on));
        true
    }

    pub fn clear(&mut self, key: &str) {
        self.relayed.remove(key);
    }
}
