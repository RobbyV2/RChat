//! A sync link for one room and peer. The host supplies the database reads, delivers the
//! requested frames and reports the result of storing a batch before its credit is returned.

pub mod gossip;
pub mod heads;
mod pulls;
mod ranges;

pub use pulls::{Events, Get, Ticket, Want};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub requests: usize,
    pub response_bytes: usize,
    pub want_limit: usize,
    pub get_ids: usize,
    pub from_max: usize,
    pub heads_max: usize,
    pub heads_answer_ms: f64,
    pub horizon: usize,
    pub pull_links: usize,
    pub ranges_heads: usize,
    pub push_events: usize,
    pub push_bytes: usize,
    pub push_queue_events: usize,
    pub push_queue_bytes: usize,
}

#[derive(Serialize)]
pub struct Pushed {
    pub id: String,
    pub bytes: usize,
}

pub struct Link {
    pub limits: Limits,
    pub heads: heads::Frontiers,
    pub checkpoint: Checkpoint,
    pub pulls: pulls::Pulls,
    pub ranges: ranges::Ranges,
    rid: u64,
    serving: usize,
    pub in_flight: Vec<Pushed>,
    queued: usize,
    queued_bytes: usize,
}

impl Link {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            heads: Default::default(),
            checkpoint: Default::default(),
            pulls: Default::default(),
            ranges: Default::default(),
            rid: 0,
            serving: 0,
            in_flight: Vec::new(),
            queued: 0,
            queued_bytes: 0,
        }
    }

    pub fn receive(&mut self, msg: heads::Heads, now: f64) -> heads::Received {
        let result =
            self.heads
                .receive(msg, now, self.limits.heads_max, self.limits.heads_answer_ms);
        if matches!(result, heads::Received::Answer | heads::Received::Current) {
            self.pulls.held = false;
        }
        result
    }

    pub fn serve(&mut self) -> bool {
        if self.serving >= self.limits.requests {
            return false;
        }
        self.serving += 1;
        true
    }

    pub fn served(&mut self) {
        self.serving = self.serving.saturating_sub(1);
    }

    /// The first event is allowed through even if one wire fills the whole window.
    pub fn push(&mut self, id: String, bytes: usize) -> bool {
        let used = self.in_flight.iter().map(|e| e.bytes).sum::<usize>();
        if self.in_flight.len() >= self.limits.push_events
            || (!self.in_flight.is_empty() && used.saturating_add(bytes) > self.limits.push_bytes)
        {
            return false;
        }
        self.in_flight.push(Pushed { id, bytes });
        true
    }

    pub fn ack(&mut self, ids: &[String]) {
        self.in_flight.retain(|p| !ids.contains(&p.id));
    }

    pub fn enqueue(&mut self, bytes: usize) -> bool {
        if self.queued >= self.limits.push_queue_events
            || self.queued_bytes.saturating_add(bytes) > self.limits.push_queue_bytes
        {
            return false;
        }
        self.queued += 1;
        self.queued_bytes += bytes;
        true
    }

    pub fn processed(&mut self, bytes: usize) {
        self.queued = self.queued.saturating_sub(1);
        self.queued_bytes = self.queued_bytes.saturating_sub(bytes);
    }
}

#[derive(Default)]
pub struct Checkpoint {
    asked: bool,
    pub at: Option<u64>,
    served: usize,
}

impl Checkpoint {
    pub fn ask(&mut self, at: u64) {
        self.asked = true;
        self.at = Some(at);
    }

    pub fn late(&self) -> bool {
        self.asked && self.at.is_none()
    }

    pub fn serve(&mut self, chunks: usize) -> bool {
        self.served = self.served.saturating_add(1);
        self.served <= chunks.saturating_mul(2)
    }
}
