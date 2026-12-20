//! Index writes, limits and candidate intersection. Tokenization uses the same Unicode
//! tables as the rest of the client. Only the caller opens the message bodies.
use serde::Serialize;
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

#[derive(Serialize)]
pub struct Match {
    pub room: String,
    pub id: String,
    pub sk: String,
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
