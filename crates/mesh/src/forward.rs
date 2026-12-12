//! A gateway forwards opaque room frames to locally wanted topics only.
//! Source ids come from configured brokers and nodes. No endpoint in a
//! packet is ever interpreted as a destination.

use crate::frame::split;
use crate::instance::{FUTURE_MINUTES, Limits};
use crate::keys::room_mesh_topic;
use crate::seal::{FrameHash, frame_hash};
use std::collections::{HashMap, HashSet};

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Published,
    Ignored,
    NoListener,
    Duplicate,
    OverCap,
    Retry,
}

pub struct Forwarder {
    wanted: HashSet<String>,
    seen: HashMap<FrameHash, u32>,
    per_source: HashMap<u64, (u32, u32)>,
    limit: u32,
    dropped: u64,
}

impl Forwarder {
    pub fn new(per_minute: u32) -> Self {
        Self {
            wanted: HashSet::new(),
            seen: HashMap::new(),
            per_source: HashMap::new(),
            limit: per_minute.min(6000),
            dropped: 0,
        }
    }

    pub fn listen(&mut self, route: [u8; 4], day: u32, enabled: bool) {
        let topic = room_mesh_topic(route, day);
        if enabled {
            self.wanted.insert(topic);
        } else {
            self.wanted.remove(&topic);
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn forward(
        &mut self,
        source: u64,
        bytes: &[u8],
        now: u32,
        limits: Limits,
        publish: impl FnOnce(&str, &[u8]) -> bool,
    ) -> Outcome {
        let Some(p) = split(bytes) else {
            return Outcome::Ignored;
        };
        if !p.head.p2p
            || p.head.minute < limits.cutoff(now)
            || p.head.minute > now.saturating_add(FUTURE_MINUTES)
        {
            return Outcome::Ignored;
        }
        let topic = room_mesh_topic(p.head.route, p.head.day());
        let hash = frame_hash(bytes);
        let outcome = if !self.wanted.contains(&topic) {
            Outcome::NoListener
        } else if self.seen.contains_key(&hash) {
            Outcome::Duplicate
        } else if self.seen.len() >= 100_000 || self.limit == 0 {
            Outcome::OverCap
        } else {
            let (minute, count) = self.per_source.entry(source).or_insert((now, 0));
            if *minute < now {
                (*minute, *count) = (now, 0);
            }
            if *count >= self.limit {
                Outcome::OverCap
            } else {
                *count += 1;
                if publish(&topic, bytes) {
                    self.seen.insert(hash, p.head.minute);
                    return Outcome::Published;
                }
                Outcome::Retry
            }
        };
        self.dropped = self.dropped.saturating_add(1);
        outcome
    }

    pub fn sweep(&mut self, now: u32, limits: Limits) {
        let cutoff = limits.cutoff(now);
        self.seen.retain(|_, minute| *minute >= cutoff);
        self.per_source.retain(|_, (minute, _)| *minute >= now);
    }
}
