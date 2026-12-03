//! Undo markers: an undo runs only while its own marker is there, and any other change of the
//! same object removes the marker. An automation's timed change sets a marker for its undo.

use std::collections::HashMap;
use std::fmt::Display;

use serde::{Deserialize, Serialize};

use crate::model::Id;

pub fn ban_key(server: impl Display, user: impl Display) -> String {
    format!("ban:{server}:{user}")
}

pub fn lock_key(channel: impl Display) -> String {
    format!("lock:{channel}")
}

pub fn slow_key(channel: impl Display) -> String {
    format!("slow:{channel}")
}

pub fn role_key(server: impl Display, user: impl Display, role: impl Display) -> String {
    format!("role:{server}:{user}:{role}")
}

pub fn room_key(channel: impl Display) -> String {
    format!("room:{channel}")
}

pub fn ticket_key(channel: impl Display) -> String {
    format!("ticket:{channel}")
}

/// An object a timed change can own until its undo: a member's ban, a channel's lock or slow
/// mode, a role a member holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Object {
    Ban {
        server: String,
        user: String,
    },
    Lock {
        channel: Id,
    },
    Slow {
        channel: Id,
    },
    Role {
        server: String,
        user: String,
        role: Id,
    },
}

impl Object {
    pub fn key(&self) -> String {
        match self {
            Object::Ban { server, user } => ban_key(server, user),
            Object::Lock { channel } => lock_key(channel),
            Object::Slow { channel } => slow_key(channel),
            Object::Role { server, user, role } => role_key(server, user, role),
        }
    }
}

/// One change of an object, in the order they took effect: an automation's timed change, with
/// what undoes it, or any other change.
#[derive(Clone, Debug, Deserialize)]
pub struct Touch<J> {
    pub object: Object,
    #[serde(default)]
    pub undo: Option<J>,
}

/// The markers of `automation_marks`, in memory: key to the undo that owns the object.
#[derive(Debug)]
pub struct Marks<J = i64> {
    marks: HashMap<String, J>,
}

impl<J> Default for Marks<J> {
    fn default() -> Marks<J> {
        Marks {
            marks: HashMap::new(),
        }
    }
}

impl<J: Clone + Eq> Marks<J> {
    /// An automation's timed change records its undo.
    pub fn set(&mut self, key: &str, job: J) {
        self.marks.insert(key.to_string(), job);
    }

    /// Any other change of the same object: no undo owns it any more.
    pub fn human(&mut self, key: &str) {
        self.marks.remove(key);
    }

    /// Whether the undo may run: only while the marker is still its own, which it then
    /// removes. The automation's status and its owner are not consulted.
    pub fn undo(&mut self, key: &str, job: &J) -> bool {
        match self.marks.get(key) {
            Some(owner) if owner == job => {
                self.marks.remove(key);
                true
            }
            _ => false,
        }
    }

    /// The undos that still own their object.
    pub fn owners(&self) -> impl Iterator<Item = &J> {
        self.marks.values()
    }
}

/// The markers left after `touches`, in order.
pub fn replay<J: Clone + Eq>(touches: impl IntoIterator<Item = Touch<J>>) -> Marks<J> {
    let mut marks = Marks::default();
    for Touch { object, undo } in touches {
        let key = object.key();
        match undo {
            Some(job) => marks.set(&key, job),
            None => marks.human(&key),
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_softbans_unban_skips_a_moderators_real_ban_made_in_between() {
        let mut m = Marks::default();
        let key = ban_key("pixel", "raider");
        assert_eq!(key, "ban:pixel:raider");
        m.set(&key, 41);
        m.human(&key);
        assert!(!m.undo(&key, &41));
    }

    #[test]
    fn an_unlock_after_a_manual_lock_is_skipped_and_an_untouched_one_runs_once() {
        let mut m = Marks::default();
        assert_eq!(lock_key(12), "lock:12");
        m.set(&lock_key(12), 7);
        m.human(&lock_key(12));
        assert!(!m.undo(&lock_key(12), &7));
        m.set(&lock_key(13), 8);
        assert!(m.undo(&lock_key(13), &8));
        assert!(!m.undo(&lock_key(13), &8));
    }

    #[test]
    fn a_temp_role_a_moderator_then_gave_for_good_stays() {
        let mut m = Marks::default();
        let key = role_key("pixel", "bob", 5);
        assert_eq!(key, "role:pixel:bob:5");
        m.set(&key, 9);
        m.human(&key);
        assert!(!m.undo(&key, &9));
    }

    #[test]
    fn a_newer_automation_action_replaces_the_marker() {
        let mut m = Marks::default();
        assert_eq!(slow_key(12), "slow:12");
        m.set(&slow_key(12), 1);
        m.set(&slow_key(12), 2);
        assert!(!m.undo(&slow_key(12), &1));
        assert!(m.undo(&slow_key(12), &2));
    }

    #[test]
    fn room_and_ticket_keys() {
        assert_eq!(room_key(4), "room:4");
        assert_eq!(ticket_key(9), "ticket:9");
    }

    #[test]
    fn a_replay_keeps_only_the_undos_no_later_change_touched() {
        let touches: Vec<Touch<String>> = serde_json::from_value(serde_json::json!([
            {"object": {"kind": "lock", "channel": "c1"}, "undo": "a"},
            {"object": {"kind": "slow", "channel": "c1"}, "undo": "b"},
            {"object": {"kind": "role", "server": "r", "user": "u", "role": "fans"}, "undo": "c"},
            {"object": {"kind": "ban", "server": "r", "user": "v"}, "undo": "d"},
            {"object": {"kind": "lock", "channel": "c1"}},
            {"object": {"kind": "role", "server": "r", "user": "w", "role": "fans"}},
            {"object": {"kind": "ban", "server": "r", "user": "v"}, "undo": "e"}
        ]))
        .expect("touches");
        let marks = replay(touches);
        let mut owners: Vec<&String> = marks.owners().collect();
        owners.sort();
        assert_eq!(owners, ["b", "c", "e"]);
        assert_eq!(
            Object::Role {
                server: "r".into(),
                user: "u".into(),
                role: Id::Num(3)
            }
            .key(),
            "role:r:u:3"
        );
    }
}
