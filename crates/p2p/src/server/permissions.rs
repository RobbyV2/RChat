//! Plan a category or channel permission change before the first signed write.
//! All writes execute under one room lock, including the final sync marker.
use super::{
    command::{NewChannel, Write},
    emit::extra,
    roles::reason,
    views::Position,
};
use crate::acl::{
    js::{self, Content},
    limits::AGREED,
    rules::{Rank, rules_of, tiered},
};
use rchat_perms::{
    eval::{Mode, Ow},
    hier::outranks,
    rules::{from_wire, p2p},
    sync::{self, Place},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Deserialize, PartialEq, Default)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Rule {
    allow: u32,
    deny: u32,
}
type Rows = Vec<(String, Rule)>;

impl Rule {
    fn edit(self, ch: &str, subj: &str, why: Option<String>) -> Write {
        let mut body = json!({"ch":ch,"subj":subj,"allow":self.allow,"deny":self.deny});
        if let Some(text) = why.and_then(reason) {
            body["reason"] = text.into();
        }
        Write {
            kind: "chperm",
            body,
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Person {
    m: String,
    rank: Position,
    roles: Vec<String>,
}
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Replica {
    id: String,
    cat: Option<String>,
    sync: bool,
    live: bool,
    count: usize,
    rule: Option<Rule>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    rules: Option<i64>,
    rank: Position,
    owner: bool,
    name_max: usize,
    everyone: u32,
    roles: Content,
    people: BTreeMap<String, Person>,
    category: Option<String>,
    channel: Option<Value>,
    placement: Option<Value>,
    before: Rows,
    after: Rows,
    copies: Vec<Replica>,
}
#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Action {
    Category {
        subj: String,
        rule: Rule,
        reason: Option<String>,
    },
    Direct {
        ch: String,
        subj: String,
        rule: Rule,
        reason: Option<String>,
    },
    Sync {
        ch: String,
    },
    Create {
        channel: NewChannel,
    },
}

#[derive(Serialize, Debug, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    Missing,
    NotPlaced,
    Ranked,
    Full,
    Channel,
    Permission,
}

fn row(rows: &Rows, subj: &str) -> Rule {
    rows.iter()
        .find(|(id, _)| id == subj)
        .map(|(_, r)| *r)
        .unwrap_or_default()
}

fn placement(old: Option<&Value>, ch: &str, cat: Option<&str>, sync: bool) -> Write {
    let mut body = old.map_or_else(|| json!({}), extra);
    body["ch"] = ch.into();
    body["cat"] = json!(cat);
    body["sync"] = sync.into();
    Write {
        kind: "chcat",
        body,
    }
}

impl Facts {
    fn may_write(&self, subj: &str) -> bool {
        if self.owner {
            return true;
        }
        // Rules for a role or member that is gone can always be removed.
        let target = if let Some(id) = subj.strip_prefix("r:") {
            let pos = match self.roles.get(id) {
                Some(role) => role["pos"].as_f64().unwrap_or(-1.),
                None if id == "everyone" => -1.,
                None => return true,
            };
            Rank(pos, js::id(id))
        } else {
            let Some(person) = self.people.get(subj).filter(|p| p.m == "join") else {
                return true;
            };
            person.rank.rank()
        };
        outranks(&tiered(&self.rank.rank()), &tiered(&target))
    }
    fn live(&self) -> Option<&Value> {
        self.channel.as_ref().filter(|v| v["gone"] != true)
    }
    pub fn widened(&self) -> Vec<String> {
        let Some(c) = self.live().filter(|_| self.category.is_some()) else {
            return vec![];
        };
        let version = rules_of(self.rules);
        let Some(rules) = p2p(version) else {
            return vec![];
        };
        fn rows(source: &Rows, version: i64) -> Vec<sync::Rule<'_>> {
            source
                .iter()
                .map(|(s, r)| {
                    (
                        s.as_str(),
                        Ow {
                            allow: from_wire(r.allow, version),
                            deny: from_wire(r.deny, version),
                        },
                        Mode::Override,
                    )
                })
                .collect::<Vec<_>>()
        }
        let who = |s: &str| {
            self.people
                .get(s)
                .map(|p| p.roles.iter().map(|id| format!("r:{id}")).collect())
                .unwrap_or_default()
        };
        let bits = |s: &str| {
            from_wire(
                s.strip_prefix("r:")
                    .and_then(|id| self.roles.get(id))
                    .and_then(|r| r["bits"].as_u64())
                    .unwrap_or_default() as u32,
                version,
            )
        };
        sync::widened(
            &rows(&self.before, version),
            &rows(&self.after, version),
            ("r:everyone", from_wire(self.everyone, version)),
            &bits,
            &who,
            Place {
                restrict_view: c["restrict_view"] == true,
                restrict_send: c["restrict_send"] == true,
                voice: c["kind"] == "voice",
            },
            rules,
        )
    }
    fn copy_rules(&self, ch: &str, writes: &mut Vec<Write>) -> Result<(), Refusal> {
        let mut seen = BTreeSet::new();
        // Clear obsolete subjects first, freeing slots before the first addition.
        for (subj, _) in self.before.iter().chain(&self.after) {
            if !seen.insert(subj) {
                continue;
            }
            let want = row(&self.after, subj);
            if row(&self.before, subj) == want {
                continue;
            }
            if !self.may_write(subj) {
                return Err(Refusal::Ranked);
            }
            writes.push(want.edit(ch, subj, None));
        }
        Ok(())
    }
    pub fn plan(&self, action: Action) -> Result<Vec<Write>, Refusal> {
        let mut writes = vec![];
        match action {
            Action::Category { subj, rule, reason } => {
                let cat = self.category.as_deref().ok_or(Refusal::Missing)?;
                writes.push(rule.edit(cat, &subj, reason));
                for c in self
                    .copies
                    .iter()
                    .filter(|c| c.live && c.sync && c.cat.as_deref() == Some(cat))
                {
                    if c.rule.is_none()
                        && rule != Rule::default()
                        && c.count >= AGREED.overwrites as usize
                    {
                        return Err(Refusal::Full);
                    }
                    if c.rule.unwrap_or_default() != rule {
                        writes.push(rule.edit(&c.id, &subj, None))
                    }
                }
            }
            Action::Direct {
                ch,
                subj,
                rule,
                reason,
            } => {
                self.live().ok_or(Refusal::Channel)?;
                writes.push(rule.edit(&ch, &subj, reason));
                if let Some(old) = self.placement.as_ref().filter(|p| p["sync"] == true) {
                    writes.push(placement(Some(old), &ch, old["cat"].as_str(), false));
                }
            }
            Action::Sync { ch } => {
                self.live().ok_or(Refusal::Channel)?;
                let cat = self.category.as_deref().ok_or(Refusal::NotPlaced)?;
                self.copy_rules(&ch, &mut writes)?;
                writes.push(placement(self.placement.as_ref(), &ch, Some(cat), true))
            }
            Action::Create { channel } => {
                let cat = self.category.as_deref().ok_or(Refusal::Missing)?;
                let id = channel.id.clone();
                let sync = !channel.restrict;
                writes.push(
                    channel
                        .write(self.name_max)
                        .map_err(|_| Refusal::Permission)?,
                );
                if sync {
                    self.copy_rules(&id, &mut writes)?;
                }
                writes.push(placement(None, &id, Some(cat), sync))
            }
        }
        Ok(writes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn facts() -> Facts {
        serde_json::from_value(json!({
            "rules":6,"owner":false,"rank":[5,"mgr"],"nameMax":6,"everyone":0,
            "roles":{"high":{"pos":9,"bits":0},"low":{"pos":3,"bits":0}},"people":{},
            "category":"c","channel":{"kind":"text"},
            "placement":{"cat":"c","sync":true,"extra":{"new":7}},
            "before":[["r:old",{"allow":1,"deny":0}]],
            "after":[["r:low",{"allow":2,"deny":1}]],
            "copies":[{"id":"x","live":true,"cat":"c","sync":true,"count":100},
                {"id":"y","live":true,"cat":"c","sync":false,"count":100}]
        }))
        .unwrap()
    }
    fn action(input: Value) -> Action {
        serde_json::from_value(input).unwrap()
    }
    #[test]
    fn all_copies_are_checked_before_the_first_write() {
        let change =
            json!({"op":"category","subj":"r:low","rule":{"allow":2,"deny":0},"reason":"  Help  "});
        let mut f = facts();
        assert_eq!(f.plan(action(change.clone())).unwrap_err(), Refusal::Full);
        f.copies[0].count = 99;
        let plan = f.plan(action(change)).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan[0].body,
            json!({"ch":"c","subj":"r:low","allow":2,"deny":0,"reason":"Help"})
        );
        assert_eq!(
            plan[1].body,
            json!({"ch":"x","subj":"r:low","allow":2,"deny":0})
        );
    }
    #[test]
    fn copy_preflights_every_subject_and_preserves_the_placement_extensions() {
        let sync = json!({"op":"sync","ch":"x"});
        let mut f = facts();
        let plan = f.plan(action(sync.clone())).unwrap();
        assert_eq!(plan.len(), 3);
        assert_eq!(
            plan[0].body,
            json!({"ch":"x","subj":"r:old","allow":0,"deny":0})
        );
        assert_eq!(
            plan[1].body,
            json!({"ch":"x","subj":"r:low","allow":2,"deny":1})
        );
        assert_eq!(
            plan[2].body,
            json!({"ch":"x","cat":"c","sync":true,"new":7})
        );
        f.after.push(("r:high".into(), Rule { allow: 2, deny: 0 }));
        assert_eq!(f.plan(action(sync)).unwrap_err(), Refusal::Ranked);
        let direct = json!({"op":"direct","ch":"x","subj":"r:low","rule":{"allow":0,"deny":2}});
        let plan = f.plan(action(direct)).unwrap();
        assert_eq!(
            plan[1].body,
            json!({"ch":"x","cat":"c","sync":false,"new":7})
        );
    }
    #[test]
    fn private_channels_do_not_copy_rules_and_missing_categories_never_create_one() {
        let create = json!({"op":"create","channel":{"id":"x","kind":"text","pos":1,"name":"Project","restrict":true,"forums":false}});
        let mut f = facts();
        let plan = f.plan(action(create.clone())).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan[0].body,
            json!({"id":"x","name":"Projec","kind":"text","pos":1,"restrict_view":true})
        );
        assert_eq!(plan[1].body, json!({"ch":"x","cat":"c","sync":false}));
        f.category = None;
        assert_eq!(f.plan(action(create)).unwrap_err(), Refusal::Missing);
    }
}
