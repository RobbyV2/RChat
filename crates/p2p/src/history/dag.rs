//! Admission to a room's local history, its frontier, walks and storage pressure.
use crate::proto::{
    content::DEPTH,
    event1::{eff_ts_of, sort_key_of},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Deserialize, Serialize, Debug, Eq, PartialEq)]
pub struct Head {
    pub id: String,
    pub depth: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Parent {
    pub depth: i64,
    pub eff_ts: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Insertion {
    pub id: String,
    pub sent: i64,
    pub received: i64,
    pub own: bool,
    /// A direct message supplies a signed depth. The depth of a server event is local.
    pub depth: Option<i64>,
    pub admission: Option<i64>,
    pub parent_count: usize,
    pub parents: Vec<Parent>,
}

#[derive(Serialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    pub depth: i64,
    pub eff_ts: i64,
    pub sort_key: String,
}

impl Insertion {
    pub fn position(self) -> Option<Position> {
        let next = self.parents.iter().map(|p| p.depth).max().unwrap_or(-1) + 1;
        if let Some(depth) = self.depth {
            // On backfill, reserve room for later descendants until all parents are known.
            if (self.parents.len() == self.parent_count && depth != next)
                || (self.parents.len() < self.parent_count && !(next..DEPTH / 2).contains(&depth))
            {
                return None;
            }
        }
        let depth = self.depth.or(self.admission).unwrap_or(next);
        let times: Vec<_> = self
            .parents
            .iter()
            .map(|p| {
                if self.own {
                    p.eff_ts.min(self.received)
                } else {
                    p.eff_ts
                }
            })
            .collect();
        let eff_ts = eff_ts_of(self.sent, self.received, &times);
        Some(Position {
            depth,
            eff_ts,
            sort_key: sort_key_of(eff_ts, depth, &self.id),
        })
    }
}

#[derive(Deserialize, Serialize)]
pub struct Frontier {
    pub heads: Vec<Head>,
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Arrival {
    pub id: String,
    pub depth: i64,
    pub prev: Vec<String>,
    pub known: BTreeSet<String>,
    pub has_child: bool,
    pub max_heads: usize,
    pub max_missing: usize,
    #[serde(default)]
    pub acl: bool,
}

impl Frontier {
    pub fn insert(mut self, event: Arrival) -> Self {
        self.missing.retain(|p| p != &event.id);
        for p in &event.prev {
            if !event.known.contains(p) && !self.missing.contains(p) {
                self.missing.push(p.clone());
            }
        }
        self.missing
            .drain(..self.missing.len().saturating_sub(event.max_missing));
        if !event.acl {
            self.heads
                .retain(|h| h.id != event.id && !event.prev.contains(&h.id));
            if !event.has_child {
                self.heads.push(Head {
                    id: event.id,
                    depth: event.depth,
                });
            }
            self.heads
                .sort_by(|a, b| b.depth.cmp(&a.depth).then_with(|| a.id.cmp(&b.id)));
            self.heads.truncate(event.max_heads);
        }
        self
    }
}

#[derive(Deserialize)]
pub struct Budget {
    /// Counts and limits for this room, then every room together.
    pub counts: [f64; 2],
    pub bytes: [f64; 2],
    pub events: [f64; 2],
    pub space: [f64; 2],
}

impl Budget {
    /// Without an incoming record, an exactly full byte budget remains full.
    pub fn full(&self, incoming: Option<f64>) -> Option<&'static str> {
        if (0..2).any(|i| self.counts[i] >= self.events[i]) {
            Some("events")
        } else if (0..2).any(|i| match incoming {
            Some(size) => self.bytes[i] + size > self.space[i],
            None => self.bytes[i] >= self.space[i],
        }) {
            Some("bytes")
        } else {
            None
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct Chain {
    #[serde(default)]
    pub seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aprev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cprev: Option<String>,
}

impl Chain {
    pub fn insert(mut self, id: String, seq: i64, acl: bool) -> Self {
        if seq >= self.seq {
            self.seq = seq;
            if acl {
                self.aprev = Some(id);
            } else {
                self.cprev = Some(id);
            }
        }
        self
    }
}

/// One bounded walk. The host reads one ID at a time from the same database snapshot.
/// In target mode the walk includes ACL parents. A sync walk passes through purged
/// events without returning their bodies or consuming the response's byte budget.
pub struct Walk {
    queue: VecDeque<String>,
    seen: BTreeSet<String>,
    targets: Option<BTreeSet<String>>,
    found: Vec<String>,
    rows: Vec<Head>,
    steps: usize,
    limit: usize,
    bytes: usize,
    more: bool,
}

impl Walk {
    pub fn new(
        start: Vec<String>,
        stop: BTreeSet<String>,
        targets: Option<BTreeSet<String>>,
        steps: usize,
        limit: usize,
        bytes: usize,
    ) -> Self {
        let queue = start.into_iter().filter(|id| !stop.contains(id)).collect();
        Self {
            queue,
            seen: stop,
            targets,
            found: vec![],
            rows: vec![],
            steps,
            limit,
            bytes,
            more: false,
        }
    }

    pub fn request(&mut self) -> Option<String> {
        while !self.queue.is_empty() && !self.more {
            if self.targets.as_ref().is_some_and(BTreeSet::is_empty) {
                return None;
            }
            if self.steps == 0 || self.rows.len() >= self.limit {
                self.more = true;
                return None;
            }
            let id = self.queue.pop_front()?;
            if !self.seen.insert(id.clone()) {
                continue;
            }
            self.steps -= 1;
            if self.targets.as_mut().is_some_and(|set| set.remove(&id)) {
                self.found.push(id.clone());
            }
            return Some(id);
        }
        None
    }

    pub fn visit(&mut self, head: Head, parents: Vec<String>, size: Option<usize>) {
        if self.targets.is_none()
            && let Some(n) = size
        {
            if !self.rows.is_empty() && n > self.bytes {
                self.more = true;
                return;
            }
            self.bytes = self.bytes.saturating_sub(n);
            self.rows.push(head);
        }
        self.queue
            .extend(parents.into_iter().filter(|id| !self.seen.contains(id)));
    }

    pub fn finish(mut self) -> (Vec<String>, bool) {
        if self.targets.is_none() {
            self.rows
                .sort_by(|a, b| (&a.depth, &a.id).cmp(&(&b.depth, &b.id)));
            self.found = self.rows.into_iter().map(|h| h.id).collect();
        }
        (self.found, self.more)
    }
}

struct Sender {
    ik: String,
    total: f64,
    rooms: Vec<(String, f64)>,
}

/// The input follows the held-bytes index, so stable sorting keeps the IDB tie order.
pub fn eviction_order(
    keys: Vec<String>,
    amounts: Vec<serde_json::Value>,
    me: &str,
) -> Vec<(String, String)> {
    let mut indices = BTreeMap::new();
    let mut senders: Vec<Sender> = Vec::new();
    for (key, amount) in keys.into_iter().zip(amounts) {
        let Some(bytes) = amount.as_f64().filter(|n| *n > 0.) else {
            continue;
        };
        let mut fields = key.split('\n').skip(1);
        let (Some(room), Some(ik)) = (fields.next(), fields.next()) else {
            continue;
        };
        let i = *indices.entry(ik.to_owned()).or_insert_with(|| {
            let i = senders.len();
            senders.push(Sender {
                ik: ik.into(),
                total: 0.,
                rooms: vec![],
            });
            i
        });
        senders[i].total += bytes;
        senders[i].rooms.push((room.into(), bytes));
    }
    senders.sort_by(|a, b| {
        (a.ik == me)
            .cmp(&(b.ik == me))
            .then_with(|| b.total.total_cmp(&a.total))
    });
    senders
        .into_iter()
        .flat_map(|Sender { ik, mut rooms, .. }| {
            rooms.sort_by(|a, b| b.1.total_cmp(&a.1));
            rooms.into_iter().map(move |(room, _)| (room, ik.clone()))
        })
        .collect()
}

/// A sender-index or ballot-index cursor. The browser supplies only the in-order
/// metadata and the size of eligible bodies. Never evict an unacknowledged upload.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Body {
    pub id: String,
    pub sort_key: String,
    pub layer: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub back: Option<f64>,
    #[serde(default)]
    pub purged: bool,
    #[serde(default)]
    pub redacted: bool,
}

#[derive(Default, Serialize)]
pub struct Victims {
    pub ids: Vec<String>,
    pub late: Vec<String>,
    pub seen: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

pub struct Eviction {
    ballots: bool,
    need: f64,
    max: usize,
    walk: usize,
    grace: f64,
    now: f64,
    taken: f64,
    recent: f64,
    last: Option<String>,
    out: Victims,
}

impl Eviction {
    pub fn new(ballots: bool, need: f64, max: usize, walk: usize, grace: f64, now: f64) -> Self {
        Self {
            ballots,
            need,
            max,
            walk,
            grace,
            now,
            taken: 0.,
            recent: 0.,
            last: None,
            out: Victims::default(),
        }
    }

    pub fn more(&self) -> bool {
        self.out.seen < self.walk
            && self.out.ids.len() < self.max
            && (self.taken < self.need || (!self.ballots && self.out.ids.is_empty()))
    }

    /// Return true only if the host should consult the outbox and measure this row.
    pub fn consider(&mut self, body: &Body) -> bool {
        self.out.seen += 1;
        self.last = Some(body.sort_key.clone());
        if body.layer.as_deref() != Some("c")
            || body.purged
            || body.redacted
            || body.kind == "purge"
        {
            return false;
        }
        self.out.from.get_or_insert_with(|| body.sort_key.clone());
        if self.in_grace(body) {
            !self.ballots
                && self.out.late.len() < self.max
                && (self.recent < self.need || self.out.late.is_empty())
        } else {
            true
        }
    }

    fn in_grace(&self, body: &Body) -> bool {
        body.back.is_some_and(|at| self.now - at < self.grace)
    }

    pub fn take(&mut self, body: Body, bytes: f64) {
        if self.in_grace(&body) {
            self.recent += bytes;
            self.out.late.push(body.id);
        } else {
            self.taken += bytes;
            self.out.ids.push(body.id);
        }
    }

    pub fn finish(mut self) -> Victims {
        self.out.from = self.out.from.or(self.last);
        self.out
    }
}

/// A device that cannot open a row cannot rewrite it. On expiry the outbox entry and
/// attachments must still be removed, including after an earlier body eviction.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    pub rewrite: bool,
    pub expire: bool,
    pub evict: bool,
    pub retain_files: bool,
    pub counted: bool,
}

pub fn removal(mode: &str, unreadable: bool, timed: bool, purged: bool) -> Removal {
    let expire = mode == "expire";
    Removal {
        rewrite: !unreadable,
        expire,
        evict: mode == "evict",
        retain_files: !expire && timed,
        counted: !unreadable && !purged,
    }
}
