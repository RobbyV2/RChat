//! Admission: a pure function of an event and its causal past. `AclReplica::receive` decides
//! receipt without the wire checks (signatures, sizes) and the local hold, which the caller does.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rchat_p2p_proto::acl_content::acl_content_ok;
use rchat_p2p_proto::bytes::bytes_of;
use rchat_p2p_proto::event2::{CHANNEL_CONTENT, SEAL, TIMEOUT_CONTENT};
use rchat_p2p_proto::keys::{is_key_id, key_digest};
use serde_json::Value;

use crate::binding::{device_cert_ok, genesis_srv};
use crate::cache::AclState;
use crate::equivocation::{Header, evidence_pair, fi_of, seen_of};
use crate::facts::Facts;
use crate::js::{self, Content, Fields, Id};
use crate::limits::{AGREED, Agreed, EvalLimits};
use crate::reach::{EMPTY, Ix, Map};
use crate::rules::{
    AclEv, Cls, Ctx, MODBITS, RULES_NEXT, Rank, Rec, SERVER, admissible, can_send, classify,
    content_lack, id_op, introduces, known_rules, owners_of, perms_q, poster, quantum_rules, rank,
    relayed, rich_message, rules_of, text_only_channel, top,
};
use crate::state::{EvalResult, State, empty_result};

/// A receipt outcome. `U`: the server's genesis has a rules version this client doesn't know:
/// stored, no strike, shown read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    A,
    R(String),
    P(Vec<Id>),
    M(String),
    U(i64),
}

impl Verdict {
    /// The verdict as the traces write it.
    pub fn key(&self) -> String {
        match self {
            Verdict::A => "A".into(),
            Verdict::R(why) => format!("R:{why}"),
            Verdict::M(why) => format!("M:{why}"),
            Verdict::P(_) => "P".into(),
            Verdict::U(_) => "U".into(),
        }
    }
}

/// B(e) over an index: the closure of e's parents.
pub struct Past<'a> {
    pub ix: &'a Ix,
    pub bits: Vec<u32>,
}

pub fn past_of<'a>(ix: &'a Ix, ap: &[Id]) -> Past<'a> {
    Past {
        ix,
        bits: ix.closure(ap).0,
    }
}

fn in_b(b: &Past, i: usize) -> bool {
    i < b.ix.n && (b.bits[i >> 5] >> (i & 31)) & 1 == 1
}

fn in_b_id(b: &Past, id: &str) -> bool {
    b.ix.at.get(id).is_some_and(|&i| in_b(b, i))
}

fn in_past(b: &Past, l: Option<&Vec<usize>>) -> Vec<usize> {
    l.map_or(EMPTY, Vec::as_slice)
        .iter()
        .copied()
        .filter(|&i| in_b(b, i))
        .collect()
}

/// A1 device binding, a pure function of the event and its causal past (B(e), St(e); none for a
/// genesis): an event whose device isn't bound to its poster is refused.
pub type Binds = dyn Fn(&AclEv, Option<&Past>, Option<&State>) -> bool;

/// The primary key of a's current epoch in B: the `pcert` of the epoch's rotation when it names a
/// key, else the identity key.
fn primary_of(a: &str, b: &Past) -> Id {
    let ix = b.ix;
    let rots = in_past(b, ix.rot_by.get(a));
    let max_rot: Vec<usize> = rots
        .iter()
        .copied()
        .filter(|&r| !rots.iter().any(|&r2| r2 != r && ix.has(r2, r)))
        .collect();
    if max_rot.len() == 1
        && let Some(pc) = ix.ev[max_rot[0]].c.get("pcert")
        && is_key_id(pc)
    {
        return js::id(pc.as_str().expect("a key id is text"));
    }
    js::id(a)
}

/// Rules 6: the digests of identity `a`'s hybrid key an event pins: a genesis owner entry's
/// `ikd`, and an introduction's own key (an introducing join or a device_add).
fn pins_in(x: &AclEv, a: &str) -> Vec<Option<String>> {
    if &*x.t == "genesis" {
        return x
            .c
            .get("owners")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|o| o.get("ik").and_then(Value::as_str) == Some(a))
            .map(|o| o.get("ikd").and_then(Value::as_str).map(str::to_string))
            .collect();
    }
    let intro = &*x.t == "device_add"
        || (&*x.t == "join"
            && x.c
                .get("idb")
                .and_then(|i| i.get("ik"))
                .and_then(Value::as_str)
                == Some(a));
    match (intro && &*x.a == a, &x.ikh) {
        (true, Some(k)) => vec![key_digest(k)],
        _ => Vec::new(),
    }
}

/// Whether the digest of `ikh` is every pin of identity `by` in B (and `own`'s, when it pins),
/// with one pin at least.
fn key_pinned(by: &str, ikh: Option<&str>, b: Option<&Past>, own: Option<&AclEv>) -> bool {
    let Some(ikh) = ikh else { return false };
    let mine = key_digest(ikh);
    let mut pinning: Vec<Rc<AclEv>> = Vec::new();
    let own_pins = own.map(|e| pins_in(e, by)).unwrap_or_default();
    if let Some(b) = b {
        if let Some(g) = b.ix.genesis
            && in_b(b, g)
        {
            pinning.push(b.ix.ev[g].clone());
        }
        for i in in_past(b, b.ix.by_author.get(by)) {
            if matches!(&*b.ix.ev[i].t, "join" | "device_add") {
                pinning.push(b.ix.ev[i].clone());
            }
        }
    }
    let mut pinned = false;
    for d in own_pins
        .into_iter()
        .chain(pinning.iter().flat_map(|x| pins_in(x, by)))
    {
        if d.is_none() || d != mine {
            return false;
        }
        pinned = true;
    }
    pinned
}

/// Rules 6: an event's identity signature is under `ikh`, whose digest must be every pin of its
/// poster in B(e) and the event's own when it introduces a device.
fn identity_key_binds(e: &AclEv, b: Option<&Past>) -> bool {
    let by = e.relay.as_deref().unwrap_or(&e.a);
    key_pinned(by, e.ikh.as_deref(), b, Some(e))
}

fn record_keys_pinned(e: &AclEv, b: &Past) -> bool {
    if &*e.t == "device_revoke" && relayed(e) {
        return key_pinned(&e.a, e.c.s("rkh"), Some(b), None);
    }
    if &*e.t != "upgrade" {
        return true;
    }
    match e.c.get("sigs") {
        Some(Value::Object(sigs)) => sigs.iter().all(|(o, sg)| {
            sg.is_object() && key_pinned(o, sg.get("k").and_then(Value::as_str), Some(b), None)
        }),
        _ => true,
    }
}

/// A1 for introductions: every genesis owner's bundle verifies to its identity over the digest
/// of the genesis content, and the author's names the posting device; an introducing join's `idb`
/// and a device_add's `dcert` certify the posting device for the author, signed by its primary
/// over the server and the event's identity-chain position. Every other event's device must be
/// live for its poster in St(e).
pub fn cert_binds(e: &AclEv, b: Option<&Past>, s: Option<&State>) -> bool {
    let c = &*e.c;
    let rules = match &*e.t {
        "genesis" => c.i("rules"),
        _ => b.and_then(|b| b.ix.genesis.and_then(|g| b.ix.ev[g].c.i("rules"))),
    };
    if quantum_rules(rules) && &*e.t != "genesis" && !identity_key_binds(e, b) {
        return false;
    }
    if &*e.t == "genesis" {
        let owners: Vec<&Value> = c
            .get("owners")
            .and_then(Value::as_array)
            .map(|l| l.iter().collect())
            .unwrap_or_default();
        let Some(srv) = genesis_srv(c) else {
            return false;
        };
        let s = |o: &Value, k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
        return owners
            .iter()
            .any(|o| s(o, "ik").as_deref() == Some(&e.a) && s(o, "dk").as_deref() == Some(&e.dev))
            && owners.iter().all(|o| {
                let (Some(ik), Some(dk)) = (s(o, "ik"), s(o, "dk")) else {
                    return false;
                };
                device_cert_ok(&ik, &srv, &ik, &dk, "", o.get("dcert"))
                    && (!quantum_rules(rules)
                        || o.get("ikd")
                            .and_then(Value::as_str)
                            .is_some_and(|d| bytes_of::<32>(d).is_some()))
            });
    }
    let intro = &*e.t == "device_add"
        || (&*e.t == "join"
            && s.is_some_and(|s| b.is_some_and(|b| id_op(e, Some(&*s.facts(b.ix))))));
    if !intro {
        return true;
    }
    let Some(b) = b else { return false };
    let Some(g) = b.ix.genesis.filter(|&g| in_b(b, g)) else {
        return false;
    };
    let cert = match &*e.t {
        "join" => c
            .get("idb")
            .filter(|i| i.get("ik").and_then(Value::as_str) == Some(&e.a))
            .and_then(|i| i.get("dcert")),
        _ => c.get("dcert"),
    };
    let srv = &b.ix.ids[g];
    device_cert_ok(
        &primary_of(&e.a, b),
        srv,
        &e.a,
        &e.dev,
        e.iprev.as_deref().unwrap_or(""),
        cert,
    )
}

/// The identity-chain position for a new identity op of `a` with causal past B.
pub struct Head {
    pub iprev: Option<Id>,
    pub depth: i64,
    pub epoch: Id,
    pub refused: Option<&'static str>,
}

pub fn identity_head(a: &str, b: &Past, rotation: bool, fi: Option<&Map<Id, i64>>) -> Head {
    let ix = b.ix;
    let mine: Vec<usize> = in_past(b, ix.by_author.get(a))
        .into_iter()
        .filter(|&i| ix.rec[i].depth >= 0)
        .collect();
    let depth_of = |i: usize| ix.rec[i].depth;
    let deepest = |l: &[usize]| {
        let mut li: Option<usize> = None;
        for &i in l {
            match li {
                None => li = Some(i),
                Some(c) => {
                    if depth_of(i) > depth_of(c)
                        || (depth_of(i) == depth_of(c) && js::lt(&ix.ids[i], &ix.ids[c]))
                    {
                        li = Some(i);
                    }
                }
            }
        }
        li
    };
    let at = |li: Option<usize>, epoch: Id| match li {
        None => Head {
            iprev: None,
            depth: 0,
            epoch,
            refused: None,
        },
        Some(li) => Head {
            iprev: Some(ix.ids[li].clone()),
            depth: depth_of(li) + 1,
            epoch,
            refused: None,
        },
    };
    if rotation {
        return at(deepest(&mine), js::blank());
    }
    let rots: Vec<usize> = mine
        .iter()
        .copied()
        .filter(|&i| &*ix.ev[i].t == "primary_rotate")
        .collect();
    let max_rot: Vec<usize> = rots
        .iter()
        .copied()
        .filter(|&r| !rots.iter().any(|&r2| r2 != r && ix.has(r2, r)))
        .collect();
    let refused = |epoch: Id| Head {
        iprev: None,
        depth: -1,
        epoch,
        refused: Some("identity-forked"),
    };
    if max_rot.len() > 1 {
        return refused(js::blank());
    }
    let epoch = max_rot
        .first()
        .map_or_else(js::blank, |&r| ix.ids[r].clone());
    if fi.is_some_and(|fi| fi_of(fi, a, &epoch) < i64::MAX) {
        return refused(epoch);
    }
    let in_epoch: Vec<usize> = match max_rot.first() {
        Some(&r) => mine
            .iter()
            .copied()
            .filter(|&i| i == r || ix.has(i, r))
            .collect(),
        None => mine,
    };
    at(deepest(&in_epoch), epoch)
}

/// T is known in B: B holds a join by T or an add naming T.
fn known(t: &str, b: &Past) -> bool {
    !in_past(b, b.ix.join_ev.get(t)).is_empty() || !in_past(b, b.ix.add_ev.get(t)).is_empty()
}

/// W3 charges the denies that remove nothing from a member or invitee.
pub fn charged_deny(e: &AclEv, b: &Past) -> bool {
    (&*e.t == "ban" && !known(e.c.s("to").unwrap_or(""), b))
        || matches!(&*e.t, "role_move" | "timeout")
}

fn exempt_of(e: &AclEv, cls: Cls, b: &Past) -> bool {
    (cls == Cls::D && !charged_deny(e, b)) || &*e.t == "upgrade"
}

/// Events the W3(b) total counts: every ACL event except leave, device_revoke, primary_rotate,
/// upgrade (and genesis); a relayed revocation counts on its relayer's device chain.
pub fn tot_counted(t: &str) -> bool {
    !matches!(
        t,
        "leave" | "device_revoke" | "primary_rotate" | "upgrade" | "genesis"
    )
}

fn w3b_counted(e: &AclEv) -> bool {
    tot_counted(&e.t) || relayed(e)
}

/// The primary certificate of a's current epoch in B, and whether the epoch is split or forked.
fn epoch_state(a: &str, b: &Past, fi: &Map<Id, i64>) -> (String, bool) {
    let ix = b.ix;
    let rots = in_past(b, ix.rot_by.get(a));
    let max_rot: Vec<usize> = rots
        .iter()
        .copied()
        .filter(|&r| !rots.iter().any(|&r2| r2 != r && ix.has(r2, r)))
        .collect();
    if max_rot.len() > 1 {
        return (String::new(), true);
    }
    let ep = max_rot
        .first()
        .map_or_else(js::blank, |&r| ix.ids[r].clone());
    let pcert = match max_rot.first() {
        Some(&r) => js_string(ix.ev[r].c.get("pcert")),
        None => String::new(),
    };
    (pcert, fi_of(fi, a, &ep) < i64::MAX)
}

/// JavaScript's `String(x ?? '')`.
fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), js::num),
        Some(Value::Array(_)) | Some(Value::Object(_)) => "[object]".into(),
    }
}

fn seen_at(e: &AclEv, v: &str) -> Option<f64> {
    match e.c.get("seen") {
        Some(Value::Object(s)) => s.get(v).and_then(Value::as_f64),
        _ => None,
    }
}

fn unacknowledged(ix: &Ix, heads: &[Id], x: &str) -> Vec<Id> {
    let mut ap: Vec<Id> = Vec::new();
    for h in heads {
        if !ap.contains(h) {
            ap.push(h.clone());
        }
    }
    let mut pool_of: Map<Id, HashSet<Id>> = Map::default();
    for p in &ap {
        let pi = ix.at[p];
        if &**poster(&ix.ev[pi]) == x {
            pool_of.insert(
                p.clone(),
                ix.rec[pi].pool.iter().flatten().cloned().collect(),
            );
        }
    }
    // The candidates in the order the pools list them.
    let mut ordered: Vec<Id> = Vec::new();
    for p in &ap {
        if pool_of.contains_key(p) {
            let pi = ix.at[p];
            for x in ix.rec[pi].pool.iter().flatten() {
                if !ordered.contains(x) {
                    ordered.push(x.clone());
                }
            }
        }
    }
    ordered
        .into_iter()
        .filter(|xid| {
            ap.iter().all(|p| {
                let xi = ix.at.get(xid).copied();
                let pi = ix.at[p];
                if p != xid && !xi.is_some_and(|xi| ix.has(pi, xi)) {
                    return true;
                }
                pool_of.get(p).is_some_and(|pl| pl.contains(xid))
            })
        })
        .collect()
}

pub fn acl_remaining(ix: &Ix, heads: &[Id], author: &str, device: &str) -> i64 {
    let mut remaining = ix.lim.tot_u;
    for id in unacknowledged(ix, heads, author) {
        if let Some(&i) = ix.at.get(&id)
            && &*ix.ev[i].dev == device
            && w3b_counted(&ix.ev[i])
        {
            remaining -= 1;
        }
    }
    remaining.max(0)
}

pub fn decide(e: &AclEv, b: &Past, s: &EvalResult, binds: &Binds) -> Result<Rec, String> {
    let ix = b.ix;
    let l = ix.lim;
    let facts = s.facts(ix);
    let f: &dyn Facts = &*facts;
    let forks = s.forks();
    let forks = forks.borrow();
    let refuse = |why: &str| Err(why.to_string());
    // at most `ap` (10) ACL parents
    if e.ap.len() as i64 > l.ap {
        return refuse("ap");
    }
    if !binds(e, Some(b), Some(s)) {
        return refuse("dev");
    }
    // A1 device, device chain, identity chain
    if forks.f.get(&e.dev).is_some_and(|&x| x < i64::MAX) {
        return refuse("forked");
    }
    let mut own = in_past(b, ix.by_dev.get(&e.dev));
    own.sort_by_key(|&x| ix.ev[x].seq);
    let last = own.last().copied();
    let last_id = last.map_or("", |l| &*ix.ids[l]);
    if e.aprev.as_deref().unwrap_or("") != last_id {
        return refuse("aprev");
    }
    if last.is_some_and(|l| e.seq <= ix.ev[l].seq) {
        return refuse("seq");
    }
    let mut depth = -1;
    let mut epoch = js::blank();
    if id_op(e, Some(f)) {
        let h = identity_head(&e.a, b, &*e.t == "primary_rotate", Some(&forks.fi));
        if let Some(why) = h.refused {
            return refuse(why);
        }
        if e.iprev.as_deref().unwrap_or("") != h.iprev.as_deref().unwrap_or("") {
            return refuse("iprev");
        }
        depth = h.depth;
        epoch = match &*e.t == "primary_rotate" {
            true => e.id.clone(),
            false => h.epoch,
        };
    } else if e.iprev.as_ref().is_some_and(|p| !p.is_empty()) {
        return refuse("iprev");
    }
    let max_seq_in = |dev: &str| {
        in_past(b, ix.by_dev.get(dev))
            .iter()
            .map(|&i| ix.ev[i].seq)
            .max()
            .unwrap_or(-1)
    };
    if &*e.t == "device_revoke" {
        let seen_ok =
            e.c.get("seen")
                .and_then(Value::as_f64)
                .is_some_and(|s| s >= max_seq_in(e.c.s("dk").unwrap_or("")) as f64);
        if !seen_ok {
            return refuse("seen");
        }
    }
    if &*e.t == "primary_rotate" {
        let keep: HashSet<Id> = introduces(e).into_iter().collect();
        let mut dropped: Vec<Id> = Vec::new();
        for x in in_past(b, ix.intro_by.get(&e.a)) {
            for v in introduces(&ix.ev[x]) {
                if !keep.contains(&v) && !dropped.contains(&v) {
                    dropped.push(v);
                }
            }
        }
        for v in dropped {
            if seen_of(e, &v) < max_seq_in(&v) {
                return refuse("seen");
            }
        }
    }
    // the remover's watermark covers the target's live devices
    let to = e.c.s("to");
    let seen_target: Option<&str> = match &*e.t {
        "kick" | "ban" => to,
        "revoke" if to != Some(&e.a) => to,
        "leave" | "revoke" => Some(&e.a),
        _ => None,
    };
    if let Some(t) = seen_target {
        let required = t != &*e.a;
        for v in f
            .devs(t)
            .iter()
            .flat_map(|d| d.iter().cloned().collect::<Vec<_>>())
        {
            match seen_at(e, &v) {
                None if required => return refuse("seen"),
                Some(s) if s < max_seq_in(&v) as f64 => return refuse("seen"),
                _ => {}
            }
        }
    }
    if &*e.t == "proof" && !proof_ok(e, b, s, f) {
        return refuse("proof");
    }
    // Rules 6: a relayed revocation is under the key the room pinned for its identity, and an
    // upgrade's countersignatures under the other genesis owners' pinned keys.
    if quantum_rules(f.rules()) && !record_keys_pinned(e, b) {
        return refuse("auth");
    }
    // A2 timestamps: a causal lower bound only
    for p in &e.ap {
        if e.ts < ix.ev[ix.at[p]].ts {
            return refuse("ts");
        }
    }
    // A relay of a record whose revocation B(e) already holds is a duplicate.
    let relay = relayed(e);
    if relay
        && in_past(b, ix.dev_rev_ev.get(e.c.s("dk").unwrap_or("")))
            .iter()
            .any(|&x| ix.ev[x].a == e.a && ix.ev[x].c.get("seen") == e.c.get("seen"))
    {
        return refuse("dup");
    }
    // A3 authority and guards
    if !admissible(e, f, &l) {
        return refuse("auth");
    }
    let (cls, self_d) = classify(e, f);
    let a = poster(e).clone();
    let exempt = !relay && exempt_of(e, cls, b);
    let owner = f.owner(&a);
    let mut pool: Vec<Id> = unacknowledged(ix, &e.ap, &a);
    pool.push(e.id.clone());
    pool.sort_by(|x, y| js::cmp(x, y));
    let unacked: HashSet<Id> = pool.iter().filter(|x| **x != e.id).cloned().collect();
    let unacked_idx: Vec<usize> = pool
        .iter()
        .filter(|x| **x != e.id)
        .map(|x| ix.at[x])
        .collect();
    // A4 deterministic windows
    if !exempt {
        let cap = match perms_q(f, &a) & MODBITS != 0 {
            true => l.w3mod,
            false => l.w3,
        };
        let n = own
            .iter()
            .filter(|&&x| !ix.rec[x].exempt && ix.ev[x].ts > e.ts - l.win)
            .count() as i64;
        if n + 1 > cap {
            return refuse("W3");
        }
    }
    if w3b_counted(e) {
        let mine: Vec<usize> = own
            .iter()
            .copied()
            .filter(|&x| w3b_counted(&ix.ev[x]))
            .collect();
        if mine.len() as i64 + 1 > l.tot_u {
            let un = mine
                .iter()
                .filter(|&&x| unacked.contains(&ix.ids[x]))
                .count() as i64;
            if un + 1 > l.tot_u {
                return refuse("W3b");
            }
        }
    }
    // W3(e) vouched invites: a non-owner's join needs a live add for it that an owner posted, or
    // that an ACL event in B(e) of a third identity has in its past
    if &*e.t == "join" && !owner {
        let inv = f.invited(&e.a);
        let vouched = inv
            .iter()
            .flat_map(|l| l.iter())
            .any(|g| f.owner(&g.a) || third_ack(ix.at[&g.id], &g.a, &e.a, b));
        if !vouched {
            return refuse("W3e");
        }
    }
    // W3(c) identity churn: device_adds of the identity within a day in any epoch, rotations
    // within a day
    let in_day = |t: &str| {
        in_past(b, ix.by_author.get(&e.a))
            .iter()
            .filter(|&&i| &*ix.ev[i].t == t && ix.ev[i].ts > e.ts - l.day)
            .count() as i64
    };
    if &*e.t == "device_add" && in_day("device_add") + 1 > l.id_cap {
        return refuse("W3c");
    }
    if &*e.t == "primary_rotate" && in_day("primary_rotate") + 1 > l.rot_cap {
        return refuse("W3c");
    }
    // W3(c) rotation total (non-owners): unacknowledged rotations
    if &*e.t == "primary_rotate" && !owner {
        let n = unacked_idx
            .iter()
            .filter(|&&i| ix.ev[i].a == e.a && &*ix.ev[i].t == "primary_rotate")
            .count() as i64;
        if n + 1 > l.rot_tot {
            return refuse("W3c");
        }
    }
    // W3(d) fresh introductions (non-owners): unacknowledged device_adds
    if &*e.t == "device_add" && !owner {
        let n = unacked_idx
            .iter()
            .filter(|&&i| ix.ev[i].a == e.a && &*ix.ev[i].t == "device_add")
            .count() as i64;
        if n + 1 > l.fresh_cap {
            return refuse("W3d");
        }
    }
    // W3(f) no pinning (non-owners): no unacknowledged evidence pair of the poster's own (its
    // relays included) in B(e), outside the past of its rotations; a rotation may see one pair per
    // key
    if !owner {
        let rots_b = in_past(b, ix.rot_by.get(&a));
        let mine_u: Vec<usize> = unacked_idx
            .iter()
            .copied()
            .filter(|&i| *poster(&ix.ev[i]) == a && !rots_b.iter().any(|&r| ix.has(r, i)))
            .collect();
        let mut seen_k: HashMap<String, i64> = HashMap::new();
        let rot_prev_u: HashSet<String> = mine_u
            .iter()
            .filter(|&&i| &*ix.ev[i].t == "primary_rotate")
            .map(|&i| ix.ev[i].iprev.as_deref().unwrap_or("").to_string())
            .collect();
        let lim = if &*e.t == "primary_rotate" { 2 } else { 1 };
        for &i in &mine_u {
            let x = &ix.ev[i];
            let r = &ix.rec[i];
            let iprev = x.iprev.as_deref().unwrap_or("");
            let mut keys = vec![
                format!("{}|s{}", x.dev, x.seq),
                format!("{}|a{}", x.dev, x.aprev.as_deref().unwrap_or("")),
            ];
            if r.depth >= 0 && &*x.t != "genesis" {
                if &*x.t == "primary_rotate" {
                    keys.push(format!("rot|{}", x.a));
                    keys.push(format!("race|{iprev}"));
                } else {
                    keys.push(format!("id|{}|{iprev}", r.epoch));
                    if rot_prev_u.contains(iprev) {
                        keys.push(format!("race|{iprev}"));
                    }
                }
            }
            for k in keys {
                let n = seen_k.get(&k).copied().unwrap_or(0) + 1;
                if n > lim {
                    return refuse("W3f");
                }
                seen_k.insert(k, n);
            }
        }
    }
    // W6 for primary_rotate: a rotation must change a fact
    if &*e.t == "primary_rotate" {
        let live: Vec<Id> = f
            .devs(&e.a)
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default();
        let keep_r: HashSet<Id> = introduces(e).into_iter().collect();
        let (pcert, split) = epoch_state(&e.a, b, &forks.fi);
        let changes = live.iter().any(|v| !keep_r.contains(v))
            || !live.contains(&e.dev)
            || js_string(e.c.get("pcert")) != pcert
            || split;
        if !changes {
            return refuse("W6");
        }
    }
    // W5 live-state caps
    if &*e.t == "role_create" && f.full().roles.len() as i64 + 1 > l.roles {
        return refuse("W5");
    }
    if &*e.t == "add" {
        let full = f.full();
        let n = full
            .pending
            .values()
            .flat_map(|ps| ps.iter())
            .filter(|p| p.dev == e.dev)
            .count() as i64;
        if n + 1 > l.pending_per_dev {
            return refuse("W5");
        }
    }
    if &*e.t == "code" {
        let full = f.full();
        let n = full.codes.values().filter(|cd| cd.dev == e.dev).count() as i64;
        let cap = match perms_q(f, &e.a) & SERVER != 0 {
            true => l.codes_per_dev_server,
            false => l.codes_per_dev,
        };
        if n + 1 > cap {
            return refuse("W5");
        }
    }
    if !owner && pool.len() as i64 > l.pool_u {
        return refuse("W3g");
    }
    Ok(Rec {
        k: rank(f, &e.a),
        cls,
        self_d,
        exempt,
        depth,
        epoch,
        local: s.clone().into(),
        pool: Some(pool),
    })
}

/// Some event in B of an identity other than `a1` and `a2` has g in its past.
fn third_ack(g: usize, a1: &str, a2: &str, b: &Past) -> bool {
    let ix = b.ix;
    let mut seen: HashSet<usize> = HashSet::new();
    let mut st = vec![g];
    while let Some(y) = st.pop() {
        for &z in &ix.kids[y] {
            if seen.contains(&z) || !in_b(b, z) {
                continue;
            }
            seen.insert(z);
            let zp = poster(&ix.ev[z]);
            if &**zp != a1 && &**zp != a2 {
                return true;
            }
            st.push(z);
        }
    }
    false
}

/// A proof's headers: an evidence pair against one device that lowers F(v) below an admitted ACL
/// event of v in B(e). The headers are trusted here: the wire layer verified both signatures.
fn proof_ok(e: &AclEv, b: &Past, s: &State, f: &dyn Facts) -> bool {
    let (Some(x), Some(y)) = (e.c.get("x"), e.c.get("y")) else {
        return false;
    };
    let ix = b.ix;
    fn txt<'v>(h: &'v Value, k: &str) -> Option<&'v str> {
        h.get(k).and_then(Value::as_str)
    }
    // Rules 6: each side is its identity's, under the key the room pinned for it.
    if quantum_rules(f.rules())
        && ![x, y]
            .iter()
            .all(|h| txt(h, "a").is_some_and(|a| key_pinned(a, txt(h, "ikh"), Some(b), None)))
    {
        return false;
    }
    let seq = |h: &Value| h.get("seq").and_then(rchat_p2p_proto::canonical::int_of);
    let (Some(dev), Some(xs), Some(ys), Some(xid), Some(yid)) =
        (txt(x, "dev"), seq(x), seq(y), txt(x, "id"), txt(y, "id"))
    else {
        return false;
    };
    if txt(y, "dev") != Some(dev) || xid == yid {
        return false;
    }
    let header = |h: &Value, sq: i64| Header {
        dev: js::id(txt(h, "dev").unwrap_or("")),
        seq: sq,
        aprev: txt(h, "aprev").map(js::id),
    };
    let (xl, yl) = (txt(x, "L"), txt(y, "L"));
    let pair = match (xl, yl) {
        (Some("a"), Some("a")) => evidence_pair(&header(x, xs), &header(y, ys)),
        (Some("c"), Some("c")) => {
            xs == ys || txt(x, "cprev").unwrap_or("") == txt(y, "cprev").unwrap_or("")
        }
        _ => {
            let (a, c, a_seq, c_seq) = match xl == Some("a") {
                true => (x, y, xs, ys),
                false => (y, x, ys, xs),
            };
            if c_seq == a_seq {
                true
            } else if let Some(cap) = c.get("ap").and_then(Value::as_array)
                && c_seq > a_seq
                && cap
                    .iter()
                    .all(|p| p.as_str().is_some_and(|p| in_b_id(b, p)))
            {
                let aid = txt(a, "id").unwrap_or("");
                match ix.at.get(aid) {
                    None => true,
                    Some(&ai) => !cap
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|p| p == aid || ix.has(ix.at[p], ai)),
                }
            } else {
                false
            }
        }
    };
    if !pair {
        return false;
    }
    let low = xs.min(ys);
    let forks = s.forks();
    if low >= forks.borrow().f.get(dev).copied().unwrap_or(i64::MAX) {
        return false;
    }
    in_past(b, ix.by_dev.get(dev))
        .iter()
        .any(|&i| ix.ev[i].seq >= low)
}

/// A content event's header (L = "c"), as far as admission reads it.
pub struct ContentHead {
    pub id: Id,
    pub t: Id,
    pub a: Id,
    pub dev: Id,
    pub seq: i64,
    pub ap: Vec<Id>,
    pub ts: i64,
    pub c: Option<Content>,
    /// A rules-6 seal: its identity's hybrid key.
    pub ikh: Option<Id>,
}

/// Content admission: the same decide with B = C(m.ap): the device's chain (seq past its last ACL
/// event in B, at most W4 events past it), the causal ts bound, and the content authority in
/// St(m): Mem, Dev, the server not upgraded, no timeout of the author past the event's time for
/// the kinds a timeout stops, and for the known kinds with content a channel `ch` that exists and
/// lets it send. From rules 5 the channel has to give its author what the kind needs there.
pub fn decide_content(m: &ContentHead, b: &Past, s: &State) -> Result<Rank, String> {
    let ix = b.ix;
    let facts = s.facts(ix);
    let f: &dyn Facts = &*facts;
    let refuse = |why: &str| Err(why.to_string());
    if m.ap.is_empty() {
        return refuse("no-parents");
    }
    if s.forks()
        .borrow()
        .f
        .get(&m.dev)
        .is_some_and(|&x| x < i64::MAX)
    {
        return refuse("forked");
    }
    let last = in_past(b, ix.by_dev.get(&m.dev))
        .iter()
        .map(|&i| ix.ev[i].seq)
        .max()
        .unwrap_or(-1);
    if m.seq <= last {
        return refuse("seq");
    }
    if m.seq - last > ix.lim.w4 {
        return refuse("W4");
    }
    for p in &m.ap {
        if m.ts < ix.ev[ix.at[p]].ts {
            return refuse("ts");
        }
    }
    if !f.upgraded().is_empty() {
        return refuse("auth");
    }
    if !f.mem(&m.a) || !f.dev_has(&m.a, &m.dev) {
        return refuse("auth");
    }
    // A rules-6 seal vouches under its identity's pinned hybrid key.
    if &*m.t == SEAL
        && quantum_rules(f.rules())
        && !key_pinned(&m.a, m.ikh.as_deref(), Some(b), None)
    {
        return refuse("auth");
    }
    let timed_out = f.timeout(&m.a).unwrap_or(f64::NEG_INFINITY) > m.ts as f64;
    if TIMEOUT_CONTENT.contains(&&*m.t) && timed_out {
        return refuse("timeout");
    }
    // A content event held without its content shows nothing and its channel can't be read: its
    // author must hold what its kind needs in some live channel (up to rules 4, Send messages).
    let rules = rules_of(f.rules());
    let lack = |ch: &str| -> Option<String> {
        match rules < RULES_NEXT {
            true => (!can_send(f, &m.a, ch, Some(rules))).then(|| "send".to_string()),
            false => content_lack(f, &m.a, ch, &m.t, m.c.as_ref(), Some(rules), timed_out)
                .map(|l| l.name().to_string()),
        }
    };
    let ok = || Ok(rank(f, &m.a));
    if CHANNEL_CONTENT.contains(&&*m.t) && m.c.is_none() {
        for (id, c) in f.channel_list() {
            if !c.yes("gone") && lack(&id).is_none() {
                return ok();
            }
        }
        return refuse("send");
    }
    if CHANNEL_CONTENT.contains(&&*m.t) {
        let Some(ch) = m.c.as_ref().and_then(|c| c.s("ch")) else {
            return refuse("channel");
        };
        let Some(c) = f.channel(ch) else {
            return refuse("channel");
        };
        if c.yes("gone") {
            return refuse("channel");
        }
        if &*m.t == "msg"
            && let Some(mc) = &m.c
            && text_only_channel(ix.rules(), Some(&c))
            && rich_message(mc)
        {
            return refuse("text-only");
        }
        if let Some(why) = lack(ch) {
            return Err(why);
        }
    }
    ok()
}

/// A genesis: seq 0, no parents, the author among the owners, and a known rules version.
pub fn genesis_ok(e: &AclEv) -> bool {
    e.seq == 0
        && e.ap.is_empty()
        && known_rules(e.c.i("rules"))
        && owners_of(&e.c).contains(&e.a)
        && e.aprev.as_ref().is_none_or(|p| p.is_empty())
        && e.iprev.as_ref().is_none_or(|p| p.is_empty())
}

/// A replica's events and admission records.
pub struct Store {
    pub evs: Map<Id, Rc<AclEv>>,
    pub recs: Map<Id, Rc<Rec>>,
    pub lim: Agreed,
    pub local: EvalLimits,
}

impl Ctx for Store {
    fn ev(&self, id: &str) -> Rc<AclEv> {
        self.evs[id].clone()
    }
    fn rec(&self, id: &str) -> Rc<Rec> {
        self.recs[id].clone()
    }
    fn lim(&self) -> &Agreed {
        &self.lim
    }
    fn local(&self) -> Option<&EvalLimits> {
        Some(&self.local)
    }
}

/// A replica of one server's ACL events: receipt outcomes over the incremental state.
pub struct AclReplica {
    pub store: Store,
    pub status: Map<Id, Verdict>,
    pub order: Vec<Id>,
    pub acl: AclState,
    waiting: Map<Id, Vec<Rc<AclEv>>>,
    binds: Box<Binds>,
    /// The rules version of an unknown-rules genesis received.
    pub unknown_rules: Option<i64>,
}

impl AclReplica {
    pub fn new(binds: Box<Binds>, agreed: Option<Agreed>, local: Option<EvalLimits>) -> AclReplica {
        let store = Store {
            evs: Map::default(),
            recs: Map::default(),
            lim: agreed.unwrap_or(AGREED),
            local: local.unwrap_or_else(EvalLimits::defaults),
        };
        let acl = AclState::new(&store);
        AclReplica {
            store,
            status: Map::default(),
            order: Vec::new(),
            acl,
            waiting: Map::default(),
            binds,
            unknown_rules: None,
        }
    }

    pub fn ev(&self, id: &str) -> Rc<AclEv> {
        self.store.ev(id)
    }
    pub fn rec(&self, id: &str) -> Rc<Rec> {
        self.store.rec(id)
    }
    pub fn admitted(&self, id: &str) -> bool {
        matches!(self.status.get(id), Some(Verdict::A))
    }
    /// The current state Eval(S) of every admitted event.
    pub fn binds(&self) -> &Binds {
        &self.binds
    }

    pub fn state(&self) -> EvalResult {
        self.acl.state(&self.store)
    }

    /// The rules version: of an unknown-rules genesis received, or of the genesis held.
    pub fn rules(&self) -> Option<Value> {
        if let Some(r) = self.unknown_rules {
            return Some(Value::from(r));
        }
        let ix = &self.acl.ix;
        ix.genesis.and_then(|g| ix.ev[g].c.get("rules").cloned())
    }

    pub fn content_ok(&self, e: &AclEv) -> bool {
        acl_content_ok(&e.t, &Value::Object((*e.c).clone()), self.rules().as_ref())
    }

    pub fn receive(&mut self, e: Rc<AclEv>) -> Verdict {
        if let Some(known) = self.status.get(&e.id)
            && !matches!(known, Verdict::P(_))
        {
            return known.clone();
        }
        if let Some(r) = self.unknown_rules {
            self.store.evs.insert(e.id.clone(), e.clone());
            return self.set(&e.id, Verdict::U(r));
        }
        if !self.content_ok(&e) {
            return Verdict::M("content".into());
        }
        if &*e.t == "genesis" && !known_rules(e.c.i("rules")) && self.order.is_empty() {
            let r = e.c.i("rules").unwrap_or(0);
            self.unknown_rules = Some(r);
            self.store.evs.insert(e.id.clone(), e.clone());
            return self.set(&e.id, Verdict::U(r));
        }
        self.store.evs.insert(e.id.clone(), e.clone());
        let v = self.try1(&e);
        if !matches!(v, Verdict::P(_)) {
            self.settle(&e.id);
        }
        v
    }

    /// The verdict e would get now, without admitting it (an event to hold): its parents are
    /// admitted; a rejection is recorded, since it never changes.
    pub fn judge(&mut self, e: Rc<AclEv>) -> Verdict {
        if let Some(known) = self.status.get(&e.id)
            && !matches!(known, Verdict::P(_))
        {
            return known.clone();
        }
        if let Some(r) = self.unknown_rules {
            return Verdict::U(r);
        }
        if !self.content_ok(&e) {
            return Verdict::M("content".into());
        }
        if &*e.t == "genesis" || e.ap.is_empty() {
            return self.receive(e);
        }
        for p in &e.ap {
            if matches!(self.status.get(p), Some(Verdict::R(_))) {
                return self.set(&e.id, Verdict::R("parent".into()));
            }
            if !self.indexed(p) {
                let missing = e.ap.iter().filter(|x| !self.indexed(x)).cloned().collect();
                return Verdict::P(missing);
            }
        }
        let s = self.acl.state_of(&e.ap, &self.store);
        let b = past_of(&self.acl.ix, &e.ap);
        match decide(&e, &b, &s, &*self.binds) {
            Ok(_) => Verdict::A,
            Err(why) => self.set(&e.id, Verdict::R(why)),
        }
    }

    /// An event admitted before, with its admission record (a cold start from storage).
    pub fn restore(&mut self, e: Rc<AclEv>, rec: Rec) {
        if self.status.contains_key(&e.id) {
            return;
        }
        self.store.evs.insert(e.id.clone(), e.clone());
        self.store.recs.insert(e.id.clone(), Rc::new(rec));
        self.admit(&e);
    }

    /// A dropped event's header from storage: admitted before, evidence only, outside the index
    /// until the whole event is fetched again.
    pub fn restore_header(&mut self, e: Rc<AclEv>, rec: Rec) {
        if self.status.contains_key(&e.id) {
            return;
        }
        self.store.evs.insert(e.id.clone(), e.clone());
        self.store.recs.insert(e.id.clone(), Rc::new(rec));
        self.status.insert(e.id.clone(), Verdict::A);
        self.acl.add_header(&e.id);
    }

    /// Held in the index (a header is admitted, but nothing can build on it until it is fetched).
    pub fn indexed(&self, id: &str) -> bool {
        self.admitted(id) && !self.acl.is_header(id)
    }

    /// The whole event of a header, fetched again: indexed as it was admitted. Not while a parent
    /// is still only a header (false): that parent comes first, whole.
    pub fn refill(&mut self, e: Rc<AclEv>) -> bool {
        if !self.acl.is_header(&e.id) {
            return true;
        }
        if e.ap.iter().any(|p| self.acl.is_header(p)) {
            return false;
        }
        self.store.evs.insert(e.id.clone(), e.clone());
        self.acl.drop_header(&e.id);
        self.admit(&e);
        self.settle(&e.id);
        true
    }

    /// A header indexed from what it holds (content cites it), after any header among its
    /// parents.
    pub fn index_header(&mut self, id: &str) {
        if !self.acl.is_header(id) {
            return;
        }
        let e = self.ev(id);
        for p in &e.ap {
            self.index_header(p);
        }
        self.acl.drop_header(id);
        self.admit(&e);
    }

    /// The whole event of one indexed from its header: the same id and core, its content back.
    pub fn replace(&mut self, e: Rc<AclEv>) {
        let Some(&i) = self.acl.ix.at.get(&e.id) else {
            return;
        };
        if !self.admitted(&e.id) {
            return;
        }
        self.store.evs.insert(e.id.clone(), e.clone());
        self.acl.ix.ev[i] = e;
        self.acl.invalidate();
    }

    /// Forgets an event that is not admitted (a rejection, kept as its verdict when
    /// `keep_verdict`; a pending event the caller holds).
    pub fn forget(&mut self, id: &str, keep_verdict: bool) {
        if matches!(self.status.get(id), Some(Verdict::A)) {
            return;
        }
        self.store.evs.shift_remove(id);
        if !keep_verdict {
            self.status.shift_remove(id);
        }
        let keys: Vec<Id> = self.waiting.keys().cloned().collect();
        for p in keys {
            let l = self.waiting.get_mut(&p).expect("listed above");
            l.retain(|w| &*w.id != id);
            if l.is_empty() {
                self.waiting.shift_remove(&p);
            }
        }
    }

    /// A stored event of a server whose rules version this client doesn't know.
    pub fn restore_unknown(&mut self, e: Rc<AclEv>, rules: i64) {
        let r = *self.unknown_rules.get_or_insert(rules);
        self.store.evs.insert(e.id.clone(), e.clone());
        self.set(&e.id, Verdict::U(r));
    }

    fn settle(&mut self, id: &str) {
        let mut q: Vec<Id> = vec![js::id(id)];
        while let Some(p) = q.pop() {
            let Some(ws) = self.waiting.shift_remove(&p) else {
                continue;
            };
            for w in ws {
                if !matches!(self.status.get(&w.id), Some(Verdict::P(_))) {
                    continue;
                }
                if !matches!(self.try1(&w), Verdict::P(_)) {
                    q.push(w.id.clone());
                }
            }
        }
    }

    fn set(&mut self, id: &Id, v: Verdict) -> Verdict {
        self.status.insert(id.clone(), v.clone());
        v
    }

    fn try1(&mut self, e: &Rc<AclEv>) -> Verdict {
        if &*e.t == "genesis" {
            if !self.order.is_empty() || !genesis_ok(e) || !(self.binds)(e, None, None) {
                return self.set(&e.id, Verdict::R("genesis".into()));
            }
            self.store.recs.insert(
                e.id.clone(),
                Rc::new(Rec {
                    k: top(),
                    cls: Cls::G,
                    self_d: false,
                    exempt: true,
                    depth: 0,
                    epoch: js::blank(),
                    local: empty_result().into(),
                    pool: None,
                }),
            );
            return self.admit(e);
        }
        if e.ap.is_empty() {
            return self.set(&e.id, Verdict::R("no-parents".into()));
        }
        let mut missing: Vec<Id> = Vec::new();
        for p in &e.ap {
            if matches!(self.status.get(p), Some(Verdict::R(_))) {
                return self.set(&e.id, Verdict::R("parent".into()));
            }
            if !self.indexed(p) {
                missing.push(p.clone());
            }
        }
        if !missing.is_empty() {
            let mut seen: Vec<Id> = Vec::new();
            for p in missing.iter() {
                if seen.contains(p) {
                    continue;
                }
                seen.push(p.clone());
                let l = self.waiting.entry(p.clone()).or_default();
                if !l.iter().any(|w| Rc::ptr_eq(w, e)) {
                    l.push(e.clone());
                }
            }
            return self.set(&e.id, Verdict::P(missing));
        }
        if &*e.t == "channel" && !self.content_ok(e) {
            return self.set(&e.id, Verdict::M("content".into()));
        }
        let s = self.acl.state_of(&e.ap, &self.store);
        let d = {
            let b = past_of(&self.acl.ix, &e.ap);
            decide(e, &b, &s, &*self.binds)
        };
        match d {
            Err(why) => self.set(&e.id, Verdict::R(why)),
            Ok(rec) => {
                self.store.recs.insert(e.id.clone(), Rc::new(rec));
                self.admit(e)
            }
        }
    }

    fn admit(&mut self, e: &Rc<AclEv>) -> Verdict {
        self.order.push(e.id.clone());
        self.acl.append(&e.id, &self.store);
        self.set(&e.id, Verdict::A)
    }
}
