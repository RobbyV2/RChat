//! The P2P registers of feature choices: `features` (a room's) and `chfeatures` (a channel's)
//! hold `{ sw: { [key]: boolean } }`. A write keeps every entry of the value it changes, keys this
//! app does not know included, so an older app that turns one feature off never turns another
//! back on. Concurrent writes read with `false` winning per key.

use rchat_p2p_proto::content::is_type_name;
use serde_json::{Map, Value};

use crate::js::{Content, Fields};

/// The most entries a register's `sw` holds.
pub const SWITCHES_MAX: usize = 128;

pub type Choices = Map<String, Value>;

/// Choices composed from the admitted latest writes. Their union may be larger than any
/// individual write when two managers change different keys concurrently.
pub fn resolved_choices(c: Option<&Content>) -> Option<Choices> {
    let sw = c?.get("sw")?.as_object()?;
    let mut out = Choices::new();
    for (key, on) in sw {
        if !is_type_name(&Value::String(key.clone())) || !on.is_boolean() {
            return None;
        }
        out.insert(key.clone(), on.clone());
    }
    Some(out)
}

/// A signed write is read only if it fits the wire limit.
pub fn switch_map(c: Option<&Content>) -> Option<Choices> {
    let sw = c?.get("sw")?;
    let size = match sw {
        Value::Object(m) => m.len(),
        Value::Array(l) => l.len(),
        _ => return None,
    };
    if size > SWITCHES_MAX {
        return None;
    }
    resolved_choices(c)
}

/// One register value from the contents of its concurrent latest writes: the winner's choices,
/// each turned off where any of the others has it off.
pub fn merged_switches(win: &Content, maxes: &[&Content]) -> Content {
    let mut merged = switch_map(Some(win)).unwrap_or_default();
    for c in maxes {
        for (key, on) in switch_map(Some(c)).unwrap_or_default() {
            let keep = merged.get(&key) != Some(&Value::Bool(false)) && on == Value::Bool(true);
            merged.insert(key, Value::Bool(keep));
        }
    }
    let mut out = win.clone();
    out.insert("sw".into(), Value::Object(merged));
    out
}

/// A full snapshot covers the whole register. When a concurrent union no longer fits in one
/// signed write, a sparse write (`sw_delta`) covers only the names it contains. Each key follows
/// its causally latest writers, with off winning concurrent choices.
pub fn read_switches<'a>(
    writes: &[usize],
    content: impl Fn(usize) -> &'a Content,
    latest: impl Fn(&[usize]) -> Option<(usize, Vec<usize>)>,
) -> Option<Content> {
    let head = latest(writes)?;
    let mut full: Vec<usize> = Vec::new();
    let mut by_key: Vec<(String, Vec<usize>)> = Vec::new();
    for &n in writes {
        let c = content(n);
        if !c.yes("sw_delta") {
            full.push(n);
            continue;
        }
        for key in c
            .get("sw")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(Map::keys)
        {
            match by_key.iter_mut().find(|(k, _)| k == key) {
                Some((_, l)) => l.push(n),
                None => by_key.push((key.clone(), vec![n])),
            }
        }
    }
    let base = match full.len() == writes.len() {
        true => Some(head.clone()),
        false => latest(&full),
    };
    let mut sw = match &base {
        Some((win, maxes)) => {
            let maxes: Vec<&Content> = maxes.iter().map(|n| content(*n)).collect();
            match merged_switches(content(*win), &maxes).remove("sw") {
                Some(Value::Object(m)) => m,
                _ => Choices::new(),
            }
        }
        None => Choices::new(),
    };
    for (key, patches) in by_key {
        let mut rows: Vec<usize> = base.as_ref().map(|b| b.1.clone()).unwrap_or_default();
        rows.extend(patches);
        let maxes = latest(&rows).map(|l| l.1).unwrap_or_default();
        let choices: Vec<&Value> = maxes
            .iter()
            .filter_map(|n| content(*n).get("sw").and_then(|s| s.get(&key)))
            .collect();
        if choices.is_empty() {
            sw.remove(&key);
        } else {
            let on = !choices.iter().any(|v| **v == Value::Bool(false));
            sw.insert(key, Value::Bool(on));
        }
    }
    let mut snap = content(head.0).clone();
    snap.remove("sw_delta");
    snap.insert("sw".into(), Value::Object(sw));
    Some(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Content {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn a_write_is_read_only_when_well_formed() {
        assert!(switch_map(Some(&obj(json!({ "sw": { "polls": true } })))).is_some());
        assert!(switch_map(Some(&obj(json!({ "sw": { "polls": 1 } })))).is_none());
        assert!(switch_map(Some(&obj(json!({ "sw": [true] })))).is_none());
        assert!(switch_map(Some(&obj(json!({ "sw": 0 })))).is_none());
        let many: Map<String, Value> = (0..129).map(|i| (format!("k{i}"), json!(true))).collect();
        assert!(switch_map(Some(&obj(json!({ "sw": many })))).is_none());
    }

    #[test]
    fn off_wins_between_concurrent_writes() {
        let a = obj(json!({ "sw": { "polls": true, "edits": true } }));
        let b = obj(json!({ "sw": { "polls": false, "edits": true, "threads": true } }));
        let m = merged_switches(&a, &[&b]);
        assert_eq!(
            m["sw"],
            json!({ "polls": false, "edits": true, "threads": true })
        );
    }

    #[test]
    fn sparse_writes_patch_the_snapshot() {
        let all = [
            obj(json!({ "sw": { "polls": true, "edits": true } })),
            obj(json!({ "sw_delta": true, "sw": { "edits": false } })),
        ];
        let latest = |rows: &[usize]| rows.iter().max().map(|w| (*w, vec![*w]));
        let out = read_switches(&[0, 1], |n| &all[n], latest).unwrap();
        assert_eq!(
            Value::Object(out),
            json!({ "sw": { "polls": true, "edits": false } })
        );
    }
}
