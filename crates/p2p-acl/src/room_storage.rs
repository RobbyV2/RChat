//! The room's storage policy: what storage drops, proofs worth posting, causes hiding bodies,
//! bodies wanted back, and acknowledgements a member may make.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{Value, json};

use crate::admit::{decide, past_of};

use crate::js::{self, Id};
use crate::reach::{EMPTY, Map, Set};
use crate::room::{AclRoom, PlanReq};
use crate::rules::{AclEv, quantum_rules};
use crate::storage::{orphan_drops, stable_deny, under_droppable};
use crate::visibility::{ContentEv, Hidden};

fn ids_json<'a>(l: impl IntoIterator<Item = &'a Id>) -> Value {
    Value::Array(l.into_iter().map(|x| json!(&**x)).collect())
}

pub fn evict(room: &mut AclRoom, id: &str, on: bool) {
    let t = room
        .contents
        .get(id)
        .filter(|m| &*m.t == "edit")
        .and_then(|m| m.text("target"))
        .map(js::id);
    if on {
        room.evicted.insert(js::id(id));
        if let Some(t) = t {
            room.evicted_edits.entry(t).or_default().insert(js::id(id));
        }
    } else if room.evicted.shift_remove(id)
        && let Some(t) = t
    {
        let empty = room.evicted_edits.get_mut(&t).is_some_and(|s| {
            s.shift_remove(id);
            s.is_empty()
        });
        if empty {
            room.evicted_edits.shift_remove(&t);
        }
    }
}

impl AclRoom {
    /// What storage drops now, beyond what it dropped before: the orphan rule's ACL events, and
    /// content with its header: past its device's fork point (but the pair defining it), past a
    /// revocation's watermark, or hidden and citing a dropped event. `mine`: this device, whose
    /// own events stay.
    pub fn drops(&mut self, mine: Option<&str>) -> Value {
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return json!({ "acl": [], "content": [] });
        }
        self.view();
        let fe = self.r.acl.evaluation(&self.r.store);
        let (acl, content) = {
            let fe = fe.borrow();
            let ix = &self.r.acl.ix;
            let v = self.vis();
            let keep = |i: usize| Some(&*ix.ev[i].dev) == mine;
            let under = under_droppable(&fe, ix, &keep);
            let mut touching: HashSet<Id> = HashSet::new();
            let mut cited = vec![false; ix.n];
            for m in self.contents.values() {
                if !m.ap.iter().any(|p| ix.at.get(p).is_some_and(|&i| under[i])) {
                    continue;
                }
                touching.insert(m.id.clone());
                if v.visible(m) {
                    for p in &m.ap {
                        if let Some(&i) = ix.at.get(p) {
                            cited[i] = true;
                        }
                    }
                }
            }
            let acl: Vec<crate::storage::Drop> =
                orphan_drops(&fe, ix, &|i| cited[i], &keep, &self.gone)
                    .into_iter()
                    .filter(|d| !self.gone.contains_key(&d.id))
                    .collect();
            let gone: HashSet<Id> = acl
                .iter()
                .map(|d| d.id.clone())
                .chain(self.gone.keys().cloned())
                .collect();
            let mut content: Vec<Id> = Vec::new();
            let mut pairs: Map<Id, std::collections::BTreeSet<Id>> = Map::default();
            for m in self.contents.values() {
                if Some(&*m.dev) == mine {
                    continue;
                }
                let cites = touching.contains(&m.id)
                    && m.ap
                        .iter()
                        .any(|p| gone.contains(p) || self.r.acl.is_header(p))
                    && !v.visible(m);
                if !cites && v.drop_kind(m).is_none() {
                    continue;
                }
                let pair = pairs
                    .entry(m.dev.clone())
                    .or_insert_with(|| v.fc_pair(&m.dev));
                if !pair.contains(&m.id) {
                    content.push(m.id.clone());
                }
            }
            (acl, content)
        };
        for d in &acl {
            self.gone.insert(d.id.clone(), d.header);
        }
        if !content.is_empty() {
            for id in &content {
                evict(self, id, false);
                self.contents.shift_remove(id);
                self.bodiless.shift_remove(id);
            }
            if let Some(cv) = self.cv.as_mut() {
                cv.remove(content.iter().map(|x| &**x));
            }
        }
        json!({
            "acl": acl.iter().map(|d| json!({ "id": &*d.id, "header": d.header })).collect::<Vec<_>>(),
            "content": ids_json(&content),
        })
    }

    /// Evidence worth a proof, for the devices with new events since the last call (or
    /// `devs`): the held pair with the lowest fork point against each, when a proof of it that
    /// `q` posts now would be admitted.
    pub fn proofs(&mut self, a: &str, dev: &str, ikh: &str, devs: Option<&[Id]>) -> Vec<Value> {
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return Vec::new();
        }
        let list: Vec<Id> = match devs {
            Some(d) => d.to_vec(),
            None => self.dirty.iter().cloned().collect(),
        };
        self.view();
        let quantum = quantum_rules(self.r.rules().and_then(|r| r.as_i64()));
        let mut out = Vec::new();
        let mut plan: Option<Value> = None;
        for d in list {
            let ev = match *d == *dev {
                true => None,
                false => self.vis().evidence(&d, quantum),
            };
            if ev.is_some() && plan.is_none() {
                plan = Some(self.plan(&PlanReq {
                    t: "proof".into(),
                    l: 'a',
                    a: a.into(),
                    dev: dev.into(),
                    to: None,
                    ap: None,
                }));
            }
            let ap: Vec<Id> = plan
                .as_ref()
                .and_then(|p| p["ap"].as_array())
                .map(|l| l.iter().filter_map(|x| x.as_str().map(js::id)).collect())
                .unwrap_or_default();
            // Without a position to post from, the rest waits for the next call.
            if plan.is_some() && ap.is_empty() {
                return out;
            }
            if devs.is_none() {
                self.dirty.shift_remove(&d);
            }
            let (Some(ev), Some(plan)) = (ev, plan.as_ref()) else {
                continue;
            };
            let mut c = crate::js::Content::new();
            c.insert("x".into(), ev.x.json());
            c.insert("y".into(), ev.y.json());
            let e = AclEv {
                id: js::blank(),
                t: js::id("proof"),
                a: js::id(a),
                relay: None,
                dev: js::id(dev),
                seq: plan["seq"].as_i64().unwrap_or(-1) + 1,
                ap: ap.clone(),
                aprev: plan["aprev"].as_str().map(js::id),
                iprev: None,
                ts: plan["ts"].as_i64().unwrap_or(0),
                c: Rc::new(c),
                ikh: Some(js::id(ikh)),
            };
            let ix = &self.r.acl.ix;
            let at = self.r.acl.state_of(&ap, &self.r.store);
            if decide(&e, &past_of(ix, &ap), &at, self.r.binds()).is_ok() {
                out.push(json!({ "dev": &*d, "f": ev.f, "x": &*ev.x.id, "y": &*ev.y.id }));
            }
        }
        out
    }

    /// The causes hiding held content that still has its body (of `only`, when given), with S2
    /// and S3 worked out once per state.
    pub fn purgeable(&mut self, only: Option<&[Id]>) -> Value {
        let mut out = json!({ "live": [], "causes": [], "other": [] });
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return out;
        }
        self.view();
        if self.stab_at != self.evals {
            self.stab.clear();
            self.stab_at = self.evals;
        }
        let mut stab = std::mem::take(&mut self.stab);
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let ix = &self.r.acl.ix;
        let v = self.vis();
        let mut live: Set<Id> = Set::default();
        let mut people: Set<Id> = Set::default();
        people.extend(ix.rem_ev.keys().cloned());
        people.extend(ix.revoke_ev.keys().cloned());
        people.extend(ix.by_author.keys().cloned());
        for p in &people {
            for d in fe.against_member(p) {
                live.insert(ix.ids[d].clone());
            }
            if let Some(w) = v.wiped_by(p, None) {
                live.insert(ix.ids[w].clone());
            }
        }
        out["live"] = ids_json(&live);
        let pool: Vec<Rc<ContentEv>> = match only {
            Some(only) => only
                .iter()
                .filter_map(|id| self.cv.as_ref().and_then(|cv| cv.by_id(id)).cloned())
                .collect(),
            None => v.hideable(),
        };
        let mut by: Map<String, (Id, &'static str, bool, Vec<Id>)> = Map::default();
        let mut other: Vec<Id> = Vec::new();
        let mut stable = |key: &str, f: &dyn Fn() -> bool| -> bool {
            if let Some(x) = stab.get(key) {
                return *x;
            }
            let x = f();
            stab.insert(key.to_string(), x);
            x
        };
        for m in &pool {
            if self.bodiless.contains(&m.id) {
                continue;
            }
            if v.self_redacted(m) {
                by.entry(String::new())
                    .or_insert_with(|| (js::blank(), "self", true, Vec::new()))
                    .3
                    .push(m.id.clone());
                continue;
            }
            let Some(h) = v.hidden(m) else {
                continue;
            };
            let (group, cause) = match &h {
                Hidden::Removed { by: d } | Hidden::Wipe { by: d } => {
                    let i = ix.at[d];
                    let kind = match h {
                        Hidden::Wipe { .. } => "wipe",
                        _ => "deny",
                    };
                    let key = d.to_string();
                    let st = by
                        .get(&key)
                        .map(|c| c.2)
                        .unwrap_or_else(|| stable(&key, &|| stable_deny(&fe, ix, i)));
                    (key, (d.clone(), kind, st))
                }
                Hidden::Redacted { by: r } => {
                    let key = format!("{r}|{}", m.a);
                    let st = match by.get(&key) {
                        Some(c) => c.2,
                        None => {
                            let rm = self.cv.as_ref().and_then(|cv| cv.by_id(r)).cloned();
                            stable(&key, &|| {
                                rm.as_ref().is_some_and(|rm| v.stable_redaction(rm, m))
                            })
                        }
                    };
                    (key, (r.clone(), "redact", st))
                }
                Hidden::Unsealed => continue,
                _ => {
                    other.push(m.id.clone());
                    continue;
                }
            };
            by.entry(group)
                .or_insert_with(|| (cause.0, cause.1, cause.2, Vec::new()))
                .3
                .push(m.id.clone());
        }
        let causes = Value::Array(
            by.values()
                .map(|(id, kind, stable, ids)| json!({ "id": &**id, "kind": kind, "stable": stable, "ids": ids_json(ids) }))
                .collect(),
        );
        drop(v);
        drop(fe);
        self.stab = stab;
        out["causes"] = causes;
        out["other"] = ids_json(&other);
        out
    }

    /// Content held without its body that shows now: its body is wanted from peers.
    pub fn wanted(&mut self) -> Vec<Id> {
        if self.bodiless.is_empty() {
            return Vec::new();
        }
        let ids: Vec<Id> = self
            .bodiless
            .iter()
            .filter(|id| !self.evicted.contains(*id))
            .cloned()
            .collect();
        ids.into_iter().filter(|id| self.shows(id)).collect()
    }

    /// Whether these bodies may be taken back now (`viewed`: also evicted ones).
    pub fn restorable(&mut self, ids: &[Id], viewed: bool) -> Vec<bool> {
        ids.iter()
            .map(|id| {
                self.bodiless.contains(id)
                    && (viewed || !self.evicted.contains(id))
                    && self.shows(id)
            })
            .collect()
    }

    pub(crate) fn shows(&mut self, id: &str) -> bool {
        self.view();
        let v = self.vis();
        let Some(m) = self.cv.as_ref().and_then(|cv| cv.by_id(id)) else {
            return false;
        };
        if !v.visible(m) {
            return false;
        }
        if &*m.t != "edit" {
            return true;
        }
        m.text("target")
            .and_then(|t| self.cv.as_ref().and_then(|cv| cv.by_id(t)))
            .is_some_and(|t| v.visible(t))
    }

    /// Content storage didn't keep after all: it goes, and its device's highest held seq is
    /// what is held again.
    pub fn unhold(&mut self, ids: &[Id]) {
        let mut devs: Set<Id> = Set::default();
        for id in ids {
            if let Some(m) = self.contents.get(id) {
                devs.insert(m.dev.clone());
            }
            evict(self, id, false);
            self.contents.shift_remove(id);
            self.bodiless.shift_remove(id);
        }
        if devs.is_empty() {
            return;
        }
        if let Some(cv) = self.cv.as_mut() {
            cv.remove(ids.iter().map(|x| &**x));
        }
        for d in &devs {
            self.max_content.shift_remove(d);
        }
        let held: Vec<(Id, i64)> = self
            .contents
            .values()
            .filter(|m| devs.contains(&m.dev))
            .map(|m| (m.dev.clone(), m.seq))
            .collect();
        for (d, seq) in held {
            let top = self.max_content.entry(d).or_insert(-1);
            *top = (*top).max(seq);
        }
    }

    /// Storage purged bodies (`have` false; `evicted`: for space) or got them back.
    pub fn bodies(&mut self, ids: &[Id], have: bool, evicted: bool) {
        for id in ids {
            if have {
                self.bodiless.shift_remove(id);
                evict(self, id, false);
                // Its author's edits that waited with it are wanted with it now.
                let waiting: Vec<Id> = self
                    .evicted_edits
                    .get(id)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default();
                for x in waiting {
                    evict(self, &x, false);
                }
            } else if self.contents.contains_key(id) {
                self.bodiless.insert(id.clone());
                if evicted {
                    evict(self, id, true);
                }
            }
        }
    }

    /// Moderators' redactions `me` may acknowledge with a mark (S2).
    pub fn acks(&mut self, me: &str) -> Vec<Id> {
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return Vec::new();
        }
        self.view();
        let st = self.r.state();
        let ix = &self.r.acl.ix;
        let f = st.facts(ix);
        let mem: Vec<Id> = f.full().mem.iter().cloned().collect();
        let v = self.vis();
        let mut named: HashSet<String> = HashSet::new();
        for &i in ix.by_author.get(me).map_or(EMPTY, Vec::as_slice) {
            if let Some(ack) = ix.ev[i].c.get("ack").and_then(Value::as_array) {
                named.extend(ack.iter().filter_map(|x| x.as_str().map(str::to_string)));
            }
        }
        let per_pass = self.r.store.local.acl.acks_per_pass as usize;
        let mut out = Vec::new();
        for r in self.contents.values() {
            if !matches!(&*r.t, "redact" | "purge") || *r.a == *me || named.contains(&*r.id) {
                continue;
            }
            let hides = |t: &ContentEv| {
                if *t.a == *me || t.a == r.a {
                    return false;
                }
                matches!(v.hidden(t), Some(Hidden::Redacted { by }) if by == r.id)
            };
            let targets: Vec<Rc<ContentEv>> = match &*r.t {
                "purge" => v.purged_by(r),
                _ => r
                    .text("target")
                    .and_then(|t| self.cv.as_ref().and_then(|cv| cv.by_id(t)).cloned())
                    .into_iter()
                    .collect(),
            };
            // S2 needs 3 acknowledging events of 2 identities, and each names it once: 3 members
            // besides its two authors. A purge is witnessed for each author it names apart.
            let mut owed: Map<Id, bool> = Map::default();
            let mut owes = |t: &ContentEv| -> bool {
                if let Some(x) = owed.get(&t.a) {
                    return *x;
                }
                let others = mem.iter().filter(|p| **p != r.a && **p != t.a).count();
                let x = others >= 3 && !v.redaction_witnessed(r, t);
                owed.insert(t.a.clone(), x);
                x
            };
            if !targets.iter().any(|t| hides(t) && owes(t)) {
                continue;
            }
            out.push(r.id.clone());
            if out.len() >= per_pass {
                break;
            }
        }
        out
    }
}
