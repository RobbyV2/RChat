//! Pending reports and the moderator's inbox. The host stores evidence opaquely
//! and applies a decision in the same transaction that supplied the current rows.
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const RETRY_MS: f64 = 7. * 86_400_000.;
const QUEUED: usize = 50;
const OPEN: usize = 10;
const KEPT: usize = 500;

/// A completed delivery removes only what that recipient acknowledged. Concurrent
/// appends survive, including ones that arrived while the recipient was offline.
pub fn pending(queue: Vec<(String, f64)>, sent: &BTreeSet<String>, now: f64) -> Vec<usize> {
    let mut keep: Vec<_> = queue
        .into_iter()
        .enumerate()
        .rev()
        .filter(|(_, (id, at))| now - at < RETRY_MS && !sent.contains(id))
        .take(QUEUED)
        .map(|(idx, _)| idx)
        .collect();
    keep.reverse();
    keep
}

#[derive(Deserialize)]
pub struct Row {
    id: String,
    from: String,
    at: i64,
    status: String,
}

impl Row {
    fn closed(&self) -> bool {
        matches!(self.status.as_str(), "resolved" | "dismissed")
    }
}

/// None refuses a new delivery. Otherwise delete these rows while saving it.
/// The caller passes just one room's inbox, in primary key order.
pub fn admit(kept: Vec<Row>, author: &str) -> Option<Vec<String>> {
    if kept
        .iter()
        .filter(|r| r.from == author && !r.closed())
        .count()
        >= OPEN
    {
        return None;
    }
    let over = (kept.len() + 1).saturating_sub(KEPT);
    if over == 0 {
        return Some(vec![]);
    }
    let mut closed: Vec<_> = kept.iter().filter(|r| r.closed()).collect();
    closed.sort_by_key(|r| r.at);
    let mut gone: Vec<_> = closed
        .into_iter()
        .take(over)
        .map(|r| r.id.clone())
        .collect();
    while gone.len() < over {
        let mut by: BTreeMap<&str, (usize, usize, &Row)> = BTreeMap::new();
        for (idx, row) in kept.iter().enumerate() {
            if gone.contains(&row.id) {
                continue;
            }
            let (count, _, oldest) = by.entry(&row.from).or_insert((0, idx, row));
            *count += 1;
            if row.at < oldest.at {
                *oldest = row;
            }
        }
        // A new open report counts toward its author's share, even though its
        // evidence has not been stored yet. Never acknowledge and evict it at once.
        if let Some((count, _, _)) = by.get_mut(author) {
            *count += 1;
        }
        let (_, _, victim) = by
            .into_values()
            .max_by_key(|(count, idx, _)| (*count, std::cmp::Reverse(*idx)))?;
        gone.push(victim.id.clone());
    }
    Some(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_expires_old_rows_and_only_drops_delivered_ids() {
        let queue = (0..55).map(|i| (i.to_string(), i as f64)).collect();
        assert_eq!(
            pending(queue, &BTreeSet::new(), 60.),
            (5..55).collect::<Vec<_>>()
        );
        let queue = (0..6).map(|i| (i.to_string(), i as f64)).collect();
        assert_eq!(
            pending(queue, &BTreeSet::from(["4".into()]), RETRY_MS + 2.),
            [3, 5]
        );
    }

    #[test]
    fn closed_then_most_prolific_and_a_separate_open_limit() {
        let rows = |n| {
            (0..n)
                .map(|i| Row {
                    id: i.to_string(),
                    from: (i % 100).to_string(),
                    at: i,
                    status: "open".into(),
                })
                .collect::<Vec<_>>()
        };
        let mut full = rows(KEPT as i64);
        full[300].status = "dismissed".into();
        assert_eq!(admit(full, "6").unwrap(), ["300"]);
        assert_eq!(admit(rows(KEPT as i64), "6").unwrap(), ["6"]);
        let mut spam = rows(OPEN as i64);
        for row in &mut spam {
            row.from = "one".into();
        }
        assert!(admit(spam, "one").is_none());
    }
}
