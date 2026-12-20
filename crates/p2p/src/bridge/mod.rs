//! Publishing a P2P room for the instance's widget. Only a verified ACL can
//! authorize visitors. The persisted list alone keeps no visitor privileges.
mod visits;
pub mod voice;
use crate::acl::rules::SERVER;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub use visits::{Post, Posts, View};

#[cfg(test)]
mod tests;

pub const JOIN_MS: i64 = 60_000;
const GRACE_MS: i64 = 60_000;

#[derive(Serialize, Deserialize)]
struct Kept {
    room: String,
    since: i64,
    #[serde(default)]
    listed: bool,
}

#[derive(Default)]
pub struct Publications {
    rooms: BTreeMap<String, Kept>,
    joining: BTreeMap<String, i64>,
}

#[derive(Debug, PartialEq)]
pub enum Join {
    Started,
    Already,
    Full,
    Refused,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Unchanged,
    Persist,
    Leave,
}

impl Publications {
    pub fn restore(rows: Value) -> Option<Self> {
        let rows: Vec<Kept> = serde_json::from_value(rows).ok()?;
        let mut state = Self::default();
        for row in rows {
            if row.room.is_empty() || state.rooms.insert(row.room.clone(), row).is_some() {
                return None;
            }
        }
        Some(state)
    }

    pub fn kept(&self) -> Value {
        json!(self.rooms.values().collect::<Vec<_>>())
    }

    pub fn rooms(&self) -> impl Iterator<Item = &str> {
        self.rooms.keys().map(String::as_str)
    }

    pub fn published(&self, room: &str) -> bool {
        self.rooms.contains_key(room)
    }

    pub fn begin(&mut self, room: &str, on: bool, max: usize, now: i64) -> Join {
        if !on || self.joining.contains_key(room) {
            return Join::Refused;
        }
        if self.published(room) {
            return Join::Already;
        }
        if self.rooms.len() + self.joining.len() >= max {
            return Join::Full;
        }
        self.joining.insert(room.into(), now);
        Join::Started
    }

    /// A replay of an earlier membership cannot authorize an invitation.
    /// The manager is the code's issuer as established by the accepted add,
    /// regardless of which device relayed that invitation.
    pub fn joined(&mut self, room: &str, me: &str, view: &View, now: i64) -> bool {
        let Some(&since) = self.joining.get(room) else {
            return false;
        };
        let members = &view.summary["members"];
        let mine = &members[me];
        let Some(issuer) = mine["code"].as_str() else {
            return false;
        };
        let manager = &members[issuer];
        if now.saturating_sub(since) >= JOIN_MS
            || mine["m"] != "join"
            || mine["joinTs"].as_i64().is_none_or(|t| t < since)
            || manager["m"] != "join"
            || manager["perms"].as_u64().unwrap_or(0) & u64::from(SERVER) == 0
        {
            return false;
        }
        self.joining.remove(room);
        self.rooms.insert(
            room.into(),
            Kept {
                room: room.into(),
                since: now,
                listed: view.listed(),
            },
        );
        true
    }

    /// Call only after replay is complete. An imported room awaiting its
    /// first sync has no view yet and must not be mistaken for a removal.
    pub fn check(&mut self, room: &str, view: &View, now: i64) -> Change {
        let Some(row) = self.rooms.get_mut(room) else {
            return Change::Unchanged;
        };
        if !view.joined()
            || (!view.listed() && (row.listed || now.saturating_sub(row.since) > GRACE_MS))
        {
            return Change::Leave;
        }
        if !row.listed && view.listed() {
            row.listed = true;
            return Change::Persist;
        }
        Change::Unchanged
    }

    pub fn forget(&mut self, room: &str) {
        self.joining.remove(room);
        self.rooms.remove(room);
    }
}
