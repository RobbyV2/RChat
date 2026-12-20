//! Operate on immutable ping metadata. The caller retains the original sealed boxes.
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Indices into the concatenation of the current log and newly arrived rows.
pub fn keep(
    rows: &[(String, f64)],
    existing: usize,
    now: f64,
    keep_ms: f64,
    max: usize,
) -> Vec<usize> {
    let mut seen = BTreeSet::new();
    let mut order: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, (id, at))| {
            let added = seen.insert(id);
            ((i < existing || added) && now - at <= keep_ms).then_some(i)
        })
        .collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&rows[a], &rows[b]);
        y.1.total_cmp(&x.1).then_with(|| y.0.cmp(&x.0))
    });
    order.truncate(max);
    order
}

#[derive(Deserialize, PartialEq)]
pub struct Ping {
    pub id: String,
    pub room: String,
    pub ch: Option<String>,
    pub thread: Option<String>,
    pub actor: String,
    pub seq: u64,
    #[serde(default)]
    pub seen: bool,
}

#[derive(Deserialize)]
pub struct Counter {
    pub peer: Option<String>,
    pub seq: u64,
}

/// Recheck the row just before marking it. A device may have changed rooms or read
/// through that position while the caller was opening a sealed ping outside the lock.
pub fn markable(
    log: Vec<Ping>,
    opened: Vec<Ping>,
    counters: BTreeMap<String, Counter>,
) -> Vec<String> {
    let by_id: BTreeMap<_, _> = opened.iter().map(|p| (&p.id, p)).collect();
    log.into_iter()
        .filter_map(|p| {
            if p.seen || **by_id.get(&p.id)? != p {
                return None;
            }
            let key = match &p.ch {
                None => p.room.clone(),
                Some(ch) => format!("{}/{ch}", p.room),
            };
            let counter = counters.get(&key)?;
            if counter.peer.as_deref() != p.ch.is_none().then_some(p.actor.as_str()) {
                return None;
            }
            (p.thread.is_some() || p.seq > counter.seq).then_some(p.id)
        })
        .collect()
}

/// Build the durable arrival row before the host seals its private fields.
#[derive(Deserialize)]
pub struct Arrival {
    pub id: String,
    pub room: String,
    pub ch: Option<String>,
    pub kind: String,
    pub actor: String,
    pub at: u64,
    pub seq: u64,
    pub emoji: Option<String>,
    pub target: Option<String>,
    pub thread: Option<String>,
    pub groups: Option<serde_json::Value>,
    pub uncounted: bool,
}

impl Arrival {
    pub fn record(self) -> serde_json::Value {
        let reaction = self.kind == "reaction";
        let mut row = serde_json::json!({
            "id":self.id,"room":self.room,"ch":self.ch,"kind":self.kind,
            "actor":self.actor,"at":self.at,"seq":self.seq,
            "emoji":self.emoji.filter(|_|reaction),"target":self.target.filter(|_|reaction),
            "seen":false,"thread":self.thread
        });
        if let Some(groups) = self.groups {
            row["groups"] = groups;
            if self.uncounted {
                row["uncounted"] = true.into();
            }
        }
        row
    }
}
