//! Index writes, limits and candidate intersection. Tokenization uses the same Unicode
//! tables as the rest of the client. Only the caller opens the message bodies.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub fn row_bytes(room: &str, token: &str, id: &str, head: &str) -> usize {
    16 + room.encode_utf16().count()
        + token.len()
        + id.encode_utf16().count()
        + head.encode_utf16().count()
}

/// Keep words from the original first, then its author's edits in display order.
/// An out-of-order edit can contribute words only within the rows still available.
pub fn planned(words: Vec<Vec<String>>, held: BTreeSet<String>, max: usize) -> Vec<String> {
    let mut found = BTreeSet::new();
    words
        .into_iter()
        .flatten()
        .filter(|word| found.insert(word.clone()))
        .take(max)
        .filter(|word| !held.contains(word))
        .take(max.saturating_sub(held.len()))
        .collect()
}

#[derive(Deserialize, Serialize)]
pub struct Match {
    pub room: String,
    pub id: String,
    pub sk: String,
}

/// Metadata filters used before opening the bodies of a batch. Search times are
/// exclusive bounds in seconds, while an event's effective timestamp is in ms.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    ch: Option<String>,
    from: Option<BTreeSet<String>>,
    has_file: bool,
    before_ts: Option<f64>,
    after_ts: Option<f64>,
}

impl Filter {
    pub fn allows(&self, ch: &str, sender: &str, file: bool, ms: f64) -> bool {
        self.ch.as_deref().is_none_or(|c| c == ch)
            && self
                .from
                .as_ref()
                .is_none_or(|authors| authors.contains(sender))
            && (!self.has_file || file)
            && self.before_ts.is_none_or(|t| ms < t * 1000.)
            && self.after_ts.is_none_or(|t| ms > t * 1000.)
    }
}

/// Merge author and room scans as they arrive. The event id ends the sort key,
/// so seeing one record through multiple indexes consumes just one slot.
pub struct Pool {
    rows: BTreeMap<String, Match>,
    max: usize,
    more: bool,
}

impl Pool {
    pub fn new(max: usize) -> Self {
        Self {
            rows: BTreeMap::new(),
            max,
            more: false,
        }
    }

    pub fn insert(&mut self, row: Match) {
        self.rows.insert(row.sk.clone(), row);
        if self.rows.len() > self.max {
            self.rows.pop_first();
            self.more = true;
        }
    }

    pub fn merge(&mut self, rows: Vec<Match>, more: bool) {
        self.more |= more;
        for row in rows {
            self.insert(row);
        }
    }

    pub fn take(&mut self) -> (Vec<Match>, bool) {
        let rows = std::mem::take(&mut self.rows).into_values().rev().collect();
        (rows, std::mem::take(&mut self.more))
    }
}

#[derive(Default)]
pub struct Candidates(BTreeMap<String, String>);

impl Candidates {
    pub fn start(rows: Vec<(String, String)>, before: Option<&str>) -> Self {
        let mut sk = BTreeMap::new();
        for (id, head) in rows {
            let key = format!("{head}.{id}");
            if before.is_none_or(|b| key.as_str() < b) {
                sk.insert(id, key);
            }
        }
        Self(sk)
    }
    pub fn intersect(&mut self, ids: &BTreeSet<String>) {
        self.0.retain(|id, _| ids.contains(id));
    }
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn finish(self, room: &str, max: usize) -> (Vec<Match>, bool) {
        let mut list: Vec<_> = self
            .0
            .into_iter()
            .map(|(id, sk)| Match {
                room: room.into(),
                id,
                sk,
            })
            .collect();
        list.sort_unstable_by(|a, b| b.sk.cmp(&a.sk));
        let more = list.len() > max;
        list.truncate(max);
        (list, more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pool_counts_distinct_records_and_remembers_unread_ranges() {
        let row = |id: &str| Match {
            room: "one".into(),
            id: id.into(),
            sk: format!("123.{id}"),
        };
        let mut pool = Pool::new(2);
        pool.merge(vec![row("b"), row("a"), row("b")], false);
        let (rows, more) = pool.take();
        assert!(!more);
        assert_eq!(rows[0].id, "b");
        assert_eq!(rows[1].id, "a");
        pool.merge(vec![row("b"), row("a"), row("c")], false);
        let (rows, more) = pool.take();
        assert!(more);
        assert_eq!(rows[0].id, "c");
        assert_eq!(rows[1].id, "b");
        pool.merge(vec![row("a")], true);
        assert!(pool.take().1);
    }

    #[test]
    fn metadata_filters_are_intersections_with_exclusive_times() {
        let f: Filter = serde_json::from_str(
            r#"{"ch":"c","from":["a","a"],"hasFile":true,"beforeTs":2,"afterTs":1}"#,
        )
        .unwrap();
        assert!(f.allows("c", "a", true, 1001.));
        assert!(!f.allows("c", "a", true, 1000.));
        assert!(!f.allows("c", "a", true, 2000.));
        assert!(!f.allows("d", "a", true, 1001.));
        assert!(!f.allows("c", "b", true, 1001.));
        assert!(!f.allows("c", "a", false, 1001.));
    }
}
