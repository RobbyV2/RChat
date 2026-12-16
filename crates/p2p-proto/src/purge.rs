//! A purge deletes many messages of one channel (or one thread, or a direct conversation) at
//! once: the ones it lists, or the ones a time range covers. Whether it may delete a message is
//! decided where it is shown, message by message.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::content::is_event_id;
use crate::keys::is_key_id;

/// Most messages a purge lists, and most it leaves out of a range.
pub const PURGE_IDS: usize = 200;

pub fn is_removal(t: &str) -> bool {
    t == "redact" || t == "purge"
}

/// Messages signed after `from` (none: from the start), up to `to`; only `by`'s when set.
#[derive(Clone, Debug, PartialEq)]
pub struct PurgeRange {
    pub to: f64,
    pub from: Option<f64>,
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Purge {
    /// The thread a range stays in; none: the messages outside threads.
    pub thread: Option<String>,
    /// The listed ids, each once, in the order listed.
    pub ids: Option<Vec<String>>,
    pub range: Option<PurgeRange>,
    pub except: BTreeSet<String>,
}

/// A field that is absent reads as none; one that is present must parse.
fn field<'a, T>(
    c: &'a Map<String, Value>,
    k: &str,
    read: impl Fn(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    match c.get(k) {
        None => Some(None),
        Some(v) => read(v).map(Some),
    }
}

fn event_ids(v: &Value) -> Option<Vec<String>> {
    let l = v.as_array()?;
    if l.len() > PURGE_IDS {
        return None;
    }
    l.iter()
        .map(|x| is_event_id(x).then(|| x.as_str().map(str::to_string))?)
        .collect()
}

fn whole_at_least_0(v: &Value) -> Option<f64> {
    let n = v.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n >= 0.0).then_some(n)
}

fn range_of(v: &Value) -> Option<PurgeRange> {
    let o = v.as_object()?;
    Some(PurgeRange {
        to: whole_at_least_0(o.get("to")?)?,
        from: field(o, "from", whole_at_least_0)?,
        by: field(o, "by", |b| {
            is_key_id(b).then(|| b.as_str().map(str::to_string))?
        })?,
    })
}

/// The purge a content says, or none when it says none that can be read. Fields this version
/// does not know are left alone.
pub fn read_purge(c: &Value) -> Option<Purge> {
    let o = c.as_object()?;
    let thread = field(o, "thread", |t| {
        is_event_id(t).then(|| t.as_str().map(str::to_string))?
    })?;
    let ids = field(o, "ids", |v| event_ids(v).filter(|l| !l.is_empty()))?;
    let range = field(o, "range", range_of)?;
    let except = field(o, "except", event_ids)?;
    match (ids, range) {
        (Some(ids), None) => except.is_none().then(|| Purge {
            thread,
            ids: Some(
                ids.iter()
                    .enumerate()
                    .filter(|(i, id)| !ids[..*i].contains(id))
                    .map(|(_, id)| id.clone())
                    .collect(),
            ),
            range: None,
            except: BTreeSet::new(),
        }),
        (None, Some(range)) => Some(Purge {
            thread,
            ids: None,
            range: Some(range),
            except: except.unwrap_or_default().into_iter().collect(),
        }),
        _ => None,
    }
}

/// A message a purge may name: its id, when it was signed, who wrote it, and the thread it is a
/// reply in.
pub struct PurgeTarget<'a> {
    pub id: &'a str,
    pub ts: f64,
    pub author: &'a str,
    pub thread: Option<&'a str>,
}

/// Whether a purge signed at `at` names `t`: listed, or inside its range and thread, by the
/// author it asks for, and not left out. A range never reaches past the purge's own time.
pub fn purge_names(p: &Purge, at: f64, t: &PurgeTarget) -> bool {
    if let Some(ids) = &p.ids {
        return ids.iter().any(|id| id == t.id);
    }
    let Some(r) = &p.range else {
        return false;
    };
    if p.except.contains(t.id) || p.thread.as_deref() != t.thread {
        return false;
    }
    if r.by.as_deref().is_some_and(|by| by != t.author) {
        return false;
    }
    r.from.is_none_or(|from| from < t.ts) && t.ts <= r.to.min(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA";

    fn target(ts: f64) -> PurgeTarget<'static> {
        PurgeTarget {
            id: A,
            ts,
            author: "x",
            thread: None,
        }
    }

    #[test]
    fn a_purge_lists_ids_or_covers_a_range() {
        let listed = read_purge(&json!({ "ids": [A], "ch": "c" })).expect("ids");
        assert!(purge_names(&listed, 0.0, &target(5.0)));
        assert!(read_purge(&json!({ "ids": [] })).is_none());
        assert!(read_purge(&json!({ "ids": [A], "except": [B] })).is_none());
        assert!(read_purge(&json!({ "ids": [A], "range": { "to": 1 } })).is_none());
        assert!(read_purge(&json!({})).is_none());
        assert!(read_purge(&json!({ "range": { "to": 1.5 } })).is_none());
        assert!(read_purge(&json!({ "range": { "to": 1, "from": null } })).is_none());
        let range = read_purge(&json!({ "range": { "to": 10, "from": 2 } })).expect("range");
        assert!(purge_names(&range, 20.0, &target(10.0)));
        assert!(!purge_names(&range, 20.0, &target(2.0)));
        assert!(!purge_names(&range, 8.0, &target(9.0)));
        let except = read_purge(&json!({ "range": { "to": 10 }, "except": [A] })).expect("except");
        assert!(!purge_names(&except, 20.0, &target(5.0)));
    }
}
