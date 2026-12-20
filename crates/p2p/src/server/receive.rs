//! Waiting for ACL parents and for the local clock. A checked wire is opaque here, so a
//! browser can hold the original object and a native host can hold its parsed record.
use crate::acl::reach::{Map, Set};
use serde::Deserialize;

struct Pending<T> {
    wire: T,
    received: f64,
    size: u64,
    missing: Set<String>,
}
struct Future<T> {
    wire: T,
    received: f64,
    device: String,
    due: f64,
}

#[derive(Deserialize)]
pub struct Park {
    pub missing: Vec<String>,
    pub size: u64,
    pub max: usize,
    pub bytes: u64,
}

pub struct Waiting<T> {
    pending: Map<String, Pending<T>>,
    bytes: u64,
    waits: Map<String, Set<String>>,
    rejected: Set<String>,
    held: Map<String, Future<T>>,
}

impl<T> Default for Waiting<T> {
    fn default() -> Self {
        Self {
            pending: Map::default(),
            bytes: 0,
            waits: Map::default(),
            rejected: Set::default(),
            held: Map::default(),
        }
    }
}

impl<T> Waiting<T> {
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
    pub fn held(&self) -> usize {
        self.held.len()
    }
    pub fn rejected(&self, id: &str) -> bool {
        self.rejected.contains(id)
    }
    pub fn waiting(&self, id: &str) -> bool {
        self.waits.contains_key(id)
    }
    pub fn missing(&self) -> Vec<&str> {
        self.waits.keys().map(String::as_str).collect()
    }

    /// A batch may not skip a release, a retry or a known refusal.
    pub fn barrier(&self, id: &str) -> bool {
        self.waiting(id)
            || self.pending.contains_key(id)
            || self.held.contains_key(id)
            || self.rejected(id)
    }

    /// Replays cannot move the start of a disappearing message's timer.
    pub fn first(&self, id: &str, now: f64) -> f64 {
        self.pending
            .get(id)
            .map_or(now, |p| p.received.min(now))
            .min(self.held.get(id).map_or(now, |h| h.received))
    }

    pub fn park(&mut self, id: String, wire: T, received: f64, request: Park) {
        if self.pending.contains_key(&id) {
            return;
        }
        let Park {
            missing,
            size,
            max,
            bytes,
        } = request;
        let missing: Set<_> = missing.into_iter().collect();
        for parent in &missing {
            self.waits
                .entry(parent.clone())
                .or_default()
                .insert(id.clone());
        }
        self.pending.insert(
            id,
            Pending {
                wire,
                received,
                size,
                missing,
            },
        );
        self.bytes += size;
        // A single oversized event still gets a chance at release.
        while self.pending.len() > max || (self.bytes > bytes && self.pending.len() > 1) {
            let (id, row) = self.pending.shift_remove_index(0).unwrap();
            self.unlink(&id, &row);
        }
    }

    fn unlink(&mut self, id: &str, row: &Pending<T>) {
        self.bytes -= row.size;
        for parent in &row.missing {
            if let Some(children) = self.waits.get_mut(parent) {
                children.shift_remove(id);
                if children.is_empty() {
                    self.waits.shift_remove(parent);
                }
            }
        }
    }

    pub fn reject(&mut self, id: String, keep: usize) {
        let mut stack = vec![id];
        while let Some(parent) = stack.pop() {
            self.rejected.insert(parent.clone());
            if let Some(children) = self.waits.shift_remove(&parent) {
                for child in children {
                    if let Some(p) = self.pending.shift_remove(&child) {
                        self.unlink(&child, &p);
                        stack.push(child);
                    }
                }
            }
        }
        // The cap applies to descendants as well as to the original refusal.
        if self.rejected.len() > keep {
            self.rejected.drain(..self.rejected.len() - keep);
        }
    }

    /// Resolve just one parent. Its ready children are taken in receipt order by the
    /// caller, which may reject a child and hence remove another waiting descendant.
    pub fn release(&mut self, parent: &str) -> Vec<String> {
        let Some(children) = self.waits.shift_remove(parent) else {
            return vec![];
        };
        children
            .into_iter()
            .filter(|id| {
                self.pending.get_mut(id).is_some_and(|p| {
                    p.missing.shift_remove(parent);
                    p.missing.is_empty()
                })
            })
            .collect()
    }

    pub fn take(&mut self, id: &str) -> Option<T> {
        let p = self.pending.shift_remove(id)?;
        self.unlink(id, &p);
        Some(p.wire)
    }

    pub fn hold(
        &mut self,
        id: String,
        wire: T,
        received: f64,
        device: String,
        due: f64,
        max: usize,
    ) {
        if self.held.contains_key(&id)
            || self.held.values().filter(|h| h.device == device).count() >= max
        {
            return;
        }
        self.held.insert(
            id,
            Future {
                wire,
                received,
                device,
                due,
            },
        );
    }
    pub fn due(&self, now: f64) -> Vec<&str> {
        self.held
            .iter()
            .filter(|(_, h)| h.due <= now)
            .map(|(id, _)| id.as_str())
            .collect()
    }
    pub fn resume(&mut self, id: &str) -> Option<T> {
        self.held.shift_remove(id).map(|h| h.wire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pending(ids: &[&str], size: u64) -> Park {
        Park {
            missing: ids.iter().map(|x| x.to_string()).collect(),
            size,
            max: 3,
            bytes: 10,
        }
    }
    #[test]
    fn duplicate_delivery_preserves_first_receipt_and_dependencies() {
        let mut q = Waiting::default();
        q.park("x".into(), 1, 100., pending(&["a", "b", "a"], 4));
        q.park("x".into(), 2, 200., pending(&["other"], 4));
        q.park("y".into(), 3, 125., pending(&["b"], 4));
        assert_eq!(q.first("x", 230.), 100.);
        assert_eq!(q.missing(), ["a", "b"]);
        assert!(q.release("a").is_empty());
        assert_eq!(q.release("b"), ["x", "y"]);
        assert_eq!(q.take("x"), Some(1));
        assert_eq!(q.take("y"), Some(3));
        assert_eq!(q.bytes, 0);
    }
    #[test]
    fn evictions_unlink_all_parents_and_cascading_refusals_are_bounded() {
        let mut q = Waiting::default();
        q.park("old".into(), (), 0., pending(&["a", "b"], 7));
        q.park("x".into(), (), 0., pending(&["b", "c"], 6));
        assert_eq!(q.missing(), ["b", "c"]);
        q.park("y".into(), (), 0., pending(&["x", "z"], 1));
        q.reject("c".into(), 2);
        assert!(q.missing().is_empty());
        assert_eq!(q.pending(), 0);
        assert!(q.rejected("x") && q.rejected("y"));
        assert_eq!(q.rejected.len(), 2);
        q.park("large".into(), (), 0., pending(&["b"], 20));
        assert_eq!(q.pending(), 1);
    }
    #[test]
    fn future_events_are_limited_per_device_and_keep_the_first_wire() {
        let mut q = Waiting::default();
        for (id, dev, at) in [("x", "d", 10), ("x", "d", 11), ("y", "d", 8), ("z", "e", 9)] {
            q.hold(id.into(), at, 1., dev.into(), at as f64, 1);
        }
        assert_eq!(q.held(), 2);
        assert_eq!(q.due(9.), ["z"]);
        assert_eq!(q.due(10.), ["x", "z"]);
        assert_eq!(q.resume("x"), Some(10));
        assert!(!q.barrier("x"));
    }
}
