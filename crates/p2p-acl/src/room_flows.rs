//! Flows of the room the page runs on its own events: what still counts, what an upgrade
//! carries over, our denies to re-apply, and what a lost device did.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{Map as JsonMap, Value, json};

use crate::facts::FullFacts;
use crate::js::{self, Content, Id};
use crate::reach::EMPTY;
use crate::room::AclRoom;
use crate::rules::{AclEv, EVERYONE, authority, ends_timeout, guards, introduces};
use crate::state::Status;
use crate::summary::{
    categories_of, chcats_of, overwrites_of, reset_json, roles_of, separators_of,
};

fn num(n: f64) -> Value {
    crate::summary::num(n)
}

/// Whether a deny's effect still holds in `f`.
fn standing(t: &str, c: &Content, f: &FullFacts) -> bool {
    let to = c.get("to").and_then(Value::as_str).unwrap_or("");
    let role = c.get("role").and_then(Value::as_str).unwrap_or("");
    match t {
        "kick" => !f.mem.contains(to),
        "ban" => f.ban.contains(to),
        "timeout" => f.timeouts.get(to).copied() == c.get("until").and_then(Value::as_f64),
        "admin" => {
            let now = f.admins.get(to);
            match c.get("on") == Some(&json!(true)) {
                true => now.is_some_and(|n| {
                    c.get("bits").and_then(Value::as_f64) == Some(n.bits as f64)
                        && n.adm == (c.get("adm") == Some(&json!(true)))
                }),
                false => now.is_none(),
            }
        }
        "uninvite" => !f.mem.contains(to) && f.invited.get(to).is_none_or(|l| l.is_empty()),
        "revoke" => !f.holds.get(to).is_some_and(|h| h.contains(role)),
        "role_bits" => {
            (role == EVERYONE || f.roles.contains(role))
                && (f.bits.get(role).copied().unwrap_or(0) as f64 as i64
                    & c.get("bit").and_then(Value::as_f64).unwrap_or(0.0) as i64)
                    == 0
        }
        "role_del" => !f.roles.contains(role),
        "role_move" => f.pos.get(role).copied() == c.get("pos").and_then(Value::as_f64),
        _ => true,
    }
}

/// The role a deny names, not @everyone, which every copy has.
fn role_ref(c: &Content) -> Option<&str> {
    c.get("role")
        .and_then(Value::as_str)
        .filter(|r| *r != EVERYONE)
}

fn without(c: &Content, keys: &[&str]) -> Content {
    c.iter()
        .filter(|(k, _)| !keys.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn probe(t: &str, a: &str, dev: &str, c: Content) -> AclEv {
    AclEv {
        id: js::blank(),
        t: js::id(t),
        a: js::id(a),
        relay: None,
        dev: js::id(dev),
        seq: 0,
        ap: Vec::new(),
        aprev: None,
        iprev: None,
        ts: 0,
        c: Rc::new(c),
        ikh: None,
    }
}

/// A deny of ours to re-apply: its id, type and content (`roleWas`: the role it names as an
/// upgrade carried it over).
pub fn reapply_json(id: &str, t: &str, c: &Content, role_was: Option<&Value>) -> Value {
    let mut v = json!({ "id": id, "t": t, "c": Value::Object(c.clone()) });
    if let Some(r) = role_was {
        v["roleWas"] = r.clone();
    }
    v
}

impl AclRoom {
    /// Whether each event still counts: content that shows; an ACL event in force.
    pub fn counted(&mut self, ids: &[Id]) -> Vec<bool> {
        self.view();
        let st = self.r.state();
        let v = self.vis();
        let ix = &self.r.acl.ix;
        ids.iter()
            .map(|id| {
                if let Some(m) = self.cv.as_ref().and_then(|cv| cv.by_id(id)) {
                    return v.hidden(m).is_none();
                }
                let Some(&i) = ix.at.get(id) else {
                    return false;
                };
                if !self.r.admitted(id) {
                    return false;
                }
                match ix.is_d[i] {
                    true => st.has(ix, Status::Eff, id),
                    false => {
                        !st.has(ix, Status::X, id)
                            && st.cut_of(ix, id).is_none()
                            && !st.has(ix, Status::Tail, id)
                    }
                }
            })
            .collect()
    }

    /// Whether each event stopped counting because of a device's removal.
    pub fn stopped(&mut self, ids: &[Id]) -> Vec<bool> {
        let now = self.counted(ids);
        let v = self.vis();
        ids.iter()
            .zip(now)
            .map(
                |(id, counts)| match self.cv.as_ref().and_then(|cv| cv.by_id(id)) {
                    None => !counts,
                    Some(m) => matches!(v.hidden(m).map(|h| h.why()), Some("revoked" | "fork")),
                },
            )
            .collect()
    }

    /// Project(Eval_S(B(u))) for the upgrade `up`. None when it isn't admitted here.
    pub fn carried(&self, up: &str) -> Option<Value> {
        let ix = &self.r.acl.ix;
        let &i = ix.at.get(up)?;
        if !self.r.admitted(up) || &*ix.ev[i].t != "upgrade" {
            return None;
        }
        let st = self.r.acl.state_of(&ix.ev[i].ap, &self.r.store);
        let f = st.facts(ix).full();
        let c = |x: &Option<crate::js::C>| {
            x.as_ref()
                .map_or(Value::Null, |c| Value::Object((**c).clone()))
        };
        let keyed = |m: &crate::reach::Map<Id, crate::js::C>| -> Value {
            Value::Object(
                m.iter()
                    .map(|(k, v)| (k.to_string(), Value::Object((**v).clone())))
                    .collect(),
            )
        };
        let mut holds = JsonMap::new();
        for ik in &f.mem {
            let h: Vec<Value> = f
                .holds
                .get(ik)
                .map(|h| h.iter().map(|r| json!(&**r)).collect())
                .unwrap_or_default();
            holds.insert(ik.to_string(), Value::Array(h));
        }
        let follow_writes: JsonMap<String, Value> = f
            .follow_writes
            .iter()
            .map(|(k, s)| {
                (
                    k.to_string(),
                    json!({ "event": &*s.event, "at": s.at, "gone": s.gone }),
                )
            })
            .collect();
        let resets: JsonMap<String, Value> = f
            .profile_reset
            .iter()
            .map(|(k, r)| (k.to_string(), reset_json(r)))
            .collect();
        let timeouts: JsonMap<String, Value> = f
            .timeouts
            .iter()
            .map(|(k, t)| (k.to_string(), num(*t)))
            .collect();
        let admins: JsonMap<String, Value> = f
            .admins
            .iter()
            .map(|(k, a)| (k.to_string(), json!({ "bits": a.bits, "adm": a.adm })))
            .collect();
        Some(json!({
            "members": f.mem.iter().map(|x| json!(&**x)).collect::<Vec<_>>(),
            "bans": f.ban.iter().map(|x| json!(&**x)).collect::<Vec<_>>(),
            "holds": holds,
            "roles": Value::Object(roles_of(&f, ix)),
            "channels": keyed(&f.channels),
            "overwrites": Value::Object(overwrites_of(&f)),
            "categories": Value::Object(categories_of(&f)),
            "chcats": Value::Object(chcats_of(&f)),
            "separators": Value::Object(separators_of(&f)),
            "settings": c(&f.setting),
            "memberList": c(&f.member_list),
            "colors": c(&f.colors),
            "features": c(&f.features),
            "channelFeatures": keyed(&f.channel_features),
            "intake": keyed(&f.intake),
            "annc": keyed(&f.annc),
            "followWrites": follow_writes,
            "fol": keyed(&f.fol),
            "fwr": keyed(&f.fwr),
            "hooks": keyed(&f.hooks),
            "hooksOut": keyed(&f.hooks_out),
            "frames": keyed(&f.frames),
            "guestMods": keyed(&f.guest_mods),
            "joinMode": c(&f.join_mode),
            "joins": c(&f.joins),
            "files": c(&f.files),
            "autoState": c(&f.auto_state),
            "visitors": c(&f.visitors),
            "profileMode": c(&f.profile_mode),
            "about": c(&f.about),
            "store": c(&f.store),
            "resets": resets,
            "timeouts": timeouts,
            "admins": admins,
        }))
    }

    /// Our denies in this (old) copy that the upgrade `up` doesn't have in its past, to re-apply
    /// in the new copy. A role is named as the upgrade carried it over.
    pub fn outside(&self, me: &str, up: &str, exclude: &[Id]) -> Vec<Value> {
        let ix = &self.r.acl.ix;
        let Some(&u) = ix.at.get(up) else {
            return Vec::new();
        };
        if ix.genesis.is_none() {
            return Vec::new();
        }
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let carried = roles_of(
            &self
                .r
                .acl
                .state_of(&ix.ev[u].ap, &self.r.store)
                .facts(ix)
                .full(),
            ix,
        );
        let st = self.r.state();
        let f = st.facts(ix).full();
        let mut out = Vec::new();
        for &i in ix.by_author.get(me).map_or(EMPTY, Vec::as_slice) {
            let e = &ix.ev[i];
            if !ix.is_d[i] || ix.is_self_d[i] {
                continue;
            }
            if e.relay.is_some()
                || !fe.in_s(i)
                || fe.eq.x[i] == 1
                || fe.eq.tail[i] == 1
                || exclude.contains(&e.dev)
            {
                continue;
            }
            if ix.has(u, i) {
                continue;
            }
            let c = without(&e.c, &["seen", "reason"]);
            // Still in force here: not cut, and nothing since gave back what it took.
            if !fe.is_eff_i(i) || !standing(&e.t, &c, &f) {
                continue;
            }
            let role = role_ref(&c);
            let was = role.and_then(|r| carried.get(r));
            if role.is_some() && was.is_none() {
                continue;
            }
            out.push(reapply_json(&ix.ids[i], &e.t, &c, was));
        }
        out
    }

    /// Those of `list` we may make here now (authority and guards in the current state). A role
    /// is the one the carry-over made from it.
    pub fn admissible(&self, me: &str, list: &[Value]) -> Vec<Value> {
        let st = self.r.state();
        let ix = &self.r.acl.ix;
        let f = st.facts(ix);
        let owner = ix.genesis.map(|g| ix.ev[g].a.clone());
        let done: Vec<usize> = (0..ix.n)
            .filter(|&i| {
                let e = &ix.ev[i];
                &*e.t == "migrate"
                    && Some(&e.a) == owner.as_ref()
                    && e.c.get("chunk").and_then(|c| c.get("kind")) == Some(&json!("done"))
            })
            .collect();
        let same_role = |c: &Content, was: &Value| {
            ["pos", "bits", "name", "color"]
                .iter()
                .all(|k| c.get(*k) == was.get(*k) || (c.get(*k).is_none() && was.get(*k).is_none()))
        };
        let made_from = |was: &Value| -> Option<Id> {
            let hits: Vec<(&Id, &usize)> = ix
                .role_create
                .iter()
                .filter(|(_, i)| {
                    let e = &ix.ev[**i];
                    Some(&e.a) == owner.as_ref()
                        && same_role(&e.c, was)
                        && !done.iter().any(|&d| ix.has(**i, d))
                })
                .collect();
            match hits.as_slice() {
                [(id, _)] if f.role(id) => Some((*id).clone()),
                _ => None,
            }
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for x in list {
            let t = x["t"].as_str().unwrap_or("");
            let mut c: Content = x["c"].as_object().cloned().unwrap_or_default();
            if let Some(was) = x.get("roleWas") {
                let Some(role) = made_from(was) else {
                    continue;
                };
                c.insert("role".into(), json!(&*role));
            }
            let key = format!("{t}\n{}", Value::Object(c.clone()));
            if !seen.insert(key) {
                continue;
            }
            let p = probe(t, me, "", c.clone());
            if authority(&p, &*f) && guards(&p, &*f, &self.r.store.lim) {
                out.push(reapply_json(x["id"].as_str().unwrap_or(""), t, &c, None));
            }
        }
        out
    }

    /// Our own denies the current state doesn't count that we may still make at the heads: the
    /// same act, checked against the current state's authority and guards. One per act, newest
    /// first.
    pub fn reapply(&self, me: &str, exclude: &[Id]) -> Vec<Value> {
        let ix = &self.r.acl.ix;
        if ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return Vec::new();
        }
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let st = self.r.state();
        let f = st.facts(ix);
        let mut out = Vec::new();
        let mut acts: HashSet<String> = HashSet::new();
        let mut own: Vec<usize> = ix.by_author.get(me).map_or(EMPTY, Vec::as_slice).to_vec();
        own.sort_by(|x, y| y.cmp(x));
        for i in own {
            let e = &ix.ev[i];
            if !ix.is_d[i] || ix.is_self_d[i] || e.relay.is_some() || !fe.in_s(i) || fe.is_eff_i(i)
            {
                continue;
            }
            if exclude.contains(&e.dev) || fe.eq.tail[i] == 1 {
                continue;
            }
            let c = without(&e.c, &["seen"]);
            let act = without(&c, &["reason"]);
            let key = format!("{}\n{}", e.t, Value::Object(act));
            if !acts.insert(key) {
                continue;
            }
            let p = probe(&e.t, me, &e.dev, c.clone());
            if authority(&p, &*f) && guards(&p, &*f, &self.r.store.lim) {
                out.push(reapply_json(&ix.ids[i], &e.t, &c, None));
            }
        }
        out
    }

    /// Lost or stolen device: what device `dk` of `ik` did after its last trusted event, who
    /// joined through its invites from then on, and where a rotation that disowns them can sit.
    pub fn disown(&mut self, ik: &str, dk: &str, witnesses: &[Id], own: i64) -> Value {
        let none = json!({
            "seq": -1, "acts": [], "content": 0, "lose": [], "ap": null, "live": false, "devs": [],
            "seen": {},
        });
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return none;
        }
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let st = self.r.state();
        let ix = &self.r.acl.ix;
        let f = st.facts(ix).full();
        let known: Vec<Id> = witnesses
            .iter()
            .filter(|id| {
                self.r.admitted(id) && ix.at.get(*id).is_some_and(|&i| *ix.ev[i].dev != *dk)
            })
            .cloned()
            .collect();
        let (wb, _) = ix.closure(&known);
        let mut seq = own;
        for &i in ix.by_dev.get(dk).map_or(EMPTY, Vec::as_slice) {
            if (wb[i >> 5] >> (i & 31)) & 1 == 1 {
                seq = seq.max(ix.ev[i].seq);
            }
        }
        // Below its fork point known here: what forks we already saw is undone too.
        if let Some(&fp) = st.forks().borrow().f.get(dk) {
            seq = seq.min(fp - 1);
        }
        let held: Vec<Rc<crate::visibility::ContentEv>> = self
            .contents
            .values()
            .filter(|m| *m.dev == *dk)
            .cloned()
            .collect();
        let d: Vec<usize> = ix
            .by_dev
            .get(dk)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&i| ix.ev[i].seq > seq)
            .collect();
        let dset: HashSet<usize> = d.iter().copied().collect();
        let mut db = vec![0u32; (ix.n + 31) >> 5];
        for &i in &d {
            db[i >> 5] |= 1 << (i & 31);
        }
        let tainted = |i: usize| dset.contains(&i) || ix.meets_anc(i, &db);
        let ok = |i: usize| {
            if !fe.in_s(i) || tainted(i) || fe.eq.x[i] == 1 || fe.eq.tail[i] == 1 {
                return false;
            }
            let e = &ix.ev[i];
            f.mem.contains(&e.a) || Some(i) == ix.genesis || (&*e.t == "leave" && fe.is_eff_i(i))
        };
        let max = self.r.store.lim.ap as usize;
        let heads: Vec<Id> = self.heads(&ok).into_iter().take(max).collect();
        let ap = (!heads.is_empty()).then_some(heads);
        let at = match &ap {
            Some(ap) => ap.clone(),
            None => self.heads(&|i| fe.in_s(i)).into_iter().take(max).collect(),
        };
        let st_at = self.r.acl.state_of(&at, &self.r.store);
        let fa = st_at.facts(ix);
        let live = fa.dev_has(ik, dk);
        let mut seen = JsonMap::new();
        if let Some(ap) = &ap {
            let (bits, _) = ix.closure(ap);
            let in_c = |i: usize| (bits[i >> 5] >> (i & 31)) & 1 == 1;
            for &x in ix.intro_by.get(ik).map_or(EMPTY, Vec::as_slice) {
                if !in_c(x) {
                    continue;
                }
                for v in introduces(&ix.ev[x]) {
                    let mut m = -1;
                    for &i in ix.by_dev.get(&v).map_or(EMPTY, Vec::as_slice) {
                        if in_c(i) {
                            m = m.max(ix.ev[i].seq);
                        }
                    }
                    for c in self.contents.values() {
                        if c.dev == v
                            && c.ap
                                .iter()
                                .all(|p| !tainted(ix.at.get(p).copied().unwrap_or(0)))
                        {
                            m = m.max(c.seq);
                        }
                    }
                    seen.insert(v.to_string(), json!(if *v == *dk { seq.max(m) } else { m }));
                }
            }
            seen.insert(dk.to_string(), json!(seq));
        }
        let mut lose = Vec::new();
        for x in &f.mem {
            let mut j: Option<usize> = None;
            for &g in ix.mem_ev.get(x).map_or(EMPTY, Vec::as_slice) {
                if fe.in_s(g) && !fe.is_void_i(g) && j.is_none_or(|j| g > j) {
                    j = Some(g);
                }
            }
            let Some(j) = j.filter(|&j| &*ix.ev[j].t == "join") else {
                continue;
            };
            if let Some((add, code)) = crate::summary::invite_of(ix, &fe, x, j)
                && (dset.contains(&add) || code.is_some_and(|c| dset.contains(&c)))
            {
                lose.push(json!(&**x));
            }
        }
        let acts: Vec<Value> = d
            .iter()
            .map(|&i| {
                let e = &ix.ev[i];
                let mut a = json!({ "id": &*ix.ids[i], "t": &*e.t, "ts": e.ts });
                if let Some(to) = e.c.get("to").and_then(Value::as_str) {
                    a["to"] = json!(to);
                }
                if ends_timeout(&e.t, e.ts, &e.c) {
                    a["ends"] = json!(true);
                }
                a
            })
            .collect();
        let devs: Vec<Value> = fa
            .devs(ik)
            .map(|d| d.iter().map(|x| json!(&**x)).collect())
            .unwrap_or_default();
        json!({
            "seq": seq,
            "acts": acts,
            "content": held.iter().filter(|m| m.seq > seq).count(),
            "lose": lose,
            "ap": ap.map(|a| a.iter().map(|x| json!(&**x)).collect::<Vec<_>>()),
            "live": live,
            "devs": devs,
            "seen": seen,
        })
    }
}
