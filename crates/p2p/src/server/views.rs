//! Keyed server views. A host can apply changes to an existing list or read a full page at
//! a revision. Member pages have the same size for a browser and a native consumer.
use crate::acl::{
    js,
    rules::{self, AdminFact, Rank, tiered},
    summary::BIG,
};
use rchat_perms::{
    admins,
    hier::{self, Actor},
    rules::from_wire,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const PAGE: usize = 50;

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(super) struct Position(f64, String);
impl Position {
    pub(super) fn rank(&self) -> Rank {
        match self.0 {
            BIG => rules::top(),
            n if n == -BIG => rules::neg(),
            n => Rank(n, js::id(&self.1)),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewer {
    me: String,
    owners: Vec<String>,
    rank: Option<Position>,
    perms: u32,
    rules: Option<i64>,
    admins: bool,
    joined: bool,
    roles: Vec<String>,
    reason: usize,
    label: usize,
    resolving: bool,
    required: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    ik: String,
    m: String,
    rank: Position,
    roles: Vec<String>,
    join_ts: Option<i64>,
    ban_rank: Option<Position>,
    ban_until: Option<i64>,
    ban_by: Option<String>,
    ban_reason: Option<String>,
    timeout_until: Option<i64>,
    timeout_reason: Option<String>,
    inviters: Option<Vec<String>>,
    #[serde(default)]
    waits: bool,
    code_id: Option<String>,
    code_label: Option<String>,
    code: Option<String>,
    via: Option<String>,
    admin: Option<Value>,
    // Local contact names and the profile visible at the host's current clock.
    name: String,
    profile_name: Option<String>,
    profile: Value,
    contact: bool,
    trying: bool,
    online: bool,
}

struct Entry {
    join: Option<i64>,
    row: Value,
}

impl Viewer {
    fn admin_acts(&self, m: &Member, target: &Rank, owner: bool) -> Option<Value> {
        if !rules::admin_rules(self.rules) || !self.joined || self.me == m.ik || owner {
            return None;
        }
        let manages = self.admins || self.owners.contains(&self.me);
        let Some(admin) = &m.admin else {
            return manages.then(|| json!({"appoint":true,"set":false,"revoke":false}));
        };
        let rules = self.rules.unwrap_or(rules::RULES_VERSION);
        let mask = rules::admin_mask_of(
            AdminFact {
                bits: admin["bits"].as_u64().unwrap_or(0) as u32,
                adm: admin["adm"] == true,
            },
            rules,
        );
        let rank = self.rank.as_ref()?.rank();
        let actor = Actor {
            rank: tiered(&rank),
            bits: from_wire(self.perms, rules)
                | if self.admins {
                    admins::MANAGE_ADMINS
                } else {
                    0
                },
        };
        let set = manages && admins::may_set(&actor, &tiered(target), mask, mask);
        let revoke = admins::may_revoke(&actor, &tiered(target), mask);
        (set || revoke).then(|| json!({"appoint":false,"set":set,"revoke":revoke}))
    }

    fn row(&self, m: Member, roles: &BTreeMap<&str, usize>) -> Option<Entry> {
        let owner = self.owners.contains(&m.ik);
        let joined = m.m == "join";
        let invited = m.m == "invite";
        let banned = m.m == "ban";
        if joined {
            if !owner
                && (self.resolving
                    || self
                        .required
                        .as_ref()
                        .is_some_and(|id| !m.roles.contains(id)))
            {
                return None;
            }
        } else if !invited && !banned {
            return None;
        }
        let rank = self.rank.as_ref().map(Position::rank);
        let target = m.rank.rank();
        let below = rank
            .as_ref()
            .is_some_and(|r| hier::outranks(&tiered(r), &tiered(&target)));
        let unban = banned
            && self.perms & rules::BAN != 0
            && rank.as_ref().is_some_and(|r| {
                m.ban_rank
                    .as_ref()
                    .is_none_or(|b| hier::may_unban(&tiered(r), &tiered(&b.rank())))
            });
        let mine = invited
            && m.inviters
                .as_ref()
                .is_some_and(|by| !by.is_empty() && by.iter().all(|x| *x == self.me));
        let mut row = json!({
            "ik":m.ik,"m":m.m,"name":m.name,"owner":owner,
            "online":joined && m.online,"contact":m.contact,"below":below,
            "waits":invited && m.waits && m.trying,"myInvite":mine,"unban":unban,
            "roles":[],"top":null
        });
        if let Some(own) = &m.profile_name
            && !own.is_empty()
            && *own != m.name
        {
            row["profileName"] = json!(own);
        }
        for field in ["profileLocked", "nick", "av", "pic", "bio", "bn"] {
            if let Some(v) = m.profile.get(field) {
                row[field] = v.clone();
            }
        }
        if banned {
            if let Some(end) = m.ban_until {
                row["banUntil"] = json!(end);
                if m.ban_by.as_ref() == Some(&self.me) {
                    row["banMine"] = json!(true);
                }
            }
            if let Some(s) = &m.ban_reason {
                row["banReason"] = json!(s.chars().take(self.reason).collect::<String>());
            }
        }
        if joined {
            if !owner
                && m.ik != self.me
                && (self.owners.contains(&self.me)
                    || (self.perms & rules::reset_bit(self.rules) != 0 && below))
            {
                row["resetProfile"] = json!(true);
            }
            if let Some(acts) = self.admin_acts(&m, &target, owner) {
                row["adminActs"] = acts;
            }
            if let Some(admin) = m.admin {
                row["admin"] = admin;
            }
            if let Some(end) = m.timeout_until {
                row["timeoutUntil"] = json!(end);
                if self.perms & rules::TIMEOUT != 0
                    && let Some(why) = m.timeout_reason
                {
                    row["timeoutReason"] = json!(why);
                }
            }
            let mut held = m.roles;
            held.retain(|id| roles.contains_key(id.as_str()));
            held.sort_by_key(|id| roles[id.as_str()]);
            row["top"] = json!(held.first());
            row["roles"] = json!(held);
            if let Some(t) = m.join_ts {
                row["joinedAt"] = json!(t);
            }
            if self.perms & rules::INVITE != 0
                && let Some(id) = m.code_id
            {
                let label = m
                    .code_label
                    .unwrap_or_default()
                    .chars()
                    .take(self.label)
                    .collect::<String>();
                row["via"] = json!({"id":id,"label":label});
                if let Some(by) = m.code.or(m.via).filter(|s| !s.is_empty()) {
                    row["via"]["by"] = json!(by);
                }
            }
        }
        Some(Entry {
            join: m.join_ts,
            row,
        })
    }
}

#[derive(Deserialize)]
pub struct Changes {
    viewer: Viewer,
    put: Vec<Member>,
    remove: Vec<String>,
}

#[derive(Default)]
pub struct Roster {
    rev: u64,
    rows: BTreeMap<String, Entry>,
    order: Vec<String>,
    put: Vec<String>,
    remove: Vec<String>,
    reordered: bool,
    joined: usize,
    online: usize,
    holders: BTreeMap<String, usize>,
}

#[derive(Serialize)]
pub struct MemberPage<'a> {
    rev: u64,
    total: usize,
    next: Option<usize>,
    put: Vec<&'a Value>,
    remove: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<&'a [String]>,
    joined: usize,
    online: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    holders: Option<&'a BTreeMap<String, usize>>,
}

impl Roster {
    fn count(&mut self, entry: &Entry, up: bool) {
        let m = &entry.row;
        if m["m"] != "join" {
            return;
        }
        let change = |value: &mut usize| if up { *value += 1 } else { *value -= 1 };
        change(&mut self.joined);
        if m["online"] == true {
            change(&mut self.online);
        }
        for id in m["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let count = self.holders.entry(id.to_string()).or_default();
            change(count);
            if *count == 0 {
                self.holders.remove(id);
            }
        }
    }
    fn remove(&mut self, id: String) {
        if let Some(old) = self.rows.remove(&id) {
            self.count(&old, false);
            self.remove.push(id);
            self.reordered = true;
        }
    }
    pub fn apply(&mut self, delta: Changes) {
        self.put.clear();
        self.remove.clear();
        self.reordered = false;
        let roles = delta
            .viewer
            .roles
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        for id in delta.remove {
            self.remove(id);
        }
        for member in delta.put {
            let id = member.ik.clone();
            let Some(next) = delta.viewer.row(member, &roles) else {
                self.remove(id);
                continue;
            };
            if let Some(old) = self.rows.get(&id)
                && old.join == next.join
                && old.row == next.row
            {
                continue;
            }
            self.count(&next, true);
            let join = next.join;
            if let Some(old) = self.rows.insert(id.clone(), next) {
                self.count(&old, false);
                self.reordered |= join != old.join;
            } else {
                self.reordered = true;
            }
            self.put.push(id);
        }
        if self.reordered {
            self.order = self.rows.keys().cloned().collect();
            self.order.sort_by(|a, b| {
                self.rows[a]
                    .join
                    .unwrap_or(i64::MAX)
                    .cmp(&self.rows[b].join.unwrap_or(i64::MAX))
                    .then_with(|| js::cmp(a, b))
            });
        }
        if !self.put.is_empty() || !self.remove.is_empty() {
            self.rev += 1;
        }
    }

    /// Both the changed rows and the optional updated ordering travel in pages of 50.
    /// A reader without the prior revision can instead request a complete page.
    pub fn page(&self, cursor: usize, full: bool) -> MemberPage<'_> {
        fn slice<T>(rows: &[T], cursor: usize) -> &[T] {
            &rows[cursor.min(rows.len())..cursor.saturating_add(PAGE).min(rows.len())]
        }
        let put = if full { &self.order } else { &self.put };
        let remove = if full { &[][..] } else { &self.remove };
        let order = (full || self.reordered).then_some(&self.order);
        let end = put.len().max(remove.len()).max(order.map_or(0, Vec::len));
        let next = cursor.saturating_add(PAGE);
        MemberPage {
            rev: self.rev,
            total: self.order.len(),
            next: (next < end).then_some(next),
            put: slice(put, cursor)
                .iter()
                .map(|id| &self.rows[id].row)
                .collect(),
            remove: slice(remove, cursor),
            order: order.map(|ids| slice(ids, cursor)),
            joined: self.joined,
            online: self.online,
            holders: (cursor == 0).then_some(&self.holders),
        }
    }
}

/// Other view sections use stable row keys. Keep big permission masks and opaque
/// host values on the host, returning only the rows needing replacement.
#[derive(Default)]
pub struct Section {
    keys: Vec<String>,
    values: BTreeMap<String, Value>,
}
#[derive(Serialize)]
pub struct Patch {
    pub put: Vec<usize>,
    pub remove: Vec<String>,
    pub reorder: bool,
}
impl Section {
    pub fn update(&mut self, rows: Vec<(String, Value)>) -> Patch {
        let mut put = vec![];
        let mut keys = Vec::with_capacity(rows.len());
        let mut remaining: BTreeSet<_> = self.keys.iter().cloned().collect();
        for (i, (id, row)) in rows.into_iter().enumerate() {
            remaining.remove(&id);
            if self.values.get(&id) != Some(&row) {
                self.values.insert(id.clone(), row);
                put.push(i);
            }
            keys.push(id);
        }
        for id in &remaining {
            self.values.remove(id);
        }
        let reorder = self.keys != keys;
        self.keys = keys;
        Patch {
            put,
            remove: remaining.into_iter().collect(),
            reorder,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn viewer() -> Value {
        json!({"me":"owner","owners":["owner"],"rank":[9007199254740992_i64,""],"perms":rules::ALL,
            "rules":6,"admins":false,"joined":true,"roles":["mod","helper"],"reason":4,"label":8,"resolving":false})
    }
    fn row(id: usize) -> Value {
        json!({"ik":format!("m{id:05}"),"joinTs":id,"name":"Taylor","profile":{},"m":"join",
        "rank":[-1,""],"roles":["helper","gone","mod"],"online":true,"contact":false,"trying":false})
    }
    fn delta(who: Value, rows: Vec<Value>, remove: &[&str]) -> Changes {
        serde_json::from_value(json!({"viewer":who,"put":rows,"remove":remove})).unwrap()
    }
    #[test]
    fn pages_are_ordered_and_presence_changes_replace_just_one_key() {
        let mut r = Roster::default();
        r.apply(delta(viewer(), (0..121).rev().map(row).collect(), &[]));
        let p = r.page(0, false);
        assert_eq!(p.rev, 1);
        assert_eq!(p.order.unwrap()[0], "m00000");
        assert_eq!((p.put.len(), p.next, p.online), (50, Some(50), 121));
        assert_eq!(p.holders.unwrap()["mod"], 121);
        let p = r.page(100, true);
        assert_eq!((p.put.len(), p.next), (21, None));
        assert_eq!(p.put[0]["ik"], "m00100");
        assert_eq!(p.put[0]["roles"], json!(["mod", "helper"]));
        let mut changed = row(72);
        changed["online"] = json!(false);
        r.apply(delta(viewer(), vec![changed.clone()], &[]));
        let p = r.page(0, false);
        assert_eq!((p.rev, p.put.len(), p.online, p.total), (2, 1, 120, 121));
        assert!(p.order.is_none());
        r.apply(delta(viewer(), vec![changed], &[]));
        let p = r.page(0, false);
        assert_eq!((p.rev, p.put.len()), (2, 0));
        r.apply(delta(viewer(), vec![], &["m00072"]));
        let p = r.page(0, false);
        assert_eq!(p.remove, ["m00072"]);
        assert_eq!(p.holders.unwrap()["mod"], 120);
        assert_eq!(r.page(50, true).put[22]["ik"], "m00073");
    }
    #[test]
    fn unlisted_members_do_not_contribute_to_presence_or_role_counts() {
        let mut r = Roster::default();
        let mut who = viewer();
        who["required"] = json!("member");
        r.apply(delta(who.clone(), vec![row(1)], &[]));
        assert_eq!(r.page(0, false).joined, 0);
        let mut listed = row(1);
        listed["roles"] = json!(["member", "mod"]);
        r.apply(delta(who.clone(), vec![listed.clone()], &[]));
        assert_eq!(r.page(0, false).online, 1);
        who["resolving"] = json!(true);
        r.apply(delta(who, vec![listed], &[]));
        let p = r.page(0, false);
        assert_eq!((p.online, p.joined), (0, 0));
        assert!(p.holders.unwrap().is_empty());
    }
    #[test]
    fn only_authorized_readers_receive_private_fields() {
        let mut r = Roster::default();
        let mut m = row(1);
        m["timeoutUntil"] = json!(100);
        m["timeoutReason"] = json!("private");
        m["codeId"] = json!("invite");
        r.apply(delta(viewer(), vec![m.clone()], &[]));
        let p = r.page(0, false);
        assert_eq!(p.put[0]["timeoutReason"], "private");
        assert_eq!(p.put[0]["via"]["id"], "invite");
        let mut who = viewer();
        who["me"] = json!("peer");
        who["perms"] = json!(0);
        who["rank"] = json!([-1, ""]);
        r.apply(delta(who, vec![m], &[]));
        let p = r.page(0, false);
        for k in ["timeoutReason", "via", "resetProfile", "adminActs"] {
            assert!(p.put[0].get(k).is_none());
        }
    }
    #[test]
    fn sections_send_only_changes_and_preserve_order() {
        let mut section = Section::default();
        let first = ("a".to_owned(), json!({"kind":"text"}));
        let second = ("b".to_owned(), json!({"kind":"voice"}));
        let p = section.update(vec![first.clone(), second.clone()]);
        assert_eq!(p.put, [0, 1]);
        let p = section.update(vec![second.clone(), first]);
        assert!(p.reorder && p.put.is_empty());
        let p = section.update(vec![second]);
        assert_eq!(p.remove, ["a"]);
        assert!(p.put.is_empty());
    }
}
