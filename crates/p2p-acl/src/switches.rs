//! The P2P registers of feature choices: `features` (a room's) and `chfeatures` (a channel's)
//! hold `{ sw: { [key]: boolean } }`. A write keeps every entry of the value it changes, keys this
//! app does not know included, so an older app that turns one feature off never turns another
//! back on. Concurrent writes read with `false` winning per key.

use rchat_p2p_proto::content::is_type_name;
use rchat_settings::features::{self, ALL, Choice, Levels, P2p, State};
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

fn record(x: Option<&Value>) -> Option<&Map<String, Value>> {
    x.and_then(Value::as_object)
}

fn filled(x: Option<&Value>) -> bool {
    x.and_then(Value::as_array).is_some_and(|l| !l.is_empty())
}

fn text_set(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

/// The parts an event of type `t` with content `c` carries, each of which a feature decides.
pub fn parts_of(t: &str, c: &Content) -> Vec<&'static str> {
    let fwd = record(c.get("fwd"));
    let mut out = Vec::new();
    if (t == "msg"
        && (record(c.get("poll")).is_some()
            || fwd.is_some_and(|f| record(f.get("poll")).is_some())))
        || t == "ballot"
        || t == "poll_opt"
        || (t == "poll_state" && c.get("open") == Some(&Value::Bool(true)))
    {
        out.push("poll");
    }
    let on = c.get("on") == Some(&Value::Bool(true));
    if t == "react" && on {
        out.push("react_on");
    }
    if t == "pin" && on {
        out.push("pin_on");
    }
    if t == "msg" && text_set(c.get("reply")) {
        out.push("reply");
    }
    if t == "msg" && fwd.is_some() {
        out.push("fwd");
    }
    if t == "msg" && text_set(c.get("thread")) {
        out.push("thread");
    }
    if t == "msg" && (filled(c.get("att")) || fwd.is_some_and(|f| filled(f.get("att")))) {
        out.push("att");
    }
    if (t == "msg" || t == "edit") && filled(c.get("emb")) {
        out.push("emb");
    }
    out
}

/// The feature switches of a room for others' content: every site switch on (others' content
/// never follows the site), then the room's choices and the channel's.
pub struct RoomSwitches(Vec<State>);

impl RoomSwitches {
    pub fn of(room: Option<&Choices>, channel: Option<&Choices>, text_only: bool) -> RoomSwitches {
        let site: Vec<Choice> = ALL
            .iter()
            .map(|f| match f.site {
                Some(_) => Choice::On,
                None => Choice::Unset,
            })
            .collect();
        let level = |c: Option<&Choices>| -> Vec<Choice> {
            ALL.iter()
                .map(|f| match c.and_then(|c| c.get(f.key)) {
                    Some(Value::Bool(on)) => Choice::of(*on),
                    _ => Choice::Unset,
                })
                .collect()
        };
        let (server, chan) = (level(room), level(channel));
        RoomSwitches(features::states(&Levels {
            site: &site,
            server: Some(&server),
            channel: Some(&chan),
            text_only,
        }))
    }

    /// Whether feature `key` is on; an unknown key is off.
    pub fn on(&self, key: &str) -> bool {
        features::by_key(key).is_some_and(|f| self.0[f.ordinal()].is_on())
    }

    /// The feature of the first part whose feature is off.
    pub fn off_parts(&self, parts: &[&str]) -> Option<&'static str> {
        parts.iter().find_map(|part| {
            let f = ALL.iter().rev().find(|f| match f.p2p {
                P2p::Parts(ps) => ps.iter().any(|p| p.key() == *part),
                _ => false,
            })?;
            (!self.0[f.ordinal()].is_on()).then_some(f.key)
        })
    }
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

    #[test]
    fn an_event_carries_the_parts_features_decide() {
        let msg = obj(json!({
            "reply": "r", "thread": "t", "fwd": { "att": [1], "poll": {} }, "emb": [1],
        }));
        assert_eq!(
            parts_of("msg", &msg),
            ["poll", "reply", "fwd", "thread", "att", "emb"]
        );
        assert_eq!(parts_of("react", &obj(json!({ "on": true }))), ["react_on"]);
        assert!(parts_of("react", &obj(json!({ "on": false }))).is_empty());
        assert_eq!(
            parts_of("poll_state", &obj(json!({ "open": true }))),
            ["poll"]
        );
        assert!(parts_of("msg", &obj(json!({ "reply": "", "att": [] }))).is_empty());
    }

    #[test]
    fn a_room_or_channel_turns_a_part_off() {
        let on = RoomSwitches::of(None, None, false);
        assert!(on.on("reactions") && on.off_parts(&["react_on", "pin_on"]).is_none());
        let room = resolved_choices(Some(&obj(json!({ "sw": { "reactions": false } }))));
        let off = RoomSwitches::of(room.as_ref(), None, false);
        assert_eq!(off.off_parts(&["pin_on", "react_on"]), Some("reactions"));
        let chan = resolved_choices(Some(&obj(json!({ "sw": { "pins": false } }))));
        let pins = RoomSwitches::of(None, chan.as_ref(), false);
        assert_eq!(pins.off_parts(&["react_on", "pin_on"]), Some("pins"));
        assert!(!on.on("no such feature"));
    }
}
