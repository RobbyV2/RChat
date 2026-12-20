//! Read ping metadata independently of the host's sealed payloads. Never reinterpret an
//! invalid channel or thread id as a direct conversation or main timeline.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

fn text(v: &Value, max: usize) -> Option<&str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= max)
}

pub fn signed_roles(raw: &Value) -> Vec<&str> {
    let Some(ids) = raw.as_array().filter(|ids| ids.len() <= 20) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    ids.iter()
        .filter_map(|v| text(v, 128))
        .filter(|id| seen.insert(*id))
        .collect()
}

pub fn groups(raw: &Value) -> Option<Value> {
    let roles = signed_roles(&raw["roles"]);
    if roles.len() != raw["roles"].as_array()?.len() {
        return None;
    }
    Some(json!({"everyone":raw["everyone"].as_bool()?,"here":raw["here"].as_bool()?,"roles":roles}))
}

pub fn what(raw: &Value) -> Option<Value> {
    let kind = raw["kind"].as_str()?;
    if !matches!(
        kind,
        "mention" | "reply" | "reaction" | "everyone" | "here" | "role"
    ) {
        return None;
    }
    let mut out = json!({"kind":kind,"emoji":text(&raw["emoji"],64)});
    if let Some(group) = raw.get("groups") {
        out["groups"] = groups(group)?;
        if raw["uncounted"] == true {
            out["uncounted"] = true.into()
        }
    }
    Some(out)
}

fn valid_number(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= 9_007_199_254_740_991)
}

fn entry(raw: &Value) -> Option<Value> {
    let id = text(&raw["id"], 200)?;
    let room = text(&raw["room"], 200)?;
    let actor = text(&raw["actor"], 200)?;
    let at = valid_number(if raw["at"].is_null() {
        &raw["ts"]
    } else {
        &raw["at"]
    })?;
    let seq = valid_number(&raw["seq"])?;
    for key in ["ch", "thread", "target"] {
        if !raw[key].is_null() {
            text(&raw[key], 200)?;
        }
    }
    let mut base = json!({"id":id,"room":room,"actor":actor,"at":at,"seq":seq,"ch":raw["ch"],
        "thread":raw["thread"],"target":raw["target"],"seen":raw["seen"]==true});
    if let Some(len) = raw.get("boxLength") {
        if len.as_u64()? > 8192 {
            return None;
        }
    } else {
        let fields = what(raw)?;
        base.as_object_mut()?.extend(fields.as_object()?.clone());
    }
    Some(base)
}

pub fn log(rows: &[Value]) -> Vec<(usize, Value)> {
    let mut seen = HashSet::new();
    rows.iter()
        .enumerate()
        .filter_map(|(i, raw)| {
            let value = entry(raw)?;
            seen.insert(raw["id"].as_str()?).then_some((i, value))
        })
        .collect()
}

pub fn unread(seen: bool, thread: bool, seq: f64, read: f64) -> bool {
    !seen && (thread || seq > read)
}

pub fn in_view(kind: &str, filter: Option<&str>, direct: bool, place: Option<&str>) -> bool {
    if place.is_some_and(|place| place != "dms" || !direct) {
        return false;
    }
    match filter {
        None => true,
        Some("mentions") => matches!(kind, "mention" | "everyone" | "here" | "role"),
        Some("replies") => kind == "reply",
        Some("reactions") => kind == "reaction",
        _ => false,
    }
}

pub fn visible(
    direct: bool,
    blocked: bool,
    same_peer: bool,
    contact: bool,
    joined: bool,
    channel: bool,
) -> bool {
    !blocked
        && if direct {
            same_peer && contact
        } else {
            joined && channel
        }
}

pub fn page(
    rows: &[(i64, String)],
    cursor: Option<&str>,
    size: usize,
) -> (Vec<usize>, Option<String>) {
    let after = if let Some(c) = cursor {
        let Some((ts, id)) = c.split_once(':') else {
            return (vec![], None);
        };
        let Ok(at) = ts.parse::<i64>() else {
            return (vec![], None);
        };
        if at.unsigned_abs() > 9_007_199_254_740_991 {
            return (vec![], None);
        }
        Some((at, id))
    } else {
        None
    };
    let mut remain = rows
        .iter()
        .enumerate()
        .filter_map(|(i, (at, id))| after.is_none_or(|a| (*at, id.as_str()) < a).then_some(i));
    let page: Vec<_> = remain.by_ref().take(size).collect();
    let next = page.last().filter(|_| remain.next().is_some()).map(|i| {
        let (at, id) = &rows[*i];
        format!("{at}:{id}")
    });
    (page, next)
}

#[derive(Deserialize)]
pub struct Target {
    at: i64,
    id: String,
    kind: String,
    direct: bool,
    seen: bool,
    thread: bool,
    seq: f64,
    read: f64,
}

/// A mark-all operation is bounded by the newest notification the user actually saw.
pub fn targets(
    list: &[Target],
    shown: &[(i64, String)],
    filter: Option<&str>,
    place: Option<&str>,
) -> Vec<usize> {
    let Some((at, id)) = shown.iter().max() else {
        return vec![];
    };
    list.iter()
        .enumerate()
        .filter_map(|(i, t)| {
            (unread(t.seen, t.thread, t.seq, t.read)
                && in_view(&t.kind, filter, t.direct, place)
                && (t.id == *id || (t.at, &t.id) < (*at, id)))
                .then_some(i)
        })
        .collect()
}

pub fn counts(keys: Vec<String>) -> BTreeMap<String, usize> {
    let mut totals = BTreeMap::new();
    for key in keys {
        *totals.entry(key).or_default() += 1;
    }
    totals
}

/// Recount @here and role mentions, retaining legacy @everyone entries only while addressed.
pub fn deltas(entries: Vec<(String, bool, bool)>) -> BTreeMap<String, i64> {
    let mut delta = BTreeMap::<_, i64>::new();
    for (key, addressed, uncounted) in entries {
        *delta.entry(key).or_default() += i64::from(addressed) - i64::from(!uncounted);
    }
    delta.retain(|_, n| *n != 0);
    delta
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_or_invalid_rows_cannot_be_retargeted() {
        let mut row =
            json!({"id":"ev","room":"room","actor":"a","ts":10,"seq":2,"kind":"mention","ch":"c"});
        let mut broken = row.clone();
        broken["ch"] = json!(false);
        let list = log(&[broken, row.clone(), row.clone()]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].0, 1);
        assert_eq!(list[0].1["at"], 10);
        row["groups"] = json!({"everyone":false,"here":false,"roles":["x","x"]});
        assert!(what(&row).is_none());
        assert!(unread(false, true, 1., 100.));
    }
    #[test]
    fn page_breaks_and_group_recounts_are_stable() {
        let rows = [(5, "z".into()), (5, "y".into()), (4, "zz".into())];
        assert_eq!(page(&rows, None, 1), (vec![0], Some("5:z".into())));
        assert_eq!(page(&rows, Some("5:z"), 2), (vec![1, 2], None));
        assert!(page(&rows, Some("invalid"), 2).0.is_empty());
        assert!(deltas(vec![("ch".into(), true, true), ("ch".into(), false, false)]).is_empty());
    }
}
