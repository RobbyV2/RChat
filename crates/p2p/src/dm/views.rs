//! Fold signed marks once per visible message. Indexes refer to the host's records, so
//! an edit carrying a long body, file descriptions or thumbnails need not be copied.
use super::previews::{self, Choice};
use crate::proto::content::{check_content, preview_hidden, removed_card_key};
use rchat_content::reactions::{self, REACTIONS_MAX};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    id: String,
    sender: String,
    #[serde(rename = "type")]
    kind: String,
    eff_ts: i64,
    ts: i64,
    #[serde(default)]
    redacted: bool,
    #[serde(default)]
    c: Value,
}

impl Mark {
    fn order(&self) -> (i64, &str) {
        (self.eff_ts, &self.id)
    }
    fn text_edit(&self, author: &str) -> bool {
        self.kind == "edit"
            && self.sender == author
            && !self.c.is_null()
            && preview_hidden(&self.c).is_none()
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Reaction {
    pub key: String,
    pub first: i64,
    pub by: Vec<String>,
    pub count: usize,
    pub me: bool,
}

fn emoji_key(key: &str) -> String {
    key.replace('\u{fe0f}', "")
}

pub fn reaction_time(marks: &[Mark], me: &str, kind: &str, key: &str) -> Option<i64> {
    let wanted = emoji_key(key);
    marks
        .iter()
        .filter(|m| {
            m.sender == me
                && m.kind == kind
                && m.c["key"].as_str().is_some_and(|k| emoji_key(k) == wanted)
        })
        .map(|m| m.eff_ts)
        .max()
}

pub fn reactions(marks: &[Mark], me: &str, kind: &str) -> Vec<Reaction> {
    let mut latest = HashMap::<(&str, String), &Mark>::new();
    for mark in marks {
        if mark.kind != kind
            || mark.redacted
            || (kind == "line_react" && !check_content(kind, &mark.c))
        {
            continue;
        }
        let Some(key) = mark.c["key"]
            .as_str()
            .filter(|key| reactions::key(key).is_some())
        else {
            continue;
        };
        let entry = latest.entry((&mark.sender, emoji_key(key))).or_insert(mark);
        if mark.order() > entry.order() {
            *entry = mark
        }
    }
    let mut active: Vec<_> = latest
        .into_iter()
        .filter(|(_, mark)| mark.c["on"] == true)
        .collect();
    active.sort_unstable_by_key(|(_, mark)| mark.order());
    let mut chips = HashMap::<String, Reaction>::new();
    for ((sender, normalized), mark) in active {
        let key = mark.c["key"].as_str().unwrap_or_default();
        let chip = chips.entry(normalized).or_insert_with(|| Reaction {
            key: key.into(),
            first: mark.eff_ts,
            by: vec![],
            count: 0,
            me: false,
        });
        if key.encode_utf16().count() > chip.key.encode_utf16().count() {
            chip.key = key.into()
        }
        chip.by.push(sender.to_owned());
        chip.me |= sender == me;
        chip.count += 1;
    }
    let mut out: Vec<_> = chips.into_values().collect();
    out.sort_unstable_by(|a, b| {
        a.first
            .cmp(&b.first)
            .then_with(|| a.key.encode_utf16().cmp(b.key.encode_utf16()))
    });
    out.truncate(REACTIONS_MAX);
    out
}

#[derive(Debug, Serialize)]
pub struct View {
    pub redacted: bool,
    pub edit: Option<usize>,
    pub cards: Option<usize>,
    pub removed: BTreeSet<String>,
    pub visibility: Option<Choice>,
    pub reactions: Vec<Reaction>,
    pub pinned: Option<i64>,
}

pub fn view(marks: &[Mark], author: &str, me: &str, line: bool, editable: bool) -> View {
    let mut removed = BTreeSet::new();
    let mut choices = vec![];
    for mark in marks.iter().filter(|m| !m.redacted && m.sender == author) {
        match mark.kind.as_str() {
            "unembed" => {
                if let Some(key) = removed_card_key(&mark.c) {
                    removed.insert(key.into());
                }
            }
            "edit" => {
                if let Some(c) = Choice::read(&mark.id, mark.ts, &mark.c) {
                    choices.push(c)
                }
            }
            _ => {}
        }
    }
    let latest_edit = |cards: bool| {
        marks
            .iter()
            .enumerate()
            .filter(|(_, m)| m.text_edit(author) && (!cards || m.c.get("emb").is_some()))
            .max_by_key(|(_, m)| m.order())
            .map(|(i, _)| i)
    };
    let edit = if editable { latest_edit(false) } else { None };
    let cards = if !removed.is_empty() && edit.is_none_or(|i| marks[i].c.get("emb").is_none()) {
        latest_edit(true)
    } else {
        edit
    };
    View {
        redacted: marks
            .iter()
            .any(|m| m.kind == "redact" && m.sender == author),
        edit,
        cards,
        removed,
        visibility: previews::latest(&choices).cloned(),
        reactions: reactions(marks, me, if line { "line_react" } else { "react" }),
        pinned: marks
            .iter()
            .filter(|m| m.kind == "pin" && !m.c.is_null())
            .max_by_key(|m| m.order())
            .filter(|m| m.c["on"] == true)
            .map(|m| m.eff_ts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};
    #[test]
    fn same_author_edits_and_last_reaction_per_sender_win_independent_of_arrival_order() {
        let event = |id: &str, sender: &str, kind: &str, c: Value| {
            from_value::<Mark>(
                json!({"id":id,"sender":sender,"type":kind,"c":c,"effTs":20,"ts":20}),
            )
            .unwrap()
        };
        let mut marks = [
            event("z", "b", "edit", json!({"body":"forged"})),
            event("c", "a", "edit", json!({"body":"later"})),
            event("b", "a", "edit", json!({"body":"earlier"})),
            event("d", "a", "react", json!({"key":"❤","on":true})),
            event("e", "a", "react", json!({"key":"❤️","on":false})),
            event("f", "b", "react", json!({"key":"❤","on":true})),
            event("g", "b", "redact", Value::Null),
        ];
        for _ in 0..2 {
            let result = view(&marks, "a", "b", false, true);
            assert!(!result.redacted);
            assert_eq!(marks[result.edit.unwrap()].id, "c");
            assert_eq!(result.reactions.len(), 1);
            assert_eq!(result.reactions[0].by, ["b"]);
            assert!(result.reactions[0].me);
            marks.reverse();
        }
    }
}
