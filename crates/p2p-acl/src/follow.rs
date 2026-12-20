//! Signed follow deliveries in a receiving room: what a copy and an edit claim about the post
//! they carry, and which copy a row shows. The content view supplies the room state at each
//! writer's position and its own admission, revocation and causal-order checks.

use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::js::{self, Id};
use crate::reach::Map;
use crate::visibility::ContentEv;

/// What a delivered copy says about the post it carries, checked against the source's signed
/// event when the copy was read.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct CopyClaim {
    pub original: Id,
    pub room: Id,
    pub channel: Id,
    pub author: Id,
    pub device: Id,
    pub seq: i64,
    pub name: String,
    pub published: f64,
    pub mark: Id,
}

/// What a delivered edit says about the post it changes.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct EditClaim {
    pub original: Id,
    pub room: Id,
    pub channel: Id,
    pub author: Id,
    pub device: Id,
    pub seq: i64,
    pub certified: bool,
    pub edit: Id,
}

/// Whether `edit` changes the post `copy` carries: the same post, by its own device later, or by
/// another device of its author that proves its certificate.
pub fn edits_original(copy: &CopyClaim, edit: &EditClaim) -> bool {
    copy.original == edit.original
        && copy.room == edit.room
        && copy.channel == edit.channel
        && copy.author == edit.author
        && match copy.device == edit.device {
            true => edit.seq > copy.seq,
            false => edit.certified,
        }
}

/// A room's follow of a source channel (its `fol` register).
#[derive(Clone, Debug, PartialEq)]
pub struct Subscription {
    pub id: String,
    pub ch: String,
    pub src: String,
    pub sch: String,
    pub rn: String,
    pub cn: String,
    pub keeper: String,
}

impl Subscription {
    pub fn of(c: Option<&js::Content>) -> Option<Subscription> {
        let v = rchat_p2p_proto::registers::follow_of(c?)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Subscription {
            id: s("id")?,
            ch: s("ch")?,
            src: s("src")?,
            sch: s("sch")?,
            rn: s("rn")?,
            cn: s("cn")?,
            keeper: s("keeper")?,
        })
    }
}

/// The row a delivered copy shows as.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowLabel {
    pub id: String,
    pub room: String,
    pub channel: String,
    pub server_name: String,
    pub channel_name: String,
    pub original: Id,
    pub author: Id,
    pub name: String,
    pub delivered_by: Id,
    pub published: f64,
    pub mark: Id,
    pub edit: Option<Id>,
}

impl FollowLabel {
    pub fn json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "room": self.room,
            "channel": self.channel,
            "serverName": self.server_name,
            "channelName": self.channel_name,
            "original": &*self.original,
            "author": &*self.author,
            "name": self.name,
            "deliveredBy": &*self.delivered_by,
            "published": self.published,
            "mark": &*self.mark,
        });
        if let Some(e) = &self.edit {
            v["edit"] = json!(&**e);
        }
        v
    }
}

/// What a label reads of the receiving room.
pub struct Rights<'r> {
    pub subscription: &'r dyn Fn(&ContentEv) -> Option<Subscription>,
    pub delivers: &'r dyn Fn(&ContentEv) -> bool,
    pub sound: &'r dyn Fn(&ContentEv) -> bool,
    pub before: &'r dyn Fn(&ContentEv, &ContentEv) -> bool,
}

fn original_of(e: &ContentEv) -> Option<Id> {
    if let Some(c) = &e.copy {
        return Some(c.original.clone());
    }
    if let Some(c) = &e.follow_edit {
        return Some(c.original.clone());
    }
    match &*e.t == "fgone" {
        true => e.text("src").map(js::id),
        false => None,
    }
}

/// The deliveries no other one precedes (`first`) or follows; concurrent ones by their ids, so
/// every reader shows the same row.
pub fn follow_frontier<'e>(
    events: &[&'e ContentEv],
    before: &dyn Fn(&ContentEv, &ContentEv) -> bool,
    first: bool,
) -> Option<&'e ContentEv> {
    let mut out: Vec<&'e ContentEv> = Vec::new();
    for &next in events {
        let beaten = out.iter().any(|prev| match first {
            true => before(prev, next),
            false => before(next, prev),
        });
        if beaten {
            continue;
        }
        out.retain(|o| match first {
            true => !before(next, o),
            false => !before(o, next),
        });
        out.push(next);
    }
    out.into_iter().reduce(|p, v| {
        let take = match first {
            true => js::lt(&v.id, &p.id),
            false => js::lt(&p.id, &v.id),
        };
        if take { v } else { p }
    })
}

fn slot_key(e: &ContentEv) -> Option<String> {
    Some(format!("{}|{}", e.text("ch")?, original_of(e)?))
}

/// The deliveries of each post in each channel.
#[derive(Default)]
pub struct FollowCopies {
    slots: Map<String, Vec<Rc<ContentEv>>>,
}

impl FollowCopies {
    pub fn add(&mut self, e: &Rc<ContentEv>) {
        if let Some(k) = slot_key(e) {
            self.slots.entry(k).or_default().push(e.clone());
        }
    }

    pub fn remove(&mut self, e: &ContentEv) {
        let Some(k) = slot_key(e) else {
            return;
        };
        let Some(l) = self.slots.get_mut(&k) else {
            return;
        };
        l.retain(|x| x.id != e.id);
        if l.is_empty() {
            self.slots.shift_remove(&k);
        }
    }

    pub fn label(&self, row: &ContentEv, rights: &Rights) -> Option<FollowLabel> {
        let copy = row.copy.as_ref()?;
        let ch = row.text("ch")?;
        let group = self.slots.get(&format!("{ch}|{}", copy.original))?;
        let valid = |e: &ContentEv| {
            let Some(c) = &e.copy else {
                return false;
            };
            if !(rights.sound)(e) {
                return false;
            }
            (rights.subscription)(e).is_some_and(|f| *f.src == *c.room && *f.sch == *c.channel)
        };
        let live = |e: &ContentEv| {
            !group.iter().any(|g| {
                let why = g.text("why");
                &*g.t == "fgone"
                    && g.field("f") == e.field("f")
                    && matches!(why, Some("deleted" | "unpublished"))
                    && (rights.delivers)(g)
                    && (rights.sound)(g)
                    && (why == Some("deleted")
                        || g.field("mark").is_none()
                        || g.text("mark") == e.copy.as_ref().map(|c| &*c.mark))
            })
        };
        let alive: Vec<&ContentEv> = group
            .iter()
            .map(|e| &**e)
            .filter(|e| valid(e) && live(e))
            .collect();
        let winner = follow_frontier(&alive, rights.before, true)?;
        if winner.id != row.id {
            return None;
        }
        let fol = (rights.subscription)(row)?;
        let edits: Vec<&ContentEv> = group
            .iter()
            .map(|e| &**e)
            .filter(|e| {
                e.follow_edit.as_ref().is_some_and(|claim| {
                    (rights.subscription)(e).is_some_and(|f| f.id == fol.id)
                        && (rights.sound)(e)
                        && edits_original(copy, claim)
                })
            })
            .collect();
        let mut sequence: Map<Id, i64> = Map::default();
        for e in &edits {
            let claim = e.follow_edit.as_ref().expect("an edit");
            let s = sequence.entry(claim.device.clone()).or_insert(0);
            *s = (*s).max(claim.seq);
        }
        let latest: Vec<&ContentEv> = edits
            .into_iter()
            .filter(|e| {
                let claim = e.follow_edit.as_ref().expect("an edit");
                sequence.get(&claim.device) == Some(&claim.seq)
            })
            .collect();
        let edit = follow_frontier(&latest, rights.before, false);
        Some(FollowLabel {
            id: fol.id,
            room: fol.src,
            channel: fol.sch,
            server_name: fol.rn,
            channel_name: fol.cn,
            original: copy.original.clone(),
            author: copy.author.clone(),
            name: copy.name.clone(),
            delivered_by: row.a.clone(),
            published: copy.published,
            mark: copy.mark.clone(),
            edit: edit.map(|e| e.id.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str) -> ContentEv {
        ContentEv {
            id: js::id(id),
            t: js::id("fcopy"),
            a: js::id("a"),
            dev: js::id("d"),
            seq: 1,
            ap: Vec::new(),
            cprev: None,
            prev: None,
            copy: None,
            follow_edit: None,
            ts: 0,
            c: None,
            ikh: None,
            parts: None,
        }
    }

    #[test]
    fn the_frontier_keeps_the_causally_first_or_last_and_breaks_ties_by_id() {
        let (a, b, c) = (ev("a"), ev("b"), ev("c"));
        let before = |x: &ContentEv, y: &ContentEv| &*x.id == "b" && &*y.id == "c";
        let first = follow_frontier(&[&c, &b, &a], &before, true).expect("one");
        assert_eq!(&*first.id, "a");
        let last = follow_frontier(&[&a, &b, &c], &before, false).expect("one");
        assert_eq!(&*last.id, "c");
        assert!(follow_frontier(&[], &before, true).is_none());
    }

    #[test]
    fn an_edit_changes_a_copy_from_its_device_later_or_with_a_certificate() {
        let id = js::id;
        let copy = CopyClaim {
            original: id("o"),
            room: id("r"),
            channel: id("c"),
            author: id("a"),
            device: id("d"),
            seq: 5,
            name: "n".into(),
            published: 1.0,
            mark: id("m"),
        };
        let edit = EditClaim {
            original: id("o"),
            room: id("r"),
            channel: id("c"),
            author: id("a"),
            device: id("d"),
            seq: 6,
            certified: false,
            edit: id("e"),
        };
        assert!(edits_original(&copy, &edit));
        assert!(!edits_original(
            &copy,
            &EditClaim {
                seq: 5,
                ..edit.clone()
            }
        ));
        let other = EditClaim {
            device: id("d2"),
            seq: 1,
            ..edit.clone()
        };
        assert!(!edits_original(&copy, &other));
        assert!(edits_original(
            &copy,
            &EditClaim {
                certified: true,
                ..other
            }
        ));
    }
}
