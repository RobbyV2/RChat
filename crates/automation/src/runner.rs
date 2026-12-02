//! What the devices that carry out a P2P server's automations agree on without talking: which
//! of several posts for one slot is the one shown.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A post, as slot collapse reads it. `pos` is its place in the reader's causal order: the
/// author's clock is never used.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Post {
    pub id: String,
    pub author: String,
    pub pos: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

/// The slot of one automation's post for one event.
pub fn slot_key(automation: &str, event: &str) -> String {
    format!("{automation}:{event}")
}

/// The posts shown, and those among them labelled as an automation's.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Collapsed {
    pub shown: Vec<String>,
    pub labelled: Vec<String>,
}

/// Posts with one slot key collapse to the first in causal order, ties by id, but only among
/// posts whose author is a valid runner there. A post from anyone else stays a plain message
/// and never hides a real one.
pub fn collapse(posts: &[Post], valid: impl Fn(&Post) -> bool) -> Collapsed {
    let valid: Vec<bool> = posts.iter().map(valid).collect();
    let mut best: HashMap<&str, usize> = HashMap::new();
    for (i, p) in posts.iter().enumerate() {
        let Some(slot) = p.slot.as_deref().filter(|_| valid[i]) else {
            continue;
        };
        let first = best.entry(slot).or_insert(i);
        let b = &posts[*first];
        if (p.pos, p.id.as_str()) < (b.pos, b.id.as_str()) {
            *first = i;
        }
    }
    let shown = |i: usize, p: &Post| match p.slot.as_deref() {
        Some(slot) if valid[i] => best.get(slot) == Some(&i),
        Some(_) | None => true,
    };
    let kept: Vec<usize> = (0..posts.len()).filter(|&i| shown(i, &posts[i])).collect();
    Collapsed {
        shown: kept.iter().map(|&i| posts[i].id.clone()).collect(),
        labelled: kept
            .iter()
            .filter(|&&i| posts[i].via.is_some() && valid[i])
            .map(|&i| posts[i].id.clone())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(id: &str, author: &str, pos: i64, slot: Option<&str>) -> Post {
        Post {
            id: id.into(),
            author: author.into(),
            pos,
            slot: slot.map(Into::into),
            via: slot.map(|_| "honeypot".into()),
        }
    }

    #[test]
    fn a_forged_slot_stays_a_plain_message_and_hides_nothing() {
        let slot = slot_key("honeypot", "ev9");
        let posts = [
            post("real", "alice", 12, Some(&slot)),
            post("forged", "bob", 11, Some(&slot)),
        ];
        let got = collapse(&posts, |p| p.author == "alice");
        assert_eq!(got.shown, ["real", "forged"]);
        assert_eq!(got.labelled, ["real"]);
    }

    #[test]
    fn valid_posts_for_one_slot_collapse_to_the_first_in_causal_order_ties_by_id() {
        let slot = slot_key("a", "e");
        let posts = [
            post("d", "x", 5, None),
            post("c", "x", 3, Some(&slot)),
            post("a", "y", 2, Some(&slot)),
            post("b", "z", 2, Some(&slot)),
        ];
        let got = collapse(&posts, |_| true);
        assert_eq!(got.shown, ["d", "a"]);
        assert_eq!(got.labelled, ["a"]);
    }
}
