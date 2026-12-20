//! Moderation history uses the original admission order, including moves and roles
//! later removed. Only the moves shown on this page need before and after lists.
use crate::{acl::rules, proto::purge};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn logged(kind: &str, version: Option<i64>) -> bool {
    match kind {
        "add" | "uninvite" | "kick" | "ban" | "unban" | "role_create" | "role_move"
        | "role_bits" | "role_del" | "role_meta" | "assign" | "revoke" | "admin" | "channel"
        | "chperm" | "category" | "chcat" | "settings" | "joins" | "code" | "code_revoke"
        | "upgrade" | "migrate" => true,
        "timeout" => rules::timeouts(version),
        _ => false,
    }
}

#[derive(Deserialize)]
pub struct Event {
    id: String,
    kind: String,
    seq: u64,
    role: Option<String>,
    name: Option<String>,
    pos: Option<i64>,
}

fn order(pos: &BTreeMap<String, i64>) -> Vec<&str> {
    let mut entries: Vec<_> = pos.iter().collect();
    entries.sort_unstable_by(|a, b| b.1.cmp(a.1).then(b.0.cmp(a.0)));
    entries.into_iter().map(|(id, _)| id.as_str()).collect()
}

pub fn history(mut events: Vec<Event>, page: BTreeSet<String>) -> Value {
    events.sort_by_key(|e| e.seq);
    let mut names = json!({});
    let mut orders = json!({});
    let mut pos = BTreeMap::new();
    for e in events {
        if e.kind == "role_create" {
            if let Some(name) = e.name {
                names[&e.id] = name.into();
            }
            if let Some(place) = e.pos {
                pos.insert(e.id, place);
            }
            continue;
        }
        let Some(role) = e.role.filter(|r| !r.is_empty()) else {
            continue;
        };
        match e.kind.as_str() {
            "role_meta" => {
                if let Some(name) = e.name {
                    names[&role] = name.into();
                }
            }
            "role_del" => {
                pos.remove(&role);
            }
            "role_move" if pos.contains_key(&role) => {
                let Some(place) = e.pos else {
                    continue;
                };
                let before = page.contains(&e.id).then(|| json!(order(&pos)));
                pos.insert(role, place);
                if let Some(before) = before {
                    orders[&e.id] = json!({"before":before,"after":order(&pos)});
                }
            }
            _ => {}
        }
    }
    json!({"names":names,"orders":orders})
}

/// Project the request onto the exact fields signed on the wire. A locally composed
/// empty exception list is omitted. A received record keeps its signed fields intact.
pub fn purge_fields(mut value: Value, composing: bool) -> Option<Value> {
    let o = value.as_object_mut()?;
    o.retain(|k, _| matches!(k.as_str(), "thread" | "ids" | "range" | "except"));
    if composing {
        if o.get("except")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            o.remove("except");
        }
        if let Some(r) = o.get_mut("range").and_then(Value::as_object_mut) {
            r.retain(|k, _| matches!(k.as_str(), "to" | "from" | "by"));
        }
    }
    purge::read_purge(&value)?;
    Some(value)
}

pub fn authors(senders: Vec<String>, max: usize) -> Value {
    let mut counts = BTreeMap::new();
    for ik in &senders {
        *counts.entry(ik).or_insert(0usize) += 1;
    }
    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let more = rows.len().saturating_sub(max);
    let authors: Vec<_> = rows.into_iter().take(max).map(|(ik, _)| ik).collect();
    json!({"count":senders.len(),"authors":authors,"more_authors":more})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_the_last_name_and_only_its_own_movements() {
        let events = serde_json::from_value(json!([
            {"id":"m","kind":"role_move","seq":4,"role":"a","pos":3},
            {"id":"a","kind":"role_create","seq":1,"name":"A","pos":1},
            {"id":"b","kind":"role_create","seq":2,"name":"B","pos":1},
            {"id":"x","kind":"role_meta","seq":3,"role":"a","name":"Alpha"},
            {"id":"d","kind":"role_del","seq":5,"role":"a"}
        ]))
        .unwrap();
        assert_eq!(
            history(events, BTreeSet::from(["m".into()])),
            json!({
                "names":{"a":"Alpha","b":"B"},"orders":{"m":{"before":["b","a"],"after":["a","b"]}}
            })
        );
    }

    #[test]
    fn purge_fields_and_author_order() {
        let input = json!({"range":{"to":42,"future":true},"except":[],"ch":"test"});
        assert_eq!(
            purge_fields(input.clone(), true),
            Some(json!({"range":{"to":42}}))
        );
        assert_eq!(
            purge_fields(input, false),
            Some(json!({"range":{"to":42,"future":true},"except":[]}))
        );
        assert_eq!(
            authors(vec!["z".into(), "b".into(), "a".into(), "z".into()], 2),
            json!({
                "count":4,"authors":["z","a"],"more_authors":1
            })
        );
    }
}
