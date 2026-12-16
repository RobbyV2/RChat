//! Checkpoints in the room: the signer's pass, adoption, and the joiner's background
//! verification. While verifying, the room shows the adopted state and decides arrivals against
//! it; those verdicts are provisional: never stored as final or used to refuse a later event,
//! and each is decided again when verification ends.

use std::rc::Rc;

use rchat_p2p_proto::event1::refused_for;
use rchat_p2p_proto::event2::{claimed_id2, wire_checks};
use serde_json::{Value, json};

use crate::admit::{ContentHead, decide_content, past_of};
use crate::binding::{device_cert_ok, genesis_srv};
use crate::checkpoint::{
    CpForm, CpRefusal, FormParts, Transfer, check_transfer, form_of, front_digest, front_form,
    parse_transfer, recs_digest, restore_form, same_entry, sum_digest,
};
use crate::js::{self, Id};
use crate::reach::{Ix, Map, Set};
use crate::room::{AclRoom, Fresh, IMPL};
use crate::rules::{AclEv, known_rules};
use crate::summary::canonical_summary;
use crate::wire::acl_ev;

/// A verification under way.
pub struct CpRun {
    pub at: usize,
    /// ACL events admitted while verifying (decided again after the transfer), and content
    /// stored.
    pub prov_a: Vec<(Id, Value)>,
    pub prov_c: Set<Id>,
    /// `verifying`, `verified`, or `{mismatch: {signer, dev, first}}`.
    pub state: Value,
    pub t: Transfer,
    pub rules: i64,
    /// Each event's wire signature, as the transfer carries it.
    pub sigs: Map<Id, String>,
    pub ver: Box<AclRoom>,
}

fn ids_json(l: &[Id]) -> Value {
    Value::Array(l.iter().map(|x| json!(&**x)).collect())
}

/// The signer's pass as the page keeps it until it signs.
pub fn form_json(f: &CpForm) -> Value {
    let v: Value = serde_json::from_str(&f.json()).expect("form json");
    json!({
        "frontier": ids_json(&f.frontier),
        "count": f.count,
        "order": v[0],
        "ids": v[1],
        "recs": v[2],
        "packed": v[3],
        "front": v[4],
        "digests": { "recs": f.digests.recs, "front": f.digests.front, "hdrs": f.digests.hdrs },
    })
}

/// The signer's pass: none when the room can't sign one (headers held, unknown rules, nothing
/// held, a wire's signature not given).
pub fn signer_pass(room: &mut AclRoom, sigs: &Map<String, String>) -> Option<Value> {
    let ix = &room.r.acl.ix;
    if room.r.unknown_rules.is_some() || !room.r.acl.header_ids().is_empty() || ix.n == 0 {
        return None;
    }
    if !ix.ids[..ix.n].iter().all(|id| sigs.contains_key(&**id)) {
        return None;
    }
    let form = form_of(&room.r.acl, &room.r.store, &|id| sigs[id].clone());
    let sum = sum_digest(&canonical_summary(&room.fresh_summary()));
    Some(json!({ "form": form_json(&form), "sum": sum }))
}

/// The signing device's binding to the owner, proven by the owner's identity key itself: the
/// genesis bundle naming it, or a device_add the identity key certified.
fn bound_device(evs: &[Rc<AclEv>], srv: &str, signer: &str, dev: &str) -> bool {
    let g = &evs[0];
    let Some(gsrv) = genesis_srv(&g.c) else {
        return false;
    };
    let owners = g.c.get("owners").and_then(Value::as_array);
    let named = owners.into_iter().flatten().any(|o| {
        o.get("ik").and_then(Value::as_str) == Some(signer)
            && o.get("dk").and_then(Value::as_str) == Some(dev)
            && device_cert_ok(signer, &gsrv, signer, dev, "", o.get("dcert"))
    });
    named
        || evs.iter().any(|e| {
            &*e.t == "device_add"
                && &*e.a == signer
                && &*e.dev == dev
                && device_cert_ok(
                    signer,
                    srv,
                    signer,
                    dev,
                    e.iprev.as_deref().unwrap_or(""),
                    e.c.get("dcert"),
                )
        })
}

/// Positions by index of `ids` (sorted) over the index holding them.
fn positions_of(ix: &Ix, ids: &[Id]) -> Vec<usize> {
    let mut pos = vec![0; ix.n];
    for (p, id) in ids.iter().enumerate() {
        if let Some(&i) = ix.at.get(id) {
            pos[i] = p;
        }
    }
    pos
}

/// Restores a transfer's events and records into the room's empty replica, then checks the
/// restored state against the frontier state carried and the signing device's liveness.
fn adopt(room: &mut AclRoom, t: &Transfer) -> Result<(i64, Map<Id, String>), CpRefusal> {
    if !room.r.order.is_empty() || room.r.unknown_rules.is_some() || t.events.is_empty() {
        return Err(CpRefusal::Shape);
    }
    let Ok(g) = wire_checks(&t.events[0], None, None, false) else {
        return Err(CpRefusal::Srv);
    };
    if *g.id != *room.srv || t.events[0]["ev"]["t"] != json!("genesis") {
        return Err(CpRefusal::Srv);
    }
    let genesis = Rc::new(acl_ev(&g.id, &t.events[0]));
    let rules = genesis.c.get("rules").and_then(Value::as_i64);
    if !known_rules(rules) {
        return Err(CpRefusal::Shape);
    }
    let rules = rules.unwrap_or(0);
    let owners = genesis
        .c
        .get("owners")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(why) = check_transfer(t, &owners, &room.srv, IMPL, Some(rules)) {
        return Err(why);
    }
    let mut evs = vec![genesis];
    let mut sigs: Map<Id, String> = Map::default();
    let sig_of = |w: &Value| w["sig"].as_str().unwrap_or("").to_string();
    sigs.insert(js::id(&g.id), sig_of(&t.events[0]));
    let srv = room.srv.clone();
    for raw in &t.events[1..] {
        let Ok(v) = wire_checks(raw, Some(&srv), Some(&json!(rules)), false) else {
            return Err(CpRefusal::Records);
        };
        evs.push(Rc::new(acl_ev(&v.id, raw)));
        sigs.insert(js::id(&v.id), sig_of(raw));
    }
    let by_sig: Vec<String> = t
        .ids
        .iter()
        .map(|id| sigs.get(id).cloned().unwrap_or_default())
        .collect();
    if recs_digest(&t.ids, &by_sig, &t.recs, &t.packed) != t.cp.body.recs {
        return Err(CpRefusal::Records);
    }
    let (signer, dev) = (&t.cp.body.signer, &t.cp.body.dev);
    if !bound_device(&evs, &srv, signer, dev) {
        return Err(CpRefusal::Device);
    }
    let parts = FormParts {
        ids: &t.ids,
        recs: &t.recs,
        packed: &t.packed,
        front: &t.front,
    };
    if !restore_form(&mut room.r, &evs, &parts) {
        return Err(CpRefusal::Records);
    }
    let st = room.r.state();
    let pos = positions_of(&room.r.acl.ix, &t.ids);
    let (_, front) = front_form(&room.r.acl, &room.r.store, &pos);
    if front_digest(&front) != t.cp.body.front {
        return Err(CpRefusal::Front);
    }
    let f = st.facts(&room.r.acl.ix);
    let live = f.devs(signer).is_some_and(|d| d.contains(&**dev)) && !f.revoked(dev);
    if !live {
        return Err(CpRefusal::Device);
    }
    Ok((rules, sigs))
}

impl AclRoom {
    /// The signer's pass over the current state (`sigs`: each event's wire signature): none when
    /// this room can't sign one.
    pub fn checkpoint_form(&mut self, sigs: &Map<String, String>) -> Option<Value> {
        match self.cp_run.is_some() {
            true => None,
            false => signer_pass(self, sigs),
        }
    }

    /// Adopts a checkpoint's transfer into this empty room: its state shows at once, marked
    /// verifying, until `verify_step` has admitted every event again.
    pub fn adopt_checkpoint(&mut self, x: &Value) -> Option<CpRefusal> {
        let Some(t) = parse_transfer(x) else {
            return Some(CpRefusal::Shape);
        };
        match adopt(self, &t) {
            Err(why) => {
                self.reset();
                Some(why)
            }
            Ok((rules, sigs)) => {
                let ver = Box::new(AclRoom::new(&self.srv, self.opts.clone()));
                self.cp_run = Some(Box::new(CpRun {
                    at: 0,
                    prov_a: Vec::new(),
                    prov_c: Set::default(),
                    state: json!("verifying"),
                    t,
                    rules,
                    sigs,
                    ver,
                }));
                self.cp_end = None;
                self.changed();
                None
            }
        }
    }

    /// Up to `budget` more events of the adopted checkpoint admitted again; at the end the
    /// verified replica replaces the adopted one, with what to store and what it doesn't keep.
    pub fn verify_step(&mut self, now: f64, budget: usize) -> Option<Value> {
        let run = self.cp_run.as_mut()?;
        let v = step(run, budget)?;
        run.state = v.clone();
        let mut run = self.cp_run.take().expect("a run");
        let refused = settle(&mut run, &self.contents, now);
        let ver = *run.ver;
        let gone = refused.1;
        self.r = ver.r;
        self.rejected = ver.rejected;
        self.unknown_count = ver.unknown_count;
        self.cv = None;
        self.sum_memo = None;
        self.stab.clear();
        self.stab_at = -1;
        for id in &gone {
            self.contents.shift_remove(id);
        }
        let devs: Vec<Id> = self.r.acl.ix.by_dev.keys().cloned().collect();
        self.dirty.extend(devs);
        self.cp_end = Some(v.clone());
        self.changed();
        let ix = &self.r.acl.ix;
        let fresh: Vec<Value> = (0..ix.n)
            .map(|i| {
                let id = ix.ids[i].clone();
                Fresh {
                    rec: self.pack(&ix.ev[i], &self.r.rec(&id)),
                    id,
                    aseq: i,
                }
                .json()
            })
            .collect();
        Some(json!({ "state": v, "fresh": fresh, "refused": ids_json(&refused.0) }))
    }
}

fn lie(t: &Transfer, first: &str) -> Value {
    json!({ "mismatch": { "signer": &*t.cp.body.signer, "dev": &*t.cp.body.dev, "first": first } })
}

/// The first position whose record or packed state differs.
fn first_diff(t: &Transfer, f: &CpForm) -> String {
    for p in 0..t.ids.len() {
        let differs = f.ids.get(p) != Some(&t.ids[p])
            || !same_entry(&f.recs[p], &f.packed[p], &t.recs[p], &t.packed[p]);
        if differs {
            return t.ids[p].to_string();
        }
    }
    String::new()
}

/// Admits up to `budget` more of the transfer's events in the verifying room, each checked
/// whole (signature included). None while more remain; at the end, what verification decided.
fn step(run: &mut CpRun, budget: usize) -> Option<Value> {
    let srv = run.t.cp.body.srv.clone();
    let end = run.t.events.len().min(run.at + budget);
    while run.at < end {
        let raw = &run.t.events[run.at];
        let checked = match run.at {
            0 => wire_checks(raw, None, None, true),
            _ => wire_checks(raw, Some(&srv), Some(&json!(run.rules)), true),
        };
        let Ok(v) = checked else {
            return Some(lie(&run.t, &claimed_id2(raw).unwrap_or_default()));
        };
        let out = run.ver.receive_acl(&v.id, raw, f64::INFINITY);
        if out.s() != 'A' {
            return Some(lie(&run.t, &v.id));
        }
        run.at += 1;
    }
    if run.at < run.t.events.len() {
        return None;
    }
    let sigs = &run.sigs;
    let form = form_of(&run.ver.r.acl, &run.ver.r.store, &|id| {
        sigs.get(id).cloned().unwrap_or_default()
    });
    let sum = sum_digest(&canonical_summary(&run.ver.fresh_summary()));
    let b = &run.t.cp.body;
    if form.digests.recs == b.recs && form.digests.front == b.front && sum == b.sum {
        return Some(json!("verified"));
    }
    Some(lie(&run.t, &first_diff(&run.t, &form)))
}

/// After verification: the verifying room decides again what arrived meanwhile; content stored
/// while verifying is decided again against it. The refused, and the content that goes.
fn settle(
    run: &mut CpRun,
    contents: &Map<Id, Rc<crate::visibility::ContentEv>>,
    now: f64,
) -> (Vec<Id>, Vec<Id>) {
    let mut refused: Vec<Id> = Vec::new();
    if run.state.is_object() {
        refused.extend(
            run.t
                .ids
                .iter()
                .filter(|id| !run.ver.r.admitted(id))
                .cloned(),
        );
    }
    for (id, w) in std::mem::take(&mut run.prov_a) {
        let out = run.ver.receive_acl(&id, &w, now);
        if out.s() != 'A' {
            refused.push(id);
        }
    }
    let r = &run.ver.r;
    let ix = &r.acl.ix;
    let mut gone: Vec<Id> = Vec::new();
    for id in &run.prov_c {
        let Some(m) = contents.get(id) else {
            continue;
        };
        let ok = m.ap.iter().all(|p| r.indexed(p)) && {
            let head = ContentHead {
                id: m.id.clone(),
                t: m.t.clone(),
                a: m.a.clone(),
                dev: m.dev.clone(),
                seq: m.seq,
                ap: m.ap.clone(),
                ts: m.ts,
                c: m.c.clone(),
                ikh: m.ikh.clone(),
            };
            decide_content(
                &head,
                &past_of(ix, &m.ap),
                &r.acl.content_state_of(&m.ap, &r.store),
            )
            .is_ok()
        };
        if !ok {
            gone.push(id.clone());
        }
    }
    refused.extend(gone.iter().cloned());
    (refused, gone)
}

/// A refusal of a wire check, as the page reads it.
pub fn wire_refusal(why: &str, id: Option<&str>) -> Value {
    refused_for(why, id)
}
