//! A gate gives existing members the Member role before changing the permissions
//! of everyone else. A published bridge must never stand in for a person here.
use crate::acl::rules::{SEND, VIEW};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const BITS: u32 = VIEW | SEND;
pub const BATCH: usize = 50;

#[derive(Deserialize)]
pub struct Roster {
    owners: BTreeSet<String>,
    bridges: BTreeSet<String>,
    // ID, joined and roles held. Never copy profiles into a gate decision.
    members: Vec<(String, bool, Vec<String>)>,
}

impl Roster {
    fn people(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.members.iter().filter_map(|(ik, joined, held)| {
            (*joined && !self.bridges.contains(ik)).then_some((ik.as_str(), held.as_slice()))
        })
    }

    fn waits(&self, ik: &str, held: &[String], role: Option<&str>) -> bool {
        !self.owners.contains(ik) && !held.iter().any(|r| Some(r.as_str()) == role)
    }

    pub fn waiting(&self, role: &str) -> Vec<&str> {
        self.people()
            .filter(|(ik, held)| self.waits(ik, held, Some(role)))
            .map(|(ik, _)| ik)
            .collect()
    }
}

#[derive(Deserialize)]
pub struct Gate {
    role: Option<String>,
    roles: BTreeMap<String, u32>,
    everyone: u32,
    talk: bool,
    // None for channels that have been removed. Keep their presence in the setup
    // distinct from a setup with no waiting rooms, which only restricts posting.
    rooms: Vec<(String, Option<u32>)>,
}

#[derive(Serialize)]
pub struct Plan<'a> {
    role: Option<&'a str>,
    give: Vec<&'a str>,
    total: usize,
    rooms: Vec<&'a str>,
    everyone: u32,
    done: bool,
}

impl Gate {
    pub fn plan<'a>(&'a self, roster: &'a Roster) -> Plan<'a> {
        let role = self.role.as_deref().filter(|r| self.roles.contains_key(*r));
        let bits = |name: &str| self.roles.get(name).copied().unwrap_or(0) & BITS;
        let mut total = 0;
        let mut give = Vec::new();
        for (ik, held) in roster.people() {
            total += 1;
            if roster.waits(ik, held, role) && held.iter().fold(0, |all, r| all | bits(r)) != BITS {
                give.push(ik);
            }
        }
        give.sort_unstable();
        let want = if self.talk { BITS } else { VIEW };
        let rooms: Vec<_> = self
            .rooms
            .iter()
            .filter_map(|(id, rule)| {
                rule.is_some_and(|allow| allow != want)
                    .then_some(id.as_str())
            })
            .collect();
        let everyone = self.everyone & if self.rooms.is_empty() { SEND } else { BITS };
        let done = role.is_some_and(|r| bits(r) == BITS)
            && give.is_empty()
            && rooms.is_empty()
            && everyone == 0;
        Plan {
            role,
            give,
            total,
            rooms,
            everyone,
            done,
        }
    }
}

/// Only the latest admitted operation on the Member role can impose a hold.
/// Giving the role back or dropping one's own role clears any earlier hold.
pub fn held(rows: Vec<(String, u64, bool, String)>) -> Vec<String> {
    let mut latest = BTreeMap::new();
    for (ik, seq, revoke, by) in rows {
        let hold = revoke && by != ik;
        if latest.get(&ik).is_none_or(|&(at, _)| seq > at) {
            latest.insert(ik, (seq, hold));
        }
    }
    latest
        .into_iter()
        .filter_map(|(ik, (_, hold))| hold.then_some(ik))
        .collect()
}

pub fn accepts(answers: &Value, questions: usize, choices: usize) -> bool {
    let id = |s: &str| (1..=16).contains(&s.encode_utf16().count());
    answers.as_object().is_some_and(|pairs| {
        pairs.len() <= questions
            && pairs.iter().all(|(q, picks)| {
                id(q)
                    && picks.as_array().is_some_and(|ids| {
                        ids.len() <= choices && ids.iter().all(|v| v.as_str().is_some_and(id))
                    })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    #[test]
    fn setup_skips_other_roles_and_bridges_but_waiting_needs_member_itself() {
        let roster: Roster = from_value(json!({
            "owners":["a"], "bridges":["b"], "members":[
                ["z",true,[]],["a",true,[]],["b",true,[]],
                ["r",true,["view","send"]],["k",true,["view"]],
                ["x",false,[]],["m",true,["member"]]
            ]
        }))
        .unwrap();
        let gate: Gate = from_value(json!({
            "role":"member","roles":{"view":VIEW,"send":SEND,"member":BITS},
            "rooms":[["gone",null],["chat",0],["ready",VIEW]],
            "talk":false,"everyone":BITS
        }))
        .unwrap();
        let plan = gate.plan(&roster);
        assert_eq!(plan.give, ["k", "z"]);
        assert_eq!(plan.total, 5);
        assert_eq!(plan.rooms, ["chat"]);
        assert_eq!(plan.everyone, BITS);
        assert!(!plan.done);
        assert_eq!(roster.waiting("member"), ["z", "r", "k"]);
    }

    #[test]
    fn hold_order_uses_admission_sequence_not_storage_order() {
        let rows = from_value(json!([
            ["one", 3, true, "mod"],
            ["two", 2, false, "mod"],
            ["three", 2, true, "three"],
            ["one", 1, false, "mod"],
            ["two", 1, true, "mod"],
            ["three", 1, true, "mod"]
        ]))
        .unwrap();
        assert_eq!(held(rows), ["one"]);
    }

    #[test]
    fn bounds_wire_answers_before_applying_question_rules() {
        assert!(accepts(&json!({"question":["ok"]}), 1, 1));
        assert!(!accepts(&json!({"question":["ok", "no"]}), 1, 1));
        assert!(!accepts(&json!({"q":[true]}), 1, 1));
        assert!(!accepts(&json!({"q":["🎵🎵🎵🎵🎵🎵🎵🎵x"]}), 1, 1));
        assert!(!accepts(&json!({"q":[], "r":[]}), 1, 1));
    }
}
