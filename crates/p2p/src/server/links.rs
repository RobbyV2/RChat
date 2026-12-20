//! Routing on an evaluated room snapshot. A state-only link can repair an admission
//! or a removal without disclosing chat history. Actual delivery also goes through serve.
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Membership {
    Join,
    Invite,
    Leave,
    Ban,
    #[serde(other)]
    Unknown,
}
use Membership::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    ik: String,
    m: Membership,
    rem: Option<String>,
    by: Option<String>,
    rem_t: Option<String>,
    rem_ts: Option<f64>,
    via: Option<String>,
    code: Option<String>,
    code_id: Option<String>,
    join_ts: Option<f64>,
}

#[derive(Deserialize)]
pub struct Snapshot {
    me: String,
    legacy: bool,
    joining: bool,
    cascade: Option<f64>,
    members: Vec<Member>,
    old: Vec<(String, Membership)>,
    carried: BTreeSet<String>,
}

#[derive(Debug, PartialEq)]
pub enum Access {
    Full,
    State,
    None,
}

pub struct Links {
    me: String,
    legacy: bool,
    joining: bool,
    cascade: Option<f64>,
    members: BTreeMap<String, Member>,
    old: BTreeSet<String>,
    carried: BTreeSet<String>,
    others: Vec<String>,
    candidates: Vec<String>,
}

impl Links {
    pub fn new(s: Snapshot) -> Self {
        let mut members = BTreeMap::new();
        let mut others = vec![];
        for member in s.members {
            if member.m == Join && member.ik != s.me {
                others.push(member.ik.clone());
            }
            members.insert(member.ik.clone(), member);
        }
        let mine = members.get(&s.me).map(|m| m.m);
        let mut old = BTreeSet::new();
        let mut candidates = vec![];
        for (id, state) in s.old {
            if state != Join || id == s.me || !old.insert(id.clone()) {
                continue;
            }
            let here = members.get(&id).map(|m| m.m);
            if s.joining && mine != Some(Join) && here != Some(Join) {
                // Anyone already holding the successor can help bootstrap it.
                others.push(id);
            } else if mine == Some(Join)
                && matches!(here, None | Some(Invite))
                && s.carried.contains(&id)
            {
                candidates.push(id);
            }
        }
        Self {
            me: s.me,
            legacy: s.legacy,
            joining: s.joining,
            cascade: s.cascade,
            members,
            old,
            carried: s.carried,
            others,
            candidates,
        }
    }

    pub fn others(&self) -> &[String] {
        &self.others
    }
    pub fn candidates(&self) -> impl Iterator<Item = &String> {
        self.others.iter().chain(&self.candidates)
    }
    pub fn settling(&self, now: f64, settle: f64) -> bool {
        !self.candidates.is_empty()
            && self
                .members
                .get(&self.me)
                .is_some_and(|m| now - m.join_ts.unwrap_or(0.) < settle)
    }
    pub fn lost(&self, now: f64, cut: f64) -> bool {
        self.cascade.is_some_and(|at| at != 0. && now - at < cut)
    }
    fn out_for_now(&self, now: f64, cut: f64) -> bool {
        self.lost(now, cut)
            || self.members.get(&self.me).is_some_and(|m| {
                m.rem.is_some()
                    && m.by.as_ref() != Some(&self.me)
                    && m.rem_ts.is_some_and(|t| now - t < cut)
            })
    }
    pub(super) fn membership(&self, ik: &str) -> Option<Membership> {
        self.members.get(ik).map(|m| m.m)
    }
    pub(super) fn uses(&self, code: &str) -> usize {
        self.members
            .values()
            .filter(|m| m.code_id.as_deref() == Some(code))
            .count()
    }
    pub fn active(&self, now: f64, cut: f64) -> bool {
        !self.legacy
            && (self.joining
                || matches!(self.membership(&self.me), Some(Join | Invite))
                || self.out_for_now(now, cut))
    }
    /// A join cascaded out when a kick removed its inviter or code issuer.
    /// Bans and disowned devices do not qualify for automatic recovery.
    pub fn cut_out(&self, ik: &str, now: f64, cut: f64) -> bool {
        let Some(m) = self.members.get(ik) else {
            return false;
        };
        m.m == Leave
            && m.rem.is_none()
            && [m.via.as_ref(), m.code.as_ref()]
                .into_iter()
                .flatten()
                .any(|by| {
                    self.members.get(by).is_some_and(|r| {
                        r.m == Leave
                            && r.rem_t.as_deref() == Some("kick")
                            && r.rem_ts.is_some_and(|t| now - t < cut)
                    })
                })
    }

    pub fn access(&self, ik: &str, preferred: bool, redeeming: bool, now: f64, cut: f64) -> Access {
        if self.legacy {
            return Access::None;
        }
        let mine = self.membership(&self.me);
        if self.joining && mine != Some(Join) && (preferred || self.old.contains(ik)) {
            return Access::Full;
        }
        let peer = self.membership(ik);
        if !self.joining && !matches!(mine, Some(Join | Invite)) {
            return if matches!(mine, Some(Leave | Ban))
                && peer == Some(Join)
                && self.out_for_now(now, cut)
            {
                Access::State
            } else {
                Access::None
            };
        }
        match peer {
            Some(Join) => Access::Full,
            Some(Invite) => Access::State,
            None if matches!(mine, Some(Join | Invite))
                && self.old.contains(ik)
                && self.carried.contains(ik) =>
            {
                Access::State
            }
            _ if mine == Some(Join) && (redeeming || self.cut_out(ik, now, cut)) => Access::State,
            _ => Access::None,
        }
    }

    pub fn co_member(&self, ik: &str, preferred: bool) -> bool {
        if self.legacy {
            return false;
        }
        if matches!(self.membership(&self.me), Some(Join | Invite)) {
            return matches!(self.membership(ik), Some(Join | Invite));
        }
        self.joining && (preferred || self.old.contains(ik) || self.membership(ik) == Some(Join))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn snapshot(members: Value) -> Snapshot {
        serde_json::from_value(json!({"me":"a","joining":false,"legacy":false,"members":members,"old":[],"carried":[]})).unwrap()
    }
    #[test]
    fn kick_cascade_expires_and_bans_never_restore_a_join() {
        let s = Links::new(snapshot(json!([
            {"ik":"a","m":"join"}, {"ik":"b","m":"leave","remT":"kick","remTs":10},
            {"ik":"c","m":"ban","remT":"ban","remTs":10}, {"ik":"d","m":"leave","via":"b"},
            {"ik":"e","m":"leave","code":"b"}, {"ik":"f","m":"leave","via":"c"},
            {"ik":"g","m":"leave","via":"b","rem":"direct"}
        ])));
        for id in ["d", "e"] {
            assert_eq!(s.access(id, false, false, 19., 10.), Access::State);
            assert_eq!(s.access(id, false, false, 20., 10.), Access::None);
            assert!(!s.co_member(id, false));
        }
        for id in ["f", "g"] {
            assert_eq!(s.access(id, false, false, 19., 10.), Access::None);
        }
        assert_eq!(s.access("new", false, true, 19., 10.), Access::State);
        assert_eq!(s.access("new", false, false, 19., 10.), Access::None);
    }
    #[test]
    fn a_recent_removal_allows_only_acl_until_the_deadline() {
        let s = Links::new(snapshot(json!([
            {"ik":"a","m":"ban","rem":"id","remTs":15,"by":"b"}, {"ik":"b","m":"join"}, {"ik":"c","m":"invite"}
        ])));
        assert!(s.active(16., 5.));
        assert!(!s.active(20., 5.));
        assert_eq!(s.access("b", true, true, 16., 5.), Access::State);
        assert_eq!(s.access("b", true, true, 20., 5.), Access::None);
        assert_eq!(s.access("c", true, true, 16., 5.), Access::None);
        assert!(!s.co_member("b", true));
    }
    #[test]
    fn transfer_bootstrap_and_settling_are_distinct() {
        let mut s = snapshot(json!([{"ik":"d","m":"join"},{"ik":"q","m":"ban"}]));
        s.old = vec![
            ("b".into(), Join),
            ("d".into(), Join),
            ("f".into(), Join),
            ("q".into(), Join),
            ("x".into(), Ban),
        ];
        s.carried = ["b", "d", "q", "x"].map(String::from).into();
        s.joining = true;
        let links = Links::new(s);
        assert_eq!(links.others(), ["d", "b", "f", "q"]);
        assert_eq!(links.access("f", false, false, 12., 10.), Access::Full);
        assert!(links.co_member("f", false));
        assert!(!links.co_member("x", false));
        let mut s = snapshot(
            json!([{"ik":"a","m":"join","joinTs":11},{"ik":"d","m":"join"},{"ik":"q","m":"ban"}]),
        );
        s.old = links.old.into_iter().map(|id| (id, Join)).collect();
        s.carried = links.carried;
        let links = Links::new(s);
        assert_eq!(links.others(), ["d"]);
        assert_eq!(
            links.candidates().map(String::as_str).collect::<Vec<_>>(),
            ["d", "b"]
        );
        assert!(links.settling(20., 10.));
        assert!(!links.settling(21., 10.));
        assert_eq!(links.access("b", false, false, 20., 10.), Access::State);
        assert_eq!(links.access("f", false, false, 20., 10.), Access::None);
        assert_eq!(links.access("q", false, false, 20., 10.), Access::None);
        assert!(!links.co_member("b", false));
    }
}
