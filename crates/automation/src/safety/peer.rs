//! Project admitted ACL operations into staff-safety windows and reversible holds.
//! Only a prior grant followed by a signed removal contributes to a snapshot.
use super::{action, eligible};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Op {
    id: String,
    seq: u64,
    at: i64,
    by: String,
    kind: String,
    to: String,
    role: String,
    automatic: bool,
    raid_until: Option<i64>,
    group: Option<String>,
    on: bool,
    bits: u32,
    adm: bool,
}

#[derive(Serialize)]
pub struct Window {
    id: String,
    by: String,
    at: i64,
    action: String,
    staff_actions: BTreeMap<String, Vec<i64>>,
}

/// Produce only the events the runner just received. Each kind is capped at the largest
/// configurable threshold plus one. The shared trigger then applies its own time window.
pub fn windows(mut rows: Vec<Op>, fresh: &BTreeSet<String>) -> Vec<Window> {
    rows.sort_by_key(|op| op.seq);
    let mut joins = BTreeMap::new();
    let mut raid = None;
    let mut hits = BTreeMap::<&str, BTreeMap<&str, VecDeque<i64>>>::new();
    let mut out = Vec::new();
    for op in &rows {
        match op.kind.as_str() {
            "join" => {
                joins.insert(op.by.as_str(), op.at);
                continue;
            }
            "joins" => {
                raid = op.raid_until;
                continue;
            }
            _ => {}
        }
        let Some(kind) = action(&op.kind) else {
            continue;
        };
        if op.automatic || !eligible(kind, op.at, joins.get(op.to.as_str()).copied(), raid) {
            continue;
        }
        let actor = hits.entry(&op.by).or_default();
        let times = actor.entry(&op.kind).or_default();
        times.push_back(op.at);
        if times.len() > 1001 {
            times.pop_front();
        }
        if fresh.contains(&op.id) {
            out.push(Window {
                id: op.id.clone(),
                at: op.at,
                by: op.by.clone(),
                action: op.kind.clone(),
                staff_actions: actor
                    .iter()
                    .map(|(key, times)| (key.to_string(), times.iter().copied().collect()))
                    .collect(),
            });
        }
    }
    out
}

#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
pub struct Admin {
    bits: u32,
    adm: bool,
}

#[derive(Default, Serialize, PartialEq, Debug)]
pub struct Held {
    roles: Vec<String>,
    admin: Option<Admin>,
}

#[derive(Default)]
struct Member<'a> {
    roles: BTreeSet<&'a str>,
    admin: Option<Admin>,
    removed: BTreeMap<&'a str, &'a str>,
    stripped: Option<(&'a str, Admin)>,
}

/// The Member-role removal identifies the hold. A later assignment, unrelated removal or
/// new membership cancels a saved grant. No role list or admin mask is read from a marker.
pub fn holds(mut rows: Vec<Op>, member_role: &str) -> BTreeMap<String, Held> {
    rows.sort_by_key(|op| op.seq);
    let mut members = BTreeMap::<&str, Member<'_>>::new();
    for op in &rows {
        if op.kind == "join" {
            members.remove(op.by.as_str());
            continue;
        }
        let m = members.entry(&op.to).or_default();
        let tag = op.group.as_deref().filter(|_| op.to != op.by);
        match op.kind.as_str() {
            "assign" => {
                m.removed.remove(op.role.as_str());
                m.roles.insert(&op.role);
            }
            "revoke" => {
                let held = m.roles.remove(op.role.as_str());
                let last = m.removed.remove(op.role.as_str());
                if let Some(tag) = tag
                    && (held || last == Some(tag))
                {
                    m.removed.insert(&op.role, tag);
                }
            }
            "admin" if op.on => {
                m.admin = Some(Admin {
                    bits: op.bits,
                    adm: op.adm,
                });
                m.stripped = None;
            }
            "admin" => {
                let was = m.admin.take();
                m.stripped = tag.and_then(|tag| {
                    was.map(|admin| (tag, admin))
                        .or(m.stripped.filter(|(old, _)| *old == tag))
                });
            }
            _ => {}
        }
    }
    members
        .into_iter()
        .filter_map(|(name, m)| {
            let group = m.removed.get(member_role)?;
            Some((
                name.to_string(),
                Held {
                    roles: m
                        .removed
                        .iter()
                        .filter(|(role, tag)| **role != member_role && *tag == group)
                        .map(|(role, _)| role.to_string())
                        .collect(),
                    admin: m
                        .stripped
                        .filter(|(tag, _)| tag == group)
                        .map(|(_, admin)| admin),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_are_per_actor_and_exclude_recent_joins_automation_and_raids() {
        let rows = serde_json::from_str(
            r#"[
            {"seq":1,"kind":"join","by":"new","at":999},
            {"seq":2,"kind":"ban","to":"new","by":"a","at":1000},
            {"seq":3,"kind":"kick","by":"a","at":1001,"automatic":true},
            {"seq":4,"kind":"kick","by":"b","at":1002},
            {"seq":5,"kind":"joins","raid_until":1010},
            {"seq":6,"kind":"ban","by":"a","at":1004},
            {"seq":8,"kind":"kick","by":"a","at":1012,"id":"last"},
            {"seq":7,"kind":"ban","by":"a","at":1011}
        ]"#,
        )
        .unwrap();
        let out = windows(rows, &BTreeSet::from(["last".into()]));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].staff_actions["kick"], [1012]);
        assert_eq!(out[0].staff_actions["ban"], [1011]);
    }

    #[test]
    fn a_snapshot_contains_only_real_removals_of_the_same_hold() {
        let rows = serde_json::from_str(
            r#"[
            {"kind":"assign","role":"mem","to":"a"},
            {"kind":"assign","role":"mod","to":"a"},
            {"kind":"admin","to":"a","on":true,"adm":true,"bits":42},
            {"kind":"revoke","role":"mod","to":"a","group":"q"},
            {"kind":"revoke","role":"fake","to":"a","group":"q"},
            {"kind":"admin","to":"a","on":false,"group":"q"},
            {"kind":"revoke","role":"mem","to":"a","group":"q"},
            {"kind":"revoke","role":"mem","to":"b","group":"q"}
        ]"#,
        )
        .unwrap();
        let out = holds(rows, "mem");
        assert_eq!(out.len(), 1);
        assert_eq!(
            out["a"],
            Held {
                roles: vec!["mod".into()],
                admin: Some(Admin {
                    bits: 42,
                    adm: true
                })
            }
        );
    }
}
