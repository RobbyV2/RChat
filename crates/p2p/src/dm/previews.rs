//! Preview-only edits, the cards each sender carries, and per-occurrence embed removals.
use crate::proto::{
    bytes::trim,
    content::{self, content_hash, is_event_id, preview_hidden},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub ts: i64,
    pub hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

impl Choice {
    pub fn read(id: &str, ts: i64, c: &Value) -> Option<Self> {
        Some(Self {
            id: id.into(),
            ts,
            hidden: preview_hidden(c)?,
            after: c
                .get("noemb_after")
                .filter(|v| is_event_id(v))
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

/// An edit that names another supersedes it even when the two clocks disagree.
/// An unknown predecessor starts a new chain. Ignore cycles in corrupt local records.
pub fn latest(choices: &[Choice]) -> Option<&Choice> {
    let known: HashSet<_> = choices.iter().map(|c| &c.id).collect();
    let mut children = HashMap::<_, Vec<_>>::new();
    let mut level = vec![];
    for c in choices {
        match c.after.as_ref().filter(|id| known.contains(id)) {
            Some(id) => children.entry(id).or_default().push(c),
            None => level.push(c),
        }
    }
    let mut best = None;
    while !level.is_empty() {
        best = level.iter().copied().max_by_key(|c| (c.ts, &c.id));
        level = level
            .into_iter()
            .flat_map(|c| children.remove(&c.id).unwrap_or_default())
            .collect();
    }
    best
}

const MAX: usize = 3;
const THUMB_CHARS: usize = (content::THUMB * 4).div_ceil(3);

/// The browser supplies candidates whose URL passed its URL parser, and the scrubbed
/// visible links of the body, if any. The three-card limit applies before matching links.
pub fn cards(raw: &[Value], shown: Option<&[String]>) -> Vec<Value> {
    let mut out = Vec::<Value>::new();
    for item in raw {
        let Some(url) = item["url"].as_str() else {
            continue;
        };
        if url.encode_utf16().count() > 2000 || out.iter().any(|c| c["url"] == url) {
            continue;
        }
        let mut card = json!({"url":url});
        for (field, max) in [("site", 200), ("title", 300), ("desc", 600)] {
            if let Some(s) = item[field].as_str().map(trim).filter(|s| !s.is_empty()) {
                card[field] = Value::String(s.chars().take(max).collect());
            }
        }
        if let Some(thumb) = item["thumb"]
            .as_str()
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= THUMB_CHARS)
        {
            card["thumb"] = Value::from(thumb);
            if ["w", "h"]
                .iter()
                .all(|k| item[*k].as_u64().is_some_and(|d| (1..=8192).contains(&d)))
            {
                card["w"] = item["w"].clone();
                card["h"] = item["h"].clone();
            }
        }
        if ["title", "desc", "thumb"]
            .iter()
            .any(|k| card.get(*k).is_some())
        {
            out.push(card);
            if out.len() == MAX {
                break;
            }
        }
    }
    let Some(shown) = shown else { return out };
    shown
        .iter()
        .take(MAX)
        .filter_map(|url| out.iter().find(|c| c["url"] == *url).cloned())
        .collect()
}

#[derive(Serialize, Debug)]
pub struct Embeds {
    pub keys: Vec<String>,
    pub keep: Vec<usize>,
}

/// Hash the stable wire shape, then its occurrence number. When concurrent removals
/// would leave an empty message all replicas retain the same last card.
pub fn embeds(cards: &[Value], removed: &HashSet<String>, other: bool) -> Option<Embeds> {
    let mut copies = HashMap::new();
    let mut keys = Vec::new();
    let mut keep = Vec::new();
    for (i, card) in cards.iter().enumerate() {
        let key = content_hash(card)?;
        let copy = copies.entry(key.clone()).or_insert(0usize);
        let id = content_hash(&json!({"key":key,"copy":*copy}))?;
        *copy += 1;
        if !removed.contains(&id) {
            keep.push(i)
        }
        keys.push(id);
    }
    if !other && keep.is_empty() && !cards.is_empty() {
        keep.push(cards.len() - 1);
    }
    Some(Embeds { keys, keep })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn depth_then_signed_time_wins_and_cycles_do_not_hang() {
        let make = |id: &str, ts, after: Option<&str>| Choice {
            id: id.to_owned(),
            ts,
            after: after.map(str::to_owned),
            hidden: true,
        };
        let choices = [
            make("a", 99, None),
            make("b", 1, Some("a")),
            make("c", 2, Some("a")),
            make("d", 101, Some("d")),
        ];
        assert_eq!(latest(&choices), Some(&choices[2]));
        assert_eq!(latest(&choices[3..]), None);
    }

    #[test]
    fn removed_duplicate_embeds_have_different_keys_and_preserve_a_nonempty_message() {
        let cards = [json!({"title":"A"}), json!({"title":"A"})];
        let keys = embeds(&cards, &HashSet::new(), false).unwrap().keys;
        assert_ne!(keys[0], keys[1]);
        let gone = keys.into_iter().collect();
        assert_eq!(embeds(&cards, &gone, false).unwrap().keep, [1]);
        assert!(embeds(&cards, &gone, true).unwrap().keep.is_empty());
    }
}
