//! Ordering through seals and coverage of a device's earlier content.
use crate::{
    acl::{
        reach::{Map, Set},
        rules::quantum_rules,
    },
    proto::{event2::SEAL, purge::is_removal},
};
use serde::Deserialize;
use std::collections::VecDeque;

// Bounds on reading a device chain, seal depth and total reads for a single order query.
const CHAIN_LOOK: usize = 64;
const SEAL_LOOK: usize = 16;
const SEAL_VISITS: usize = 256;

pub struct Order {
    queue: VecDeque<(String, usize)>,
    seen: Set<String>,
    out: Set<String>,
    kinds: Vec<String>,
    device: Option<String>,
    remaining: usize,
}
impl Order {
    pub fn new(parents: Vec<String>, device: Option<String>, kinds: Vec<String>) -> Self {
        Self {
            queue: parents.into_iter().map(|id| (id, 0)).collect(),
            seen: Set::default(),
            out: Set::default(),
            device,
            kinds,
            remaining: CHAIN_LOOK,
        }
    }
    /// Read seals breadth first. At either bound a parent stays in the answer as-is.
    /// The last walk follows cprev, and only within the starting event's device.
    pub fn request(&mut self) -> Option<String> {
        while let Some((id, depth)) = self.queue.front() {
            if !self.seen.insert(id.clone()) {
                self.queue.pop_front();
            } else if *depth < SEAL_LOOK && self.seen.len() <= SEAL_VISITS {
                return Some(id.clone());
            } else {
                self.out.insert(id.clone());
                self.queue.pop_front();
            }
        }
        (self.remaining > 0).then(|| self.device.clone()).flatten()
    }
    pub fn visit(
        &mut self,
        kind: Option<&str>,
        own: bool,
        parents: Vec<String>,
        previous: Option<String>,
    ) {
        if let Some((id, depth)) = self.queue.pop_front() {
            if kind == Some(SEAL) {
                self.queue
                    .extend(parents.into_iter().map(|p| (p, depth + 1)));
            } else {
                self.out.insert(id);
            }
        } else if let Some(id) = self.device.take()
            && own
            && let Some(kind) = kind
        {
            self.remaining -= 1;
            if self.kinds.iter().any(|k| k == kind) {
                self.out.insert(id);
            } else {
                self.device = previous;
            }
        }
    }
    pub fn finish(self) -> Vec<String> {
        self.out.into_iter().collect()
    }
}

pub fn state(
    rules: Option<i64>,
    vouched: bool,
    received: f64,
    now: f64,
    wait: f64,
) -> Option<&'static str> {
    if !quantum_rules(rules) {
        return None;
    }
    Some(if vouched {
        "verified"
    } else if now - received < wait {
        "pending"
    } else {
        "unverified"
    })
}

#[derive(Default)]
pub struct Seals {
    gaps: Map<(String, String), i64>,
    unmarked: Set<String>,
    owed: usize,
}

impl Seals {
    pub fn gap(&mut self, dev: String, id: String, seq: i64) {
        self.gaps
            .entry((dev, id))
            .and_modify(|n| *n = (*n).max(seq))
            .or_insert(seq);
    }
    pub fn covered(&self, dev: String, id: String) -> Option<i64> {
        self.gaps.get(&(dev, id)).copied()
    }
    pub fn complete(&mut self, dev: String, id: String) {
        self.gaps.shift_remove(&(dev, id));
    }
    /// The room cursor may encounter a covered successor first, or its uncovered
    /// predecessor first. Both orders must leave the same gap after restart.
    pub(super) fn observe(&mut self, row: Stored) {
        if row.vouched {
            self.complete(row.dev.clone(), row.id);
        } else if row.quantum {
            self.unmarked.insert(row.id);
        }
        if (row.kind == SEAL || row.vouched)
            && let Some(id) = row.previous
            && (!row.held || self.unmarked.contains(&id))
        {
            self.gap(row.dev, id, row.seq);
        }
    }
    pub fn restore(&mut self) -> Vec<(&str, &str, i64)> {
        let unmarked = std::mem::take(&mut self.unmarked);
        self.gaps
            .iter()
            .filter(|((_, id), _)| unmarked.contains(id))
            .map(|((dev, id), seq)| (dev.as_str(), id.as_str(), *seq))
            .collect()
    }
    /// A cache reload replaces the gap index without changing outstanding seal debt.
    pub fn adopt(&mut self, loaded: Self) {
        self.gaps = loaded.gaps;
        self.unmarked = loaded.unmarked;
    }
    pub fn owed(&self) -> bool {
        self.owed > 0
    }
    pub fn resume(&mut self) {
        self.owed = self.owed.max(1);
    }
    pub fn clear(&mut self) {
        self.owed = 0;
    }
    pub fn owe(&mut self, kind: &str, after: usize) -> &'static str {
        if kind == SEAL {
            return "none";
        }
        self.owed += 1;
        if is_removal(kind) {
            "now"
        } else if self.owed >= after {
            "soon"
        } else {
            "timer"
        }
    }
}

pub(super) struct Stored {
    pub(super) dev: String,
    pub(super) id: String,
    pub(super) seq: i64,
    pub(super) previous: Option<String>,
    pub(super) held: bool,
    pub(super) vouched: bool,
    pub(super) quantum: bool,
    pub(super) kind: String,
}

#[derive(Deserialize)]
pub struct Record {
    room: String,
    layer: Option<String>,
    dev: Option<String>,
    sender: Option<String>,
    seq: Option<i64>,
    #[serde(default)]
    vouched: bool,
    #[serde(default)]
    imp: bool,
    #[serde(default)]
    unreadable: bool,
}
impl Record {
    fn matches(&self, room: &str, dev: &str) -> bool {
        self.room == room
            && self.layer.as_deref() == Some("c")
            && self.dev.as_deref() == Some(dev)
            && !self.vouched
    }
    pub fn covered(&self, room: &str, dev: &str, successor: i64) -> bool {
        self.matches(room, dev) && self.seq.is_some_and(|seq| seq < successor)
    }
    pub fn local_head(&self, room: &str, dev: &str, me: &str, outbox: Option<&str>) -> bool {
        self.matches(room, dev)
            && self.sender.as_deref() == Some(me)
            && outbox == Some(room)
            && !self.imp
            && !self.unreadable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seal_order_skips_cycles_and_preserves_first_appearance() {
        let mut order = Order::new(
            vec!["seal".into(), "b".into(), "b".into()],
            Some("c".into()),
            vec!["msg".into()],
        );
        assert_eq!(order.request().as_deref(), Some("seal"));
        order.visit(Some(SEAL), false, vec!["seal".into(), "a".into()], None);
        for id in ["b", "a", "c"] {
            assert_eq!(order.request().as_deref(), Some(id));
            order.visit(Some("msg"), true, vec![], None);
        }
        assert_eq!(order.request(), None);
        assert_eq!(order.finish(), ["b", "a", "c"]);
    }
    #[test]
    fn a_cross_device_cprev_cannot_order_two_messages() {
        let mut order = Order::new(vec![], Some("x".into()), vec!["msg".into()]);
        assert_eq!(order.request().as_deref(), Some("x"));
        order.visit(Some("msg"), false, vec![], Some("a".into()));
        assert!(order.request().is_none());
        assert!(order.finish().is_empty());
    }
    #[test]
    fn coverage_needs_a_matching_device_and_a_strictly_earlier_sequence() {
        let r: Record =
            serde_json::from_str(r#"{"room":"r","dev":"d","layer":"c","sender":"me","seq":3}"#)
                .unwrap();
        assert!(r.covered("r", "d", 4));
        assert!(!r.covered("r", "d", 3));
        assert!(!r.covered("r", "other", 4));
        assert!(!r.local_head("r", "d", "me", None));
        assert!(r.local_head("r", "d", "me", Some("r")));
    }
    #[test]
    fn restored_gaps_ignore_cursor_order_and_keep_the_highest_successor() {
        for first in [true, false] {
            let mut seals = Seals::default();
            let entry = |seal: bool| Stored {
                dev: "d".into(),
                id: if seal { "s" } else { "x" }.into(),
                seq: if seal { 3 } else { 2 },
                previous: seal.then(|| "x".to_string()),
                held: !first,
                vouched: false,
                quantum: true,
                kind: if seal { SEAL } else { "msg" }.into(),
            };
            seals.observe(entry(first));
            seals.observe(entry(!first));
            seals.gap("d".into(), "x".into(), 1);
            assert_eq!(seals.restore(), [("d", "x", 3)]);
            assert!(seals.restore().is_empty());
        }
    }
    #[test]
    fn a_removal_is_sealed_immediately() {
        let mut s = Seals::default();
        assert_eq!(s.owe("msg", 2), "timer");
        assert_eq!(s.owe("msg", 2), "soon");
        assert_eq!(s.owe("redact", 2), "now");
        s.clear();
        assert_eq!(s.owe(SEAL, 2), "none");
        assert!(!s.owed());
        assert_eq!(state(Some(6), false, 100., 109., 10.), Some("pending"));
        assert_eq!(state(Some(6), false, 100., 110., 10.), Some("unverified"));
        assert_eq!(state(Some(5), true, 100., 110., 10.), None);
    }
}
