//! A reconciliation keeps a fixed snapshot for the run. Its questions and pulls share
//! the same request counter, but only one range question is ever outstanding.

use std::collections::HashSet;

use super::{Get, Link};
use crate::proto::reconcile::{self, IdSet, Range, Reconciler};

const KEEP_MS: f64 = 30_000.0;

#[derive(Default)]
pub struct Ranges {
    asking: Option<Reconciler>,
    started: Option<f64>,
    rid: Option<u64>,
    answering: Option<(f64, IdSet)>,
    need: Vec<String>,
}

impl Ranges {
    pub fn asking(&self) -> bool {
        self.asking.is_some()
    }

    pub fn expects(&self, rid: u64) -> bool {
        self.rid == Some(rid)
    }

    pub fn pending(&self) -> bool {
        !self.need.is_empty()
    }

    pub fn fresh(&self, now: f64) -> bool {
        self.answering
            .as_ref()
            .is_some_and(|(at, _)| now - at <= KEEP_MS)
    }

    pub fn answer(
        &mut self,
        now: f64,
        ids: Option<Vec<String>>,
        ranges: &[Range],
    ) -> Option<Vec<Range>> {
        if let Some(ids) = ids {
            self.answering = Some((now, IdSet::new(ids)));
        }
        let (_, set) = self.answering.as_ref()?;
        Some(reconcile::answer(set, ranges))
    }

    pub fn take(&mut self, rid: u64, ranges: &[Range]) -> bool {
        if !self.expects(rid) {
            return false;
        }
        let Some(asking) = self.asking.as_mut() else {
            return false;
        };
        asking.take(ranges);
        self.rid = None;
        true
    }
}

impl Link {
    pub fn reconcile(&self, now: f64, heads: usize) -> bool {
        self.heads.rs
            && heads > self.limits.ranges_heads
            && !self.ranges.asking()
            && self.ranges.started.is_none_or(|at| now - at > KEEP_MS)
    }

    pub fn start(&mut self, now: f64, ids: Vec<String>) -> bool {
        if self.ranges.asking() {
            return false;
        }
        self.ranges.asking = Some(Reconciler::new(IdSet::new(ids)));
        self.ranges.started = Some(now);
        true
    }

    pub fn question(&mut self) -> Option<(u64, Vec<Range>)> {
        if self.ranges.rid.is_some() {
            return None;
        }
        let rec = self.ranges.asking.as_mut()?;
        if let Some(q) = rec.question() {
            self.rid += 1;
            self.ranges.rid = Some(self.rid);
            return Some((self.rid, q));
        }
        self.ranges.need = std::mem::take(&mut rec.learned.need);
        self.ranges
            .need
            .retain(|id| !self.pulls.unavailable.contains(id));
        self.ranges.asking = None;
        None
    }

    pub fn need(&self) -> Option<&[String]> {
        if self.pulls.getting() || self.pulls.requests.len() >= self.limits.requests {
            return None;
        }
        let ids = &self.ranges.need;
        Some(&ids[..self.limits.get_ids.min(ids.len())])
    }

    pub fn fetch_need(&mut self, held: Vec<String>) -> Option<Get> {
        self.need()?;
        let held: HashSet<_> = held.into_iter().collect();
        self.ranges
            .need
            .retain(|id| !held.contains(id) && !self.pulls.unavailable.contains(id));
        let ids = self.need()?.to_vec();
        let get = self.get(ids)?;
        self.ranges.need.drain(..get.ids.len());
        Some(get)
    }
}
