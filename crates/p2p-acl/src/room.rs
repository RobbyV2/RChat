//! One P2P server's evaluator state, where the host runs it: the ACL replica, the content it
//! holds, and what the page mirrors of the current state. The page stores events; this decides
//! them, plans honest events, answers visibility and history questions, and sends the current
//! state as deltas. Replies are JSON in the stored form (infinite ranks as ±2^53).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rchat_content::timers::{is_timer, post_timer};
use rchat_p2p_proto::acl_content::acl_content_ok;
use rchat_p2p_proto::event2::{claimed_id2, wire_checks};
use serde_json::{Map as JsonMap, Value, json};

use crate::admit::{
    AclReplica, Binds, ContentHead, Verdict, acl_remaining, cert_binds, decide, decide_content,
    identity_head, past_of,
};
use crate::checkpoint::{CpRefusal, rank_in, rank_out};
use crate::equivocation::{ForkRef, Forks};
use crate::eval_store::{StoredEval, digest_of, parse_stored_eval};

use crate::js::{self, Id};
use crate::limits::{Agreed, EvalLimits};
use crate::packed::{Packed, StDelta, apply_delta, diff_packed, same_packed};
use crate::reach::{Map, Set};
use crate::room_checkpoint::CpRun;
use crate::rules::{
    AclEv, Cls, Local, RULES_HISTORY, Rank, Rec, can_send, can_view, id_op, introduces,
    known_rules, may_pin, outranks_in, poster, reads_history, rkey, rules_of,
};
use crate::state::{EvalResult, Kind, State, Status};
use crate::summary::{SumMemo, SummarySource, build_summary, diff_summary, no_summary};
use crate::visibility::{ContentEv, ContentView, Hidden, Vis};
use crate::wire::{acl_ev, content_ev, receipt_of, trim_content};

/// The version of the evaluator and of the records it stores: a record or cache of another
/// version is not read; its events are admitted again. A header's record (its event can't be
/// admitted again) is read from these versions too: its admission fields never changed.
pub const IMPL: i64 = 4;
const HEADER_IMPLS: [i64; 3] = [2, 3, 4];

/// The most parents an event of ours names.
pub fn max_parents(lim: &Agreed) -> usize {
    lim.ap as usize
}

/// How a room is made: who a device belongs to (the device certificates by default), the
/// limits its servers agreed on, and the account's evaluator limits.
#[derive(Clone, Default)]
pub struct RoomOpts {
    pub agreed: Option<Agreed>,
    pub local: Option<EvalLimits>,
    pub binds: Option<Rc<Binds>>,
}

impl RoomOpts {
    pub fn replica(&self) -> AclReplica {
        let binds: Box<Binds> = match &self.binds {
            Some(b) => {
                let b = b.clone();
                Box::new(move |e, p, s| b(e, p, s))
            }
            None => Box::new(cert_binds),
        };
        AclReplica::new(binds, self.agreed, self.local)
    }
}

// ----- Stored records -----

/// U(e) against the pool of the latest parent posted by the same identity (`b`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PoolDelta {
    pub b: Option<Id>,
    pub add: Option<Vec<Id>>,
    pub del: Option<Vec<Id>>,
}

/// St(e) against its base's state: the statuses, and the fork points, contested rotations and
/// pool candidates as entries set and keys removed, ids added and removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackedSt {
    pub d: StDelta,
    pub b: Option<Id>,
    pub f: Option<Vec<(Id, f64)>>,
    pub fx: Option<Vec<Id>>,
    pub fi: Option<Vec<(Id, f64)>>,
    pub fix: Option<Vec<Id>>,
    pub rf: Option<(Vec<Id>, Vec<Id>)>,
    pub pc: Option<(Vec<Id>, Vec<Id>)>,
}

/// The persisted admission record of an ACL event: its record without St(e), and St(e) as a
/// delta against the recorded state of one of its parents.
#[derive(Clone, Debug, PartialEq)]
pub struct PackedRec {
    pub v: i64,
    pub k: Rank,
    pub cls: Cls,
    pub self_d: bool,
    pub exempt: bool,
    pub depth: i64,
    pub epoch: Id,
    pub pool: Option<PoolDelta>,
    pub st: PackedSt,
}

fn ids_json<'a>(ids: impl IntoIterator<Item = &'a Id>) -> Value {
    Value::Array(ids.into_iter().map(|x| json!(&**x)).collect())
}

fn pair_json(d: &(Vec<Id>, Vec<Id>)) -> Value {
    json!([ids_json(&d.0), ids_json(&d.1)])
}

fn rank_json(r: &Rank) -> Value {
    json!([crate::summary::num(r.0), &*r.1])
}

fn cls_name(c: Cls) -> &'static str {
    match c {
        Cls::G => "G",
        Cls::D => "D",
        Cls::R => "R",
        Cls::A => "A",
    }
}

impl PackedRec {
    pub fn json(&self) -> Value {
        let PackedRec {
            v,
            k,
            cls,
            self_d,
            exempt,
            depth,
            epoch,
            pool,
            st,
        } = self;
        let mut out = json!({
            "v": v, "k": rank_json(k), "cls": cls_name(*cls), "self": self_d, "exempt": exempt,
            "depth": depth, "epoch": &**epoch,
        });
        if let Some(p) = pool {
            let mut pd = JsonMap::new();
            if let Some(b) = &p.b {
                pd.insert("b".into(), json!(&**b));
            }
            if let Some(a) = &p.add {
                pd.insert("add".into(), ids_json(a));
            }
            if let Some(d) = &p.del {
                pd.insert("del".into(), ids_json(d));
            }
            out["pool"] = Value::Object(pd);
        }
        let mut s = JsonMap::new();
        let StDelta {
            x,
            t,
            e,
            v: vv,
            c,
            cd,
        } = &st.d;
        for (k, d) in [("X", x), ("T", t), ("E", e), ("V", vv)] {
            if let Some(d) = d {
                s.insert(k.into(), pair_json(d));
            }
        }
        if let Some(c) = c {
            s.insert(
                "C".into(),
                Value::Array(
                    c.iter()
                        .map(|(id, r)| json!([&**id, rank_json(&rank_out(r))]))
                        .collect(),
                ),
            );
        }
        if let Some(cd) = cd {
            s.insert("Cd".into(), ids_json(cd));
        }
        if let Some(b) = &st.b {
            s.insert("b".into(), json!(&**b));
        }
        let pairs = |l: &[(Id, f64)]| {
            Value::Array(
                l.iter()
                    .map(|(k, v)| json!([&**k, crate::summary::num(*v)]))
                    .collect(),
            )
        };
        if let Some(f) = &st.f {
            s.insert("F".into(), pairs(f));
        }
        if let Some(f) = &st.fx {
            s.insert("Fx".into(), ids_json(f));
        }
        if let Some(f) = &st.fi {
            s.insert("FI".into(), pairs(f));
        }
        if let Some(f) = &st.fix {
            s.insert("FIx".into(), ids_json(f));
        }
        if let Some(d) = &st.rf {
            s.insert("RF".into(), pair_json(d));
        }
        if let Some(d) = &st.pc {
            s.insert("PC".into(), pair_json(d));
        }
        out["st"] = Value::Object(s);
        out
    }
}

fn strs(v: &Value) -> Option<Vec<Id>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(js::id))
        .collect()
}

/// An optional field: absent reads as none; present, it must read.
fn opt<T>(
    o: &JsonMap<String, Value>,
    k: &str,
    read: impl Fn(&Value) -> Option<T>,
) -> Option<Option<T>> {
    match o.get(k) {
        None => Some(None),
        Some(v) => read(v).map(Some),
    }
}

fn delta_of(v: &Value) -> Option<(Vec<Id>, Vec<Id>)> {
    match v.as_array()?.as_slice() {
        [a, d] => Some((strs(a)?, strs(d)?)),
        _ => None,
    }
}

fn rank_of(v: &Value) -> Option<Rank> {
    match v.as_array()?.as_slice() {
        [p, t] => Some(Rank(p.as_f64()?, js::id(t.as_str()?))),
        _ => None,
    }
}

fn pairs_of<T>(v: &Value, val: impl Fn(&Value) -> Option<T>) -> Option<Vec<(Id, T)>> {
    v.as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [k, x] => Some((js::id(k.as_str()?), val(x)?)),
            _ => None,
        })
        .collect()
}

/// A record this build reads: its version and the types of every field (one from an import or
/// an older build is admitted again instead).
pub fn rec_ok(x: &Value, versions: &[i64]) -> Option<PackedRec> {
    let r = x.as_object()?;
    let v = r.get("v")?.as_f64()?;
    if !versions.iter().any(|&w| w as f64 == v) {
        return None;
    }
    let st = r.get("st")?.as_object()?;
    let pool = opt(r, "pool", |p| {
        let p = p.as_object()?;
        Some(PoolDelta {
            b: opt(p, "b", |b| b.as_str().map(js::id))?,
            add: opt(p, "add", strs)?,
            del: opt(p, "del", strs)?,
        })
    })?;
    let cls = match r.get("cls")?.as_str()? {
        "G" => Cls::G,
        "D" => Cls::D,
        "R" => Cls::R,
        "A" => Cls::A,
        _ => return None,
    };
    let d = StDelta {
        x: opt(st, "X", delta_of)?,
        t: opt(st, "T", delta_of)?,
        e: opt(st, "E", delta_of)?,
        v: opt(st, "V", delta_of)?,
        c: opt(st, "C", |c| pairs_of(c, rank_of))?
            .map(|l| l.into_iter().map(|(id, r)| (id, rank_in(&r))).collect()),
        cd: opt(st, "Cd", strs)?,
    };
    Some(PackedRec {
        v: v as i64,
        k: rank_of(r.get("k")?)?,
        cls,
        self_d: r.get("self")?.as_bool()?,
        exempt: r.get("exempt")?.as_bool()?,
        depth: js::safe_int(r.get("depth")?)?,
        epoch: js::id(r.get("epoch")?.as_str()?),
        pool,
        st: PackedSt {
            d,
            b: opt(st, "b", |b| b.as_str().map(js::id))?,
            f: opt(st, "F", |f| pairs_of(f, Value::as_f64))?,
            fx: opt(st, "Fx", strs)?,
            fi: opt(st, "FI", |f| pairs_of(f, Value::as_f64))?,
            fix: opt(st, "FIx", strs)?,
            rf: opt(st, "RF", delta_of)?,
            pc: opt(st, "PC", delta_of)?,
        },
    })
}

/// A record's references are to the event's own parents (restored before it), so a record
/// can't name an event that isn't there, or make a cycle.
pub fn refs_ok(ap: &[Id], r: &PackedRec) -> bool {
    r.st.b.as_ref().is_none_or(|b| ap.contains(b))
        && r.pool
            .as_ref()
            .and_then(|p| p.b.as_ref())
            .is_none_or(|b| ap.contains(b))
}

fn map_delta(cur: &Map<Id, i64>, base: &Map<Id, i64>) -> (Vec<(Id, f64)>, Vec<Id>) {
    let set = cur
        .iter()
        .filter(|(k, v)| base.get(*k) != Some(v))
        .map(|(k, v)| (k.clone(), *v as f64))
        .collect();
    let del = base
        .keys()
        .filter(|k| !cur.contains_key(*k))
        .cloned()
        .collect();
    (set, del)
}

fn map_apply(
    base: &Map<Id, i64>,
    set: Option<&Vec<(Id, f64)>>,
    del: Option<&Vec<Id>>,
) -> Map<Id, i64> {
    let mut m = base.clone();
    for k in del.into_iter().flatten() {
        m.shift_remove(k);
    }
    for (k, v) in set.into_iter().flatten() {
        m.insert(k.clone(), *v as i64);
    }
    m
}

fn set_delta(cur: &Set<Id>, base: &Set<Id>) -> Option<(Vec<Id>, Vec<Id>)> {
    let add: Vec<Id> = cur.iter().filter(|x| !base.contains(*x)).cloned().collect();
    let del: Vec<Id> = base.iter().filter(|x| !cur.contains(*x)).cloned().collect();
    (!add.is_empty() || !del.is_empty()).then_some((add, del))
}

fn set_apply(base: &Set<Id>, d: Option<&(Vec<Id>, Vec<Id>)>) -> Set<Id> {
    let Some((add, del)) = d else {
        return base.clone();
    };
    let mut s = base.clone();
    for x in del {
        s.shift_remove(x);
    }
    for x in add {
        s.insert(x.clone());
    }
    s
}

// ----- Replies -----

/// The room's answer about an event. `prov`: decided against a checkpoint's adopted state while
/// verifying it: the record isn't stored and the refusal isn't final.
#[derive(Clone, Debug, PartialEq)]
pub enum Received {
    A {
        rec: Box<PackedRec>,
        aseq: usize,
        prov: bool,
    },
    C {
        timer: u32,
        copy_receipt: Option<String>,
    },
    H,
    R {
        why: String,
        prov: bool,
    },
    M {
        why: String,
    },
    U {
        rules: i64,
    },
    P {
        missing: Vec<Id>,
    },
}

impl Received {
    pub fn s(&self) -> char {
        match self {
            Received::A { .. } => 'A',
            Received::C { .. } => 'C',
            Received::H => 'H',
            Received::R { .. } => 'R',
            Received::M { .. } => 'M',
            Received::U { .. } => 'U',
            Received::P { .. } => 'P',
        }
    }

    pub fn json(&self) -> Value {
        match self {
            Received::A { rec, aseq, prov } => {
                let mut v = json!({ "s": "A", "rec": rec.json(), "aseq": aseq });
                if *prov {
                    v["prov"] = json!(true);
                }
                v
            }
            Received::C {
                timer,
                copy_receipt,
            } => {
                let mut v = json!({ "s": "C" });
                if *timer != 0 {
                    v["timer"] = json!(timer);
                }
                if let Some(r) = copy_receipt {
                    v["copyReceipt"] = json!(r);
                }
                v
            }
            Received::H => json!({ "s": "H" }),
            Received::R { why, prov } => {
                let mut v = json!({ "s": "R", "why": why });
                if *prov {
                    v["prov"] = json!(true);
                }
                v
            }
            Received::M { why } => json!({ "s": "M", "why": why }),
            Received::U { rules } => json!({ "s": "U", "rules": rules }),
            Received::P { missing } => json!({ "s": "P", "missing": ids_json(missing) }),
        }
    }
}

/// An event the evaluator admitted again on a cold start (stored without a record it can read).
#[derive(Clone, Debug, PartialEq)]
pub struct Fresh {
    pub id: Id,
    pub aseq: usize,
    pub rec: PackedRec,
}

impl Fresh {
    pub fn json(&self) -> Value {
        json!({ "id": &*self.id, "aseq": self.aseq, "rec": self.rec.json() })
    }
}

/// What a cold start found: timers and receipts derived from signed parents, events admitted
/// again, stored events not admitted, whether a recorded state didn't match its evaluation,
/// headers whose record can't be read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub timers: Option<Vec<(Id, u32)>>,
    pub receipts: Option<Vec<(Id, String)>>,
    pub fresh: Vec<Fresh>,
    pub refused: Vec<Id>,
    pub mismatch: bool,
    pub lost: Vec<Id>,
}

impl Restored {
    pub fn json(&self) -> Value {
        let mut v = json!({
            "fresh": self.fresh.iter().map(Fresh::json).collect::<Vec<_>>(),
            "refused": ids_json(&self.refused),
            "mismatch": self.mismatch,
            "lost": ids_json(&self.lost),
        });
        if let Some(t) = &self.timers {
            v["timers"] = Value::Array(t.iter().map(|(id, s)| json!([&**id, s])).collect());
        }
        if let Some(r) = &self.receipts {
            v["receipts"] = Value::Array(r.iter().map(|(id, s)| json!([&**id, s])).collect());
        }
        v
    }
}

/// An event of ours to plan: its type and layer, author and device; a kick, ban or revoke's
/// target; a position to sign at instead of the heads.
#[derive(Clone, Debug, Default)]
pub struct PlanReq {
    pub t: String,
    pub l: char,
    pub a: String,
    pub dev: String,
    pub to: Option<String>,
    pub ap: Option<Vec<Id>>,
}

/// A stored ACL event as the page hands it back: its wire, its record, or its header only.
#[derive(Clone, Debug)]
pub struct AclItem {
    pub id: Id,
    pub w: Value,
    pub rec: Option<Value>,
    pub hdr: bool,
}

// ----- The room -----

pub struct AclRoom {
    pub srv: Id,
    pub(crate) opts: RoomOpts,
    pub r: AclReplica,
    pub(crate) contents: Map<Id, Rc<ContentEv>>,
    pub(crate) max_content: Map<Id, i64>,
    pub(crate) cv: Option<ContentView>,
    cv_at: i64,
    pub(crate) evals: i64,
    sent: Value,
    pub(crate) rejected: Set<Id>,
    pub(crate) unknown_count: usize,
    /// Storage: ACL events dropped from it that the index still holds whole (whether each kept
    /// its header), content held without its body, devices with new events since proofs were
    /// last looked for, and S2/S3 of causes in the current state.
    pub(crate) gone: HashMap<Id, bool>,
    /// Indexed from their headers (content cites them): their whole events replace them.
    pub(crate) trimmed: HashSet<Id>,
    pub(crate) bodiless: Set<Id>,
    pub(crate) evicted: Set<Id>,
    /// Evicted edits by their target: they come back with it.
    pub(crate) evicted_edits: Map<Id, Set<Id>>,
    pub(crate) dirty: Set<Id>,
    pub(crate) stab: HashMap<String, bool>,
    pub(crate) stab_at: i64,
    pub(crate) sum_memo: Option<SumMemo>,
    stored_at: i64,
    restored_ids: HashSet<Id>,
    pub(crate) cp_run: Option<Box<CpRun>>,
    pub(crate) cp_end: Option<Value>,
}

impl AclRoom {
    pub fn new(srv: &str, opts: RoomOpts) -> AclRoom {
        AclRoom {
            srv: js::id(srv),
            r: opts.replica(),
            opts,
            contents: Map::default(),
            max_content: Map::default(),
            cv: None,
            cv_at: -1,
            evals: 0,
            sent: no_summary(),
            rejected: Set::default(),
            unknown_count: 0,
            gone: HashMap::new(),
            trimmed: HashSet::new(),
            bodiless: Set::default(),
            evicted: Set::default(),
            evicted_edits: Map::default(),
            dirty: Set::default(),
            stab: HashMap::new(),
            stab_at: -1,
            sum_memo: None,
            stored_at: -1,
            restored_ids: HashSet::new(),
            cp_run: None,
            cp_end: None,
        }
    }

    pub(crate) fn hold_ms(&self) -> f64 {
        self.r.store.local.acl.hold_ms as f64
    }

    // ----- Cold start -----

    /// Rebuilds the replica from stored events in admission order. An event stored with a
    /// record this build reads is indexed as it was admitted; one without is admitted again.
    /// Then a few recorded states are checked against their evaluation: a mismatch admits every
    /// event again. `check`: content to decide (an import), not only to hold.
    #[allow(clippy::too_many_arguments)]
    pub fn restore(
        &mut self,
        items: &[AclItem],
        contents: Vec<ContentEv>,
        check: &[(Id, Value)],
        bodiless: &[Id],
        evicted: &[Id],
        ev: Option<&Value>,
    ) -> (Restored, bool) {
        let evs: Vec<(Rc<AclEv>, Option<&Value>, bool)> = items
            .iter()
            .map(|it| (Rc::new(acl_ev(&it.id, &it.w)), it.rec.as_ref(), it.hdr))
            .collect();
        let mut out = self.restore_evs(&evs);
        for m in &contents {
            self.index_cited(&m.ap);
        }
        let adopted = ev.is_some_and(|ev| self.adopt_stored(ev, &out));
        for m in contents {
            self.note_content(trim_content(m));
        }
        for id in bodiless {
            self.bodiless.insert(id.clone());
        }
        for id in evicted {
            if self.bodiless.contains(id) {
                crate::room_storage::evict(self, id, true);
            }
        }
        let devs: Vec<Id> = self.r.acl.ix.by_dev.keys().cloned().collect();
        self.dirty.extend(devs);
        let content_devs: Vec<Id> = self.contents.values().map(|m| m.dev.clone()).collect();
        self.dirty.extend(content_devs);
        for (id, w) in check {
            self.contents.shift_remove(id);
            let ap: Vec<Id> = w["ev"]["ap"]
                .as_array()
                .map(|l| l.iter().filter_map(|p| p.as_str().map(js::id)).collect())
                .unwrap_or_default();
            self.index_cited(&ap);
            let v = self.receive_content(id, w, f64::INFINITY);
            if !matches!(v.s(), 'C' | 'U') {
                out.refused.push(id.clone());
            }
        }
        self.changed();
        if adopted {
            self.stored_at = self.evals;
        }
        // A server import is untrusted. Even a message with no timer field gets the timer from
        // its signed position. Most runs of messages have identical parents.
        let timed = self.r.unknown_rules.is_none()
            && evs.iter().any(|(e, _, _)| {
                matches!(&*e.t, "channel" | "role_meta")
                    && e.c
                        .get("disappear_seconds")
                        .and_then(Value::as_f64)
                        .is_some_and(is_timer)
            });
        let mut previous: Vec<Id> = Vec::new();
        let mut at: Option<EvalResult> = None;
        let held: Vec<Rc<ContentEv>> = self.contents.values().cloned().collect();
        for m in held {
            if matches!(&*m.t, "fcopy" | "fedit")
                && let Some(receipt) = receipt_of(&m)
            {
                out.receipts
                    .get_or_insert_with(Vec::new)
                    .push((m.id.clone(), receipt));
            }
            if !timed || !matches!(&*m.t, "msg" | "fcopy") {
                continue;
            }
            if at.is_none() || previous != m.ap {
                if !m.ap.iter().all(|p| self.r.indexed(p)) {
                    continue;
                }
                at = Some(self.r.acl.content_state_of(&m.ap, &self.r.store));
                previous = m.ap.clone();
            }
            let timer = self.message_timer(&m, at.as_ref().expect("a state"));
            if timer != 0 {
                out.timers
                    .get_or_insert_with(Vec::new)
                    .push((m.id.clone(), timer));
            }
        }
        (out, adopted)
    }

    /// A stored evaluation of exactly the events restored, taken as the current state: only
    /// when every record was trusted and it is of this evaluator, room, size and event set.
    fn adopt_stored(&mut self, x: &Value, out: &Restored) -> bool {
        if out.mismatch || !out.fresh.is_empty() || self.r.unknown_rules.is_some() {
            return false;
        }
        let Some(s) = parse_stored_eval(x, &self.srv, IMPL, self.r.acl.ix.n) else {
            return false;
        };
        if s.digest != self.digest() {
            return false;
        }
        self.r.acl.adopt(&s.ev, &self.r.store);
        true
    }

    fn digest(&self) -> String {
        let ix = &self.r.acl.ix;
        let h: Vec<Id> = self.r.acl.header_ids().iter().cloned().collect();
        digest_of(&ix.ids[..ix.n], &h)
    }

    /// The current evaluation to store, when it changed since the one stored last.
    pub fn eval_out(&mut self) -> Option<Value> {
        if self.r.unknown_rules.is_some() || self.stored_at == self.evals || self.cp_run.is_some() {
            return None;
        }
        self.stored_at = self.evals;
        let acl = &self.r.acl;
        Some(
            StoredEval {
                room: self.srv.to_string(),
                imp: IMPL,
                digest: self.digest(),
                n: acl.ix.n,
                ev: acl.saved(&self.r.store),
            }
            .to_json(),
        )
    }

    /// Content citing a header needs it indexed for its position: from its header, with the
    /// headers among its parents; they stay dropped in storage.
    fn index_cited(&mut self, ap: &[Id]) {
        for p in ap {
            if !self.r.acl.is_header(p) {
                continue;
            }
            let mut up = vec![p.clone()];
            while let Some(h) = up.pop() {
                if self.gone.contains_key(&h) {
                    continue;
                }
                self.gone.insert(h.clone(), true);
                self.trimmed.insert(h.clone());
                for q in &self.r.ev(&h).ap {
                    if self.r.acl.is_header(q) {
                        up.push(q.clone());
                    }
                }
            }
            self.r.index_header(p);
        }
    }

    /// The ACL part of a cold start, from events and their stored records.
    pub fn restore_evs(&mut self, items: &[(Rc<AclEv>, Option<&Value>, bool)]) -> Restored {
        let out = self.restore_acl(items, true);
        if self.verify(items) {
            return out;
        }
        self.reset();
        let mut out = self.restore_acl(items, false);
        out.mismatch = true;
        out
    }

    pub(crate) fn reset(&mut self) {
        self.r = self.opts.replica();
        self.restored_ids.clear();
        self.rejected.clear();
        self.unknown_count = 0;
        self.cv = None;
        self.gone.clear();
        self.trimmed.clear();
    }

    fn restore_acl(
        &mut self,
        items: &[(Rc<AclEv>, Option<&Value>, bool)],
        records: bool,
    ) -> Restored {
        let mut out = Restored::default();
        for (e, rec, hdr) in items {
            // A header is restored from its record whatever else is trusted.
            if *hdr {
                let p = rec.and_then(|r| rec_ok(r, &HEADER_IMPLS));
                match p {
                    Some(p)
                        if self.r.unknown_rules.is_none()
                            && refs_ok(&e.ap, &p)
                            && e.ap.iter().all(|q| self.r.admitted(q)) =>
                    {
                        let rec = self.header_rec(e, &p);
                        self.r.restore_header(e.clone(), rec);
                    }
                    _ => out.lost.push(e.id.clone()),
                }
                continue;
            }
            if self.r.unknown_rules.is_some()
                || (&*e.t == "genesis" && !known_rules(e.c.get("rules").and_then(Value::as_i64)))
            {
                let rules = self
                    .r
                    .unknown_rules
                    .unwrap_or_else(|| e.c.get("rules").and_then(Value::as_i64).unwrap_or(0));
                self.r.restore_unknown(e.clone(), rules);
                self.r.forget(&e.id, false);
                self.unknown_count += 1;
                continue;
            }
            if &*e.t == "channel"
                && !acl_content_ok(
                    &e.t,
                    &Value::Object((*e.c).clone()),
                    self.r.rules().as_ref(),
                )
            {
                out.refused.push(e.id.clone());
                continue;
            }
            if records
                && let Some(p) = rec.and_then(|r| rec_ok(r, &[IMPL]))
                && refs_ok(&e.ap, &p)
                && e.ap.iter().all(|q| self.r.indexed(q))
            {
                let rec = self.stored_rec(e, &p);
                self.restored_ids.insert(e.id.clone());
                self.r.restore(e.clone(), rec);
                continue;
            }
            let before = self.r.order.len();
            let v = self.r.receive(e.clone());
            if !matches!(v, Verdict::A | Verdict::P(_)) {
                out.refused.push(e.id.clone());
            }
            let admitted: Vec<Id> = self.r.order[before..].to_vec();
            for id in admitted {
                let rec = self.pack(&self.r.ev(&id), &self.r.rec(&id));
                out.fresh.push(Fresh {
                    aseq: self.r.acl.ix.at[&id],
                    id,
                    rec,
                });
            }
        }
        // Still pending after every stored event: never admitted here.
        for (e, _, _) in items {
            if matches!(self.r.status.get(&e.id), Some(Verdict::P(_))) {
                out.refused.push(e.id.clone());
            }
        }
        out
    }

    /// The newest restored records and a sample of the others, against one evaluation each.
    fn verify(&mut self, items: &[(Rc<AclEv>, Option<&Value>, bool)]) -> bool {
        let restored: Vec<Id> = items
            .iter()
            .map(|(e, _, _)| e.id.clone())
            .filter(|id| self.r.store.recs.contains_key(id) && self.restored_ids.contains(id))
            .collect();
        if restored.is_empty() {
            return true;
        }
        let mut pick: Vec<Id> = restored[restored.len().saturating_sub(2)..].to_vec();
        let mut h: u64 = 0;
        for id in &restored {
            let u: Vec<u16> = id.encode_utf16().collect();
            h = match (u.first(), u.get(5)) {
                (Some(&a), Some(&b)) => (h * 31 + a as u64 + b as u64) & 0xffff_ffff,
                _ => 0,
            };
        }
        pick.push(restored[(h as usize) % restored.len()].clone());
        let same = |a: &Rec, b: &Rec| {
            rkey(&a.k) == rkey(&b.k)
                && a.cls == b.cls
                && a.self_d == b.self_d
                && a.exempt == b.exempt
                && a.depth == b.depth
                && a.epoch == b.epoch
                && a.pool.clone().unwrap_or_default().join(",")
                    == b.pool.clone().unwrap_or_default().join(",")
        };
        for id in pick {
            let e = self.r.ev(&id);
            let rec = self.r.rec(&id);
            let acl = &self.r.acl;
            let fresh = acl.fresh_state_of(&e.ap);
            let cuts = |p: &Packed| State::cuts_of(&acl.ix, p);
            if !same_packed(
                &acl.packed_of(rec.local.get(&acl.ix)),
                &acl.packed_of(&fresh),
                &cuts,
            ) {
                return false;
            }
            if &*e.t == "genesis" {
                continue;
            }
            let binds = self.r.binds();
            match decide(&e, &past_of(&acl.ix, &e.ap), &fresh, binds) {
                Ok(d) if same(&d, &rec) => {}
                _ => return false,
            }
        }
        true
    }

    /// A stored record, its St(e) rebuilt from its base's (a parent's, restored before it).
    fn stored_rec(&self, e: &AclEv, p: &PackedRec) -> Rec {
        let acl = &self.r.acl;
        let ix = &acl.ix;
        let st = &p.st;
        let base: Rc<Packed> = match &st.b {
            Some(b) => acl.packed_of(self.r.rec(b).local.get(ix)),
            None => Rc::new(Packed::empty()),
        };
        let forks = {
            let bf = base.forks.borrow();
            Forks {
                f: map_apply(&bf.f, st.f.as_ref(), st.fx.as_ref()),
                fi: map_apply(&bf.fi, st.fi.as_ref(), st.fix.as_ref()),
                rf: set_apply(&bf.rf, st.rf.as_ref()),
                pc: set_apply(&bf.pc, st.pc.as_ref()),
            }
        };
        let cuts = |q: &Packed| State::cuts_of(ix, q);
        let packed = apply_delta(ix, &e.ap, &base, &st.d, forks, &cuts);
        Rec {
            k: rank_in(&p.k),
            cls: p.cls,
            self_d: p.self_d,
            exempt: p.exempt,
            depth: p.depth,
            epoch: p.epoch.clone(),
            local: Local::Ready(State::new(Kind::Packed(Rc::new(packed)))),
            pool: self.pool_of_stored(p),
        }
    }

    fn pool_of_stored(&self, p: &PackedRec) -> Option<Vec<Id>> {
        let pool = p.pool.as_ref()?;
        let base: Vec<Id> = match &pool.b {
            Some(b) => self
                .r
                .store
                .recs
                .get(b)
                .and_then(|r| r.pool.clone())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let del: HashSet<&Id> = pool.del.iter().flatten().collect();
        let mut out: Vec<Id> = base.into_iter().filter(|x| !del.contains(x)).collect();
        out.extend(pool.add.iter().flatten().cloned());
        out.sort_by(|a, b| js::cmp(a, b));
        Some(out)
    }

    /// A header's record: its admission fields; St(e) is worked out if it is ever indexed
    /// again.
    fn header_rec(&self, e: &AclEv, p: &PackedRec) -> Rec {
        let ap = e.ap.clone();
        Rec {
            k: rank_in(&p.k),
            cls: p.cls,
            self_d: p.self_d,
            exempt: p.exempt,
            depth: p.depth,
            epoch: p.epoch.clone(),
            local: Local::later(move |ix| crate::cache::fresh_state(ix, &ap)),
            pool: self.pool_of_stored(p),
        }
    }

    /// The record to store with a newly admitted event: St(e) as the chunks it changes against
    /// the state of its latest-admitted parent.
    pub(crate) fn pack(&self, e: &AclEv, rec: &Rec) -> PackedRec {
        let acl = &self.r.acl;
        let ix = &acl.ix;
        let b =
            e.ap.iter()
                .filter_map(|p| ix.at.get(p).map(|&i| (i, p)))
                .max_by_key(|(i, _)| *i)
                .map(|(_, p)| p.clone());
        let cur = acl.packed_of(rec.local.get(ix));
        let base: Rc<Packed> = match &b {
            Some(b) => acl.packed_of(self.r.rec(b).local.get(ix)),
            None => Rc::new(Packed::empty()),
        };
        let cuts = |q: &Packed| State::cuts_of(ix, q);
        let d = diff_packed(ix, &cur, &base, &cuts);
        let (cf, bf) = (cur.forks.borrow(), base.forks.borrow());
        let (fs, fd) = map_delta(&cf.f, &bf.f);
        let (is, id) = map_delta(&cf.fi, &bf.fi);
        let st = PackedSt {
            d,
            b,
            f: (!fs.is_empty()).then_some(fs),
            fx: (!fd.is_empty()).then_some(fd),
            fi: (!is.is_empty()).then_some(is),
            fix: (!id.is_empty()).then_some(id),
            rf: set_delta(&cf.rf, &bf.rf),
            pc: set_delta(&cf.pc, &bf.pc),
        };
        let pool = rec.pool.as_ref().map(|pool| {
            // the pool of the latest parent by the same poster
            let pb =
                e.ap.iter()
                    .filter_map(|q| ix.at.get(q).map(|&i| (i, q)))
                    .filter(|(i, _)| poster(&ix.ev[*i]) == poster(e))
                    .max_by_key(|(i, _)| *i)
                    .map(|(_, q)| q.clone());
            let base: Vec<Id> = pb
                .as_ref()
                .and_then(|q| self.r.rec(q).pool.clone())
                .unwrap_or_default();
            let mut seen: Set<Id> = Set::default();
            let base: Vec<Id> = base
                .into_iter()
                .filter(|x| seen.insert(x.clone()))
                .collect();
            let add: Vec<Id> = pool.iter().filter(|x| !base.contains(x)).cloned().collect();
            let del: Vec<Id> = base.iter().filter(|x| !pool.contains(x)).cloned().collect();
            PoolDelta {
                b: pb,
                add: (!add.is_empty()).then_some(add),
                del: (!del.is_empty()).then_some(del),
            }
        });
        PackedRec {
            v: IMPL,
            k: rank_out(&rec.k),
            cls: rec.cls,
            self_d: rec.self_d,
            exempt: rec.exempt,
            depth: rec.depth,
            epoch: rec.epoch.clone(),
            pool,
            st,
        }
    }

    // ----- Wire checks -----

    /// The wire checks of events from a peer, in order: before the genesis only the genesis is
    /// judged, and a genesis among them gives the rules the rest are checked under.
    pub fn check_wires(&self, raws: &[Value]) -> Vec<Value> {
        let mut rules: Option<Value> = self.r.rules();
        raws.iter()
            .map(|raw| {
                let id = claimed_id2(raw);
                let genesis = raw.get("ev").and_then(|e| e.get("t")) == Some(&json!("genesis"));
                let numbered = rules.as_ref().is_some_and(Value::is_number);
                if !genesis && !numbered {
                    return json!({ "ok": false, "later": true, "id": id });
                }
                let v = match genesis {
                    true => wire_checks(raw, None, None, true),
                    false => wire_checks(raw, Some(&self.srv), rules.as_ref(), true),
                };
                match v {
                    Err(why) => rchat_p2p_proto::event1::refused_for(why.name(), id.as_deref()),
                    Ok(c) if genesis && *c.id != *self.srv => {
                        json!({ "ok": false, "later": false, "id": id })
                    }
                    Ok(c) => {
                        if genesis && !numbered {
                            rules = raw.get("c").and_then(|c| c.get("rules")).cloned();
                        }
                        json!({ "ok": true, "id": c.id, "wire": raw })
                    }
                }
            })
            .collect()
    }

    // ----- Receipt (the page checked the wire and that every ACL parent is held) -----

    pub fn receive_acl(&mut self, id: &str, w: &Value, now: f64) -> Received {
        let e = Rc::new(acl_ev(id, w));
        // A dropped event fetched again: admitted as it was.
        if self.r.acl.is_header(id) {
            let missing: Vec<Id> =
                e.ap.iter()
                    .filter(|p| self.r.acl.is_header(p))
                    .cloned()
                    .collect();
            if !missing.is_empty() || !self.r.refill(e.clone()) {
                return Received::P { missing };
            }
            self.changed();
            return self.out(&e, &Verdict::A);
        }
        if self.gone.contains_key(id) && self.r.admitted(id) {
            self.gone.remove(id);
            if self.trimmed.remove(id) {
                self.r.replace(e.clone());
                self.changed();
            }
            return self.out(&e, &Verdict::A);
        }
        self.dirty.insert(e.dev.clone());
        let unknown = self.r.unknown_rules;
        if (e.ts as f64) > now + self.hold_ms() && unknown.is_none() && &*e.t != "genesis" {
            let v = self.r.judge(e.clone());
            if matches!(v, Verdict::A) {
                return Received::H;
            }
            let out = self.out(&e, &v);
            self.bound(&e.id, &v);
            return out;
        }
        let v = self.r.receive(e.clone());
        if matches!(v, Verdict::A | Verdict::U(_)) {
            self.changed();
        }
        if matches!(v, Verdict::A)
            && let Some(run) = self.cp_run.as_mut()
        {
            run.prov_a.push((js::id(id), w.clone()));
        }
        let out = self.out(&e, &v);
        self.bound(&e.id, &v);
        out
    }

    /// The evaluator keeps no rejected or unknown-rules event: a rejected id is remembered (at
    /// most `acl.keepRejected`, by id only), an unknown-rules event only counted; a pending one
    /// the page holds.
    fn bound(&mut self, id: &Id, v: &Verdict) {
        match v {
            Verdict::R(_) => {
                self.r.forget(id, true);
                self.rejected.shift_remove(id);
                self.rejected.insert(id.clone());
                if self.rejected.len() as u64 > self.r.store.local.acl.keep_rejected {
                    let old = self.rejected.shift_remove_index(0).expect("one");
                    self.r.forget(&old, false);
                }
            }
            Verdict::U(_) => {
                self.unknown_count += 1;
                self.r.forget(id, false);
            }
            Verdict::P(_) => self.r.forget(id, false),
            _ => {}
        }
    }

    fn out(&self, e: &AclEv, v: &Verdict) -> Received {
        let prov = self.cp_run.is_some();
        match v {
            Verdict::A => Received::A {
                rec: Box::new(self.pack(e, &self.r.rec(&e.id))),
                aseq: self.r.acl.ix.at[&e.id],
                prov,
            },
            Verdict::R(why) => Received::R {
                why: why.clone(),
                prov,
            },
            Verdict::M(why) => Received::M { why: why.clone() },
            Verdict::U(rules) => Received::U { rules: *rules },
            Verdict::P(missing) => Received::P {
                missing: missing.clone(),
            },
        }
    }

    pub fn receive_content(&mut self, id: &str, w: &Value, now: f64) -> Received {
        let out = self.content_out(id, w, now);
        let Some(run) = self.cp_run.as_mut() else {
            return out;
        };
        match out {
            Received::C { .. } => {
                run.prov_c.insert(js::id(id));
                out
            }
            Received::R { why, .. } => Received::R { why, prov: true },
            out => out,
        }
    }

    fn message_timer(&self, m: &ContentEv, at: &State) -> u32 {
        if !matches!(&*m.t, "msg" | "fcopy") {
            return 0;
        }
        let Some(ch) = m.text("ch") else {
            return 0;
        };
        let f = at.facts(&self.r.acl.ix);
        let channel = f
            .channel(ch)
            .and_then(|c| c.get("disappear_seconds").and_then(Value::as_f64));
        let held = f.holds(&m.a);
        let roles: Vec<Option<f64>> = held
            .iter()
            .map(|r| {
                f.role_meta(r)
                    .and_then(|c| c.get("disappear_seconds").and_then(Value::as_f64))
            })
            .collect();
        post_timer(channel, roles)
    }

    fn content_out(&mut self, id: &str, w: &Value, now: f64) -> Received {
        if let Some(rules) = self.r.unknown_rules {
            return Received::U { rules };
        }
        let m = content_ev(id, w);
        let known = self.contents.contains_key(id);
        let missing: Vec<Id> =
            m.ap.iter()
                .filter(|p| !self.r.indexed(p))
                .cloned()
                .collect();
        if missing
            .iter()
            .any(|p| matches!(self.r.status.get(p), Some(Verdict::R(_))))
        {
            return Received::R {
                why: "parent".into(),
                prov: false,
            };
        }
        if !missing.is_empty() {
            return Received::P { missing };
        }
        let at = self.r.acl.content_state_of(&m.ap, &self.r.store);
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
        if let Err(why) = decide_content(&head, &past_of(&self.r.acl.ix, &m.ap), &at) {
            return Received::R { why, prov: false };
        }
        if m.ts as f64 > now + self.hold_ms() {
            return Received::H;
        }
        let timer = self.message_timer(&m, &at);
        let trimmed = trim_content(m);
        let receipt = receipt_of(&trimmed);
        let admitted = Received::C {
            timer,
            copy_receipt: receipt,
        };
        if known {
            return admitted;
        }
        let dev = trimmed.dev.clone();
        let m = self.note_content(trimmed);
        if let Some(cv) = self.cv.as_mut() {
            cv.add(&self.r.acl, &self.r.store, m);
        }
        self.dirty.insert(dev);
        admitted
    }

    pub(crate) fn note_content(&mut self, m: ContentEv) -> Rc<ContentEv> {
        let m = Rc::new(m);
        self.contents.insert(m.id.clone(), m.clone());
        let top = self.max_content.entry(m.dev.clone()).or_insert(-1);
        *top = (*top).max(m.seq);
        m
    }

    pub(crate) fn changed(&mut self) {
        self.evals += 1;
    }

    /// The content view, made or rebased for the current state.
    pub(crate) fn view(&mut self) {
        match &mut self.cv {
            None => {
                self.cv = Some(ContentView::new(
                    &self.r.acl,
                    &self.r.store,
                    self.contents.values().cloned(),
                ));
                self.cv_at = self.evals;
            }
            Some(cv) if self.cv_at != self.evals => {
                cv.rebase(&self.r.acl, &self.r.store);
                self.cv_at = self.evals;
            }
            Some(_) => {}
        }
    }

    /// The view's queries; `view()` first.
    pub(crate) fn vis(&self) -> Vis<'_> {
        self.cv
            .as_ref()
            .expect("the view is made first")
            .at(&self.r.acl, &self.r.store)
    }

    // ----- The current state, for the page -----

    fn summary_with(&mut self, memo: bool) -> Value {
        let st = self.r.state();
        let fe = self.r.acl.evaluation(&self.r.store);
        let ix = &self.r.acl.ix;
        let gone = &self.gone;
        let heads = self.heads(&|i| !gone.contains_key(&ix.ids[i]));
        let feb = fe.borrow();
        let src = SummarySource {
            ix,
            unknown_rules: self.r.unknown_rules,
            unknown_count: self.unknown_count,
            gone,
            state: &st,
            fe: &feb,
            heads,
            vouch_walk: self.r.store.local.acl.vouch_walk as usize,
        };
        let prev = match memo {
            true => self.sum_memo.as_ref(),
            false => None,
        };
        let (summary, next) = build_summary(&src, prev);
        if memo && let Some(next) = next {
            self.sum_memo = Some(next);
        }
        summary
    }

    /// The page's summary, kept between calls (reusing what nothing touched).
    pub fn summary(&mut self) -> Value {
        self.summary_with(true)
    }

    /// The same, worked out from scratch.
    pub fn fresh_summary(&mut self) -> Value {
        self.summary_with(false)
    }

    /// What changed since the page's copy (all of it the first time).
    pub fn delta(&mut self) -> Option<Value> {
        let cur = self.summary();
        let d = diff_summary(&self.sent, &cur);
        self.sent = cur;
        d
    }

    /// Forgets what the page holds (it reloads): the next delta is the whole state.
    pub fn reset_sent(&mut self) {
        self.sent = no_summary();
    }

    // ----- Honest events -----

    /// Maximal admitted ACL events among those `ok` keeps, newest first.
    pub(crate) fn heads(&self, ok: &dyn Fn(usize) -> bool) -> Vec<Id> {
        let ix = &self.r.acl.ix;
        let mut cov = vec![0u32; (ix.n + 31) >> 5];
        let mut out = Vec::new();
        for i in (0..ix.n).rev() {
            if !ok(i) || (cov[i >> 5] >> (i & 31)) & 1 == 1 {
                continue;
            }
            out.push(ix.ids[i].clone());
            ix.or_anc(&mut cov, i);
        }
        out
    }

    /// Parents and chain fields for an event of ours: the citable heads, at most the agreed
    /// number, newest first, with our device's last ACL event in their closure; the
    /// identity-chain position of an identity op; the remover's watermark of a kick, ban,
    /// revoke or leave over every live device of its target.
    pub fn plan(&mut self, q: &PlanReq) -> Value {
        let ix = &self.r.acl.ix;
        if ix.genesis.is_none() {
            return json!({ "ap": [], "ts": 0, "aclSeq": -1, "seq": -1 });
        }
        let st = self.r.state();
        let fe = self.r.acl.evaluation(&self.r.store);
        let ix = &self.r.acl.ix;
        let f = st.facts(ix);
        let max = max_parents(&self.r.store.lim);
        let own = ix
            .by_dev
            .get(&*q.dev)
            .map_or(crate::reach::EMPTY, Vec::as_slice);
        let mine = own
            .iter()
            .copied()
            .fold(None, |m: Option<usize>, i| match m {
                Some(m) if ix.ev[i].seq <= ix.ev[m].seq => Some(m),
                _ => Some(i),
            });
        let mut ap: Vec<Id> = {
            let fe = fe.borrow();
            let forks = fe.eq.forks.borrow();
            let citable = |i: usize| {
                if !fe.in_s(i) {
                    return false;
                }
                let e = &ix.ev[i];
                // our own chain, and an upgrade even in X (it freezes the old server)
                if *e.dev == *q.dev || &*e.t == "upgrade" {
                    return true;
                }
                if fe.eq.x[i] == 1
                    || fe.eq.tail[i] == 1
                    || fe.eq.candidate_in(ix, i, ForkRef::of(&forks))
                {
                    return false;
                }
                f.mem(&e.a) || Some(i) == ix.genesis || (&*e.t == "leave" && fe.is_eff_i(i))
            };
            match &q.ap {
                Some(ap) => ap
                    .iter()
                    .filter(|id| self.r.admitted(id))
                    .take(max)
                    .cloned()
                    .collect(),
                None => self.heads(&citable).into_iter().take(max).collect(),
            }
        };
        if let Some(mine) = mine {
            let (bits, _) = ix.closure(&ap);
            if (bits[mine >> 5] >> (mine & 31)) & 1 == 0 {
                if ap.len() >= max {
                    ap.truncate(max - 1);
                }
                ap.push(ix.ids[mine].clone());
            }
        }
        let ts = ap
            .iter()
            .map(|p| ix.ev[ix.at[p]].ts)
            .max()
            .unwrap_or(0)
            .max(0);
        let acl_seq = mine.map_or(-1, |m| ix.ev[m].seq);
        let seq = acl_seq.max(self.max_content.get(&*q.dev).copied().unwrap_or(-1));
        let mut plan = json!({ "ap": ids_json(&ap), "ts": ts, "aclSeq": acl_seq, "seq": seq });
        if let Some(m) = mine {
            plan["aprev"] = json!(&*ix.ids[m]);
        }
        if q.l == 'c' {
            return plan;
        }
        if q.t == "chcfg" {
            plan["remaining"] = json!(acl_remaining(ix, &ap, &q.a, &q.dev));
        }
        let at = self.r.acl.state_of(&ap, &self.r.store);
        let ix = &self.r.acl.ix;
        let af = at.facts(ix);
        let probe = AclEv {
            id: js::blank(),
            t: js::id(&q.t),
            a: js::id(&q.a),
            relay: None,
            dev: js::id(&q.dev),
            seq: 0,
            ap: ap.clone(),
            aprev: None,
            iprev: None,
            ts,
            c: Rc::default(),
            ikh: None,
        };
        if id_op(&probe, Some(&*af)) {
            let fi = at.forks().borrow().fi.clone();
            let h = identity_head(&q.a, &past_of(ix, &ap), q.t == "primary_rotate", Some(&fi));
            if let Some(ip) = h.iprev {
                plan["iprev"] = json!(&*ip);
            }
        }
        let target = match q.t.as_str() {
            "kick" | "ban" => q.to.clone(),
            "revoke" if q.to.as_deref() != Some(&q.a) => q.to.clone(),
            "leave" | "revoke" => Some(q.a.clone()),
            _ => None,
        };
        if let Some(target) = target {
            let mut seen = JsonMap::new();
            for v in af.devs(&target).iter().flat_map(|d| d.iter()) {
                seen.insert(v.to_string(), json!(self.max_seq(v)));
            }
            plan["seen"] = Value::Object(seen);
        }
        // A device revocation's watermark: the highest seq of that device held here.
        if q.t == "device_revoke"
            && let Some(to) = &q.to
        {
            plan["seen"] = json!({ to: self.max_seq(to) });
        }
        // A rotation's watermark covers every device of its identity that its past introduces.
        if q.t == "primary_rotate" {
            let mut seen = JsonMap::new();
            let (bits, _) = ix.closure(&ap);
            for &x in ix
                .intro_by
                .get(&*q.a)
                .map_or(crate::reach::EMPTY, Vec::as_slice)
            {
                if (bits[x >> 5] >> (x & 31)) & 1 == 1 {
                    for v in introduces(&ix.ev[x]) {
                        if *v != *q.dev {
                            seen.insert(v.to_string(), json!(self.max_seq(&v)));
                        }
                    }
                }
            }
            plan["seen"] = Value::Object(seen);
        }
        plan
    }

    /// The highest seq of device v this replica holds, ACL or content (-1: none).
    pub fn max_seq(&self, v: &str) -> i64 {
        let ix = &self.r.acl.ix;
        let mut m = self.max_content.get(v).copied().unwrap_or(-1);
        for &i in ix.by_dev.get(v).map_or(crate::reach::EMPTY, Vec::as_slice) {
            m = m.max(ix.ev[i].seq);
        }
        m
    }

    // ----- Rendering and serving -----

    pub fn follow_reports(&mut self, versions: &Map<String, String>) -> Value {
        self.view();
        Value::Object(self.vis().follow_reports(versions).into_iter().collect())
    }

    /// Content: whether and how it shows. An ACL event (a join or leave line): shown while a
    /// grant is live or a deny is effective.
    pub fn display(&mut self, ids: &[Id], me: Option<&str>) -> Vec<Value> {
        self.view();
        let store_writes = self.r.state().facts(&self.r.acl.ix).store_writes();
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let v = self.vis();
        let ix = &self.r.acl.ix;
        ids.iter()
            .map(|id| {
                let Some(m) = self.cv.as_ref().and_then(|cv| cv.by_id(id)).cloned() else {
                    let Some(&i) = ix.at.get(id) else {
                        return Value::Null;
                    };
                    let e = &ix.ev[i];
                    // A ban of someone who wasn't a member removes nobody from the member list.
                    let ok = (match ix.is_d[i] {
                        true => fe.is_eff_i(i),
                        false => !fe.is_void_i(i),
                    }) && (&*e.t != "ban"
                        || e.c.get("to").and_then(Value::as_str).is_some_and(|to| {
                            ix.rec[i].local.get(ix).facts(ix).mem(to)
                        }));
                    let reactions: Vec<Value> = match ok {
                        true => v
                            .line_reactions(i)
                            .iter()
                            .map(|r| json!({ "id": &*r.id, "a": &*r.a, "key": key_text(r) }))
                            .collect(),
                        false => Vec::new(),
                    };
                    let mut out = json!({
                        "hidden": if ok { Value::Null } else { Hidden::Cut { at: ix.k(i).clone() }.json_stored() },
                        "edit": null,
                        "reactions": reactions,
                        "pin": null,
                        "everyone": false,
                    });
                    if &*e.t == "store" {
                        out["store"] = json!(store_writes.contains(&**id));
                    }
                    return out;
                };
                if let Some(hidden) = v.hidden(&m) {
                    let mut out = json!({
                        "hidden": hidden.json_stored(), "edit": null, "reactions": [], "pin": null,
                        "everyone": false,
                    });
                    if &*m.t == "fcopy"
                        && hidden.why() == "redacted"
                        && let Some(f) = v.follow_label(&m)
                    {
                        out["follow"] = f.json();
                    }
                    return out;
                }
                let pin = v.pin_of(&m);
                let [body, alts, cards] = v.edits_of(&m);
                let edit = body.as_ref().map(|b| b.id.clone());
                let mut out = json!({
                    "hidden": null,
                    "edit": edit.as_deref(),
                    "reactions": v.reactions(&m).iter().map(|r| json!({ "id": &*r.id, "a": &*r.a, "key": key_text(r) })).collect::<Vec<_>>(),
                    "pin": pin.as_ref().map(|p| json!({ "id": &*p.id, "on": p.field("on") == Some(&json!(true)) })),
                    "everyone": v.mentions_everyone(&m),
                });
                // Forum posts are projected here because the Rust host is the source used by
                // the web server and workers. Keep this bounded projection in sync with the
                // TypeScript forum reader for roots and vote counters.
                if &*m.t == "msg"
                    && !m.field("thread").is_some_and(|t| t.is_string() || t == &json!(true))
                    && let Some(ch) = m.text("ch")
                    && let Some(channel) = self.r.state().facts(ix).channel(ch)
                    && channel.get("kind").and_then(Value::as_str) == Some("forum")
                    && let Some(options) = self.r.state().facts(ix).forum(ch)
                {
                    let c = m.c.as_ref().expect("a visible message has content");
                    let title = c
                        .get("title")
                        .and_then(Value::as_str)
                        .or_else(|| c.get("body").and_then(Value::as_str))
                        .unwrap_or("");
                    let ptype = c
                        .get("ptype")
                        .and_then(Value::as_str)
                        .or_else(|| options.get("default_type").and_then(Value::as_str))
                        .unwrap_or("discussion");
                    let tags = c
                        .get("tags")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let body = c.get("body").and_then(Value::as_str).unwrap_or("");
                    let has = json!({
                        "text": !body.trim().is_empty(),
                        "link": body.contains("http://") || body.contains("https://"),
                        "attachment": c.get("att").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) || c.get("fwd").is_some(),
                        "media": false,
                        "poll": c.get("poll").is_some(),
                    });
                    let mut post_pin = Value::Null;
                    let mut post_next = 1_i64;
                    let mut post_seen: Vec<Value> = Vec::new();
                    let mut edits: Vec<Rc<ContentEv>> = self
                        .cv
                        .as_ref()
                        .expect("view made")
                        .aimed(&m.id)
                        .iter()
                        .filter(|op| {
                            &*op.t == "fpost"
                                && op.text("ch") == Some(ch)
                                && v.hidden(op).is_none()
                                && v.after(&m, op)
                        })
                        .cloned()
                        .collect();
                    edits.sort_by(|a, b| {
                        let av = a.field("v").and_then(Value::as_i64).unwrap_or(0);
                        let bv = b.field("v").and_then(Value::as_i64).unwrap_or(0);
                        av.cmp(&bv)
                            .then_with(|| a.ts.cmp(&b.ts))
                            .then_with(|| js::cmp(&a.id, &b.id))
                    });
                    for op in edits {
                        let Some(version) = op.field("v").and_then(Value::as_i64) else {
                            continue;
                        };
                        let Some(fields) = op.field("f").and_then(Value::as_object) else {
                            continue;
                        };
                        let st = v.state_of(&op);
                        let f = st.facts(ix);
                        let actor = &op.a;
                        let moderator = may_pin(&*f, actor, ch, f.rules());
                        if !f.mem(actor) || !can_send(&*f, actor, ch, f.rules()) {
                            continue;
                        }
                        let mut changed = false;
                        if moderator
                            && let Some(pin) = fields.get("pin")
                            && (pin.is_null()
                                || pin
                                    .as_i64()
                                    .is_some_and(|position| (0..5).contains(&position)))
                        {
                            post_pin = pin.clone();
                            changed = true;
                        }
                        if changed {
                            post_next = post_next.max(version.saturating_add(1));
                            post_seen.push(json!(&*op.id));
                        }
                    }
                    let mut latest: HashMap<String, (i64, i64, String, Id, i64)> = HashMap::new();
                    for mark in self.cv.as_ref().expect("view made").aimed(&m.id) {
                        if &*mark.t != "vote" || v.hidden(mark).is_some() {
                            continue;
                        }
                        let Some(value) = mark.field("val").and_then(Value::as_i64) else {
                            continue;
                        };
                        if !matches!(value, -1..=1) {
                            continue;
                        }
                        let version = mark.field("v").and_then(Value::as_i64).unwrap_or(0);
                        let key = mark.a.to_string();
                        let replace = latest.get(&key).is_none_or(|old| {
                            version > old.0
                                || (version == old.0
                                    && (mark.ts > old.1
                                        || (mark.ts == old.1 && js::lt(&old.2, &mark.id))))
                        });
                        if replace {
                            latest.insert(
                                key,
                                (version, mark.ts, mark.id.to_string(), mark.a.clone(), value),
                            );
                        }
                    }
                    let mode = options.get("votes").and_then(Value::as_str).unwrap_or("off");
                    let author = &m.a;
                    let mut ups = 0;
                    let mut downs = 0;
                    let mut mine = 0;
                    let mut next = 1;
                    for (version, _, _, actor, raw) in latest.values() {
                        next = next.max(version + 1);
                        if actor == author {
                            continue;
                        }
                        let shown = if mode == "off" || (mode == "up" && *raw < 0) {
                            0
                        } else {
                            *raw
                        };
                        if shown == 1 {
                            ups += 1;
                        } else if shown == -1 {
                            downs += 1;
                        }
                        if me == Some(actor) {
                            mine = shown;
                        }
                    }
                    out["forum"] = json!({
                        "post": {
                            "state": {
                                "author": &*m.a,
                                "title": title,
                                "ptype": ptype,
                                "tags": tags,
                                "answer": null,
                                "pin": post_pin,
                                "faq": null,
                                "closed": if c.get("allow_replies") == Some(&Value::Bool(false)) { json!({"by": &*m.a}) } else { Value::Null },
                                "locked": false,
                                "archived": false,
                                "wiki": false,
                                "slow": options.get("reply_slowmode").and_then(Value::as_i64).unwrap_or(0),
                            },
                            "has": has,
                            "next": post_next,
                            "seen": post_seen,
                            "held": null,
                            "wikiEdit": null,
                            "editor": null,
                        },
                        "votes": { "ups": ups, "downs": downs, "mine": mine, "next": next },
                    });
                }
                let polls = v.poll_effects(&m);
                if !polls.is_empty() {
                    out["pollEffects"] = ids_json(&polls);
                }
                if let Some(hook) = v.hook_of(&m) {
                    out["hook"] = hook;
                }
                if let Some(g) = v.guest_of(&m).filter(|g| !g.is_empty()) {
                    out["guest"] = json!(g);
                }
                if &*m.t == "fcopy"
                    && let Some(f) = v.follow_label(&m)
                {
                    out["follow"] = f.json();
                }
                if &*m.t == "fstate"
                    && let Some((id, version, state)) = v.follow_status(&m)
                {
                    out["followStatus"] = json!({ "id": id, "version": version, "state": state });
                }
                if let Some(p) = v.publication(&m) {
                    out["publication"] = p.json();
                }
                if let Some(g) = v.group_rights(&m) {
                    out["groups"] = g.json();
                }
                if let Some(p) = v.preview_choice(&m) {
                    out["previewChoice"] = json!({ "id": &*p.id, "hidden": p.hidden });
                }
                let removed = v.removed_cards(&m);
                if !removed.is_empty() {
                    out["removedCards"] = json!(removed);
                }
                if let Some(c) = cards.filter(|c| Some(&c.id) != edit.as_ref()) {
                    out["cardEdit"] = json!(&*c.id);
                }
                if let Some(a) = alts.filter(|a| Some(&a.id) != edit.as_ref()) {
                    out["altEdit"] = json!(&*a.id);
                }
                if &*m.t == "pin" {
                    let st = self.r.acl.content_state_of(&m.ap, &self.r.store);
                    out["pins"] = json!(may_pin(&*st.facts(ix), &m.a, m.text("ch").unwrap_or(""), None));
                }
                out
            })
            .collect()
    }

    /// Which of `ids` belong to X's history under history `joined`.
    pub fn history(&mut self, x: &str, ids: &[Id]) -> Vec<bool> {
        self.view();
        let st = self.r.state();
        let fe = self.r.acl.evaluation(&self.r.store);
        let fe = fe.borrow();
        let ix = &self.r.acl.ix;
        let f = st.facts(ix);
        let v = self.vis();
        let setting = f.setting().and_then(|s| s.get("history").cloned());
        let joined = setting.as_ref().is_some_and(|h| *h != json!("shared"));
        let mut whole: HashMap<String, bool> = HashMap::new();
        let mut reads = |ch: Option<&str>| {
            let Some(ch) = ch else {
                return false;
            };
            *whole
                .entry(ch.to_string())
                .or_insert_with(|| reads_history(&*f, x, ch, joined, None))
        };
        let rem = ix.rem_ev.get(x).map_or(crate::reach::EMPTY, Vec::as_slice);
        let joins: Vec<usize> = ix
            .mem_ev
            .get(x)
            .map_or(crate::reach::EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&g| {
                fe.in_s(g)
                    && !fe.is_void_i(g)
                    && rem
                        .iter()
                        .all(|&r| !fe.in_s(r) || !fe.is_eff_i(r) || ix.before(r, g))
            })
            .collect();
        let acl_in_history =
            |i: usize| &*ix.ev[i].a == x || joins.iter().any(|&g| g == i || ix.has(i, g));
        let rules = rules_of(f.rules());
        ids.iter()
            .map(|id| {
                let Some(m) = self.cv.as_ref().and_then(|cv| cv.by_id(id)).cloned() else {
                    return ix.at.get(id).is_some_and(|&i| acl_in_history(i));
                };
                let t = m.text("target");
                // System lines use the room's history floor, even with Read history here.
                let line = match (&*m.t, t) {
                    ("react", Some(t)) => ix.at.get(t).copied(),
                    _ => None,
                };
                if line.is_some_and(|l| !acl_in_history(l)) {
                    return false;
                }
                if rules >= RULES_HISTORY && reads(m.text("ch")) {
                    return true;
                }
                if !v.in_history(&m, x) {
                    return false;
                }
                if t.is_none() || &*m.t == "redact" || line.is_some() {
                    return true;
                }
                self.cv
                    .as_ref()
                    .and_then(|cv| cv.by_id(t.unwrap_or("")))
                    .is_some_and(|tm| v.in_history(tm, x))
            })
            .collect()
    }

    /// ACL backfill: the admitted events in C(from) that are not in C(have), oldest first.
    pub fn acl_diff(&self, from: &[Id], have: &[Id], limit: usize) -> Vec<Id> {
        let ix = &self.r.acl.ix;
        let h_set = self.r.acl.headers(&self.r.store);
        // held events; a header the peer has stands for the held events in its past
        let f: Vec<Id> = from
            .iter()
            .filter(|id| self.r.indexed(id))
            .cloned()
            .collect();
        if f.is_empty() {
            return Vec::new();
        }
        let h: Vec<Id> = have
            .iter()
            .flat_map(|id| {
                if self.r.indexed(id) {
                    return vec![id.clone()];
                }
                match h_set
                    .as_ref()
                    .and_then(|hs| hs.at.get(id).map(|&k| (hs, k)))
                {
                    Some((hs, k)) => hs.list[k].fr.iter().map(|&x| ix.ids[x].clone()).collect(),
                    None => Vec::new(),
                }
            })
            .collect();
        let (want, _) = ix.closure(&f);
        let (got, _) = ix.closure(&h);
        ix.ids[..ix.n]
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let (w, b) = (i >> 5, 1u32 << (i & 31));
                want[w] & b != 0 && got.get(w).copied().unwrap_or(0) & b == 0
            })
            .take(limit)
            .map(|(_, id)| id.clone())
            .collect()
    }

    /// Whether `ik` outranks `other` in the current state (the page's kick and ban buttons).
    pub fn outranks(&mut self, ik: &str, other: &str) -> bool {
        let st = self.r.state();
        outranks_in(&*st.facts(&self.r.acl.ix), ik, other)
    }

    /// The time of `a`'s latest held message in `ch` (slow mode), or none.
    pub fn last_sent(&mut self, a: &str, ch: &str) -> Option<i64> {
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return None;
        }
        self.view();
        self.vis().last_in(a, ch)
    }

    /// Whether `ik` may be sent content of these channels; '': content of no channel; none: a
    /// copy without its body, which goes only to those who can view every channel.
    pub fn viewable(&mut self, ik: &str, chs: &[Option<String>]) -> Vec<bool> {
        if self.r.acl.ix.genesis.is_none() || self.r.unknown_rules.is_some() {
            return chs.iter().map(|_| false).collect();
        }
        let st = self.r.state();
        let f = st.facts(&self.r.acl.ix);
        let mut every: Option<bool> = None;
        chs.iter()
            .map(|ch| match ch {
                None => *every.get_or_insert_with(|| {
                    f.channel_list().iter().all(|(id, c)| {
                        c.get("gone") == Some(&json!(true)) || can_view(&*f, ik, id, None)
                    })
                }),
                Some(ch) => ch.is_empty() || can_view(&*f, ik, ch, None),
            })
            .collect()
    }

    /// The current state's statuses and fork points, in the stored form: X, tail, effective
    /// denies, void events, cuts with their strata, and F, FI, RF, PC.
    pub fn sets(&self) -> Value {
        let st = self.r.state();
        let ix = &self.r.acl.ix;
        let list = |s: Status| ids_json(st.all(ix, s).iter());
        let forks = st.forks();
        let forks = forks.borrow();
        let pairs =
            |m: &Map<Id, i64>| Value::Array(m.iter().map(|(k, v)| json!([&**k, v])).collect());
        json!({
            "X": list(Status::X),
            "tail": list(Status::Tail),
            "eff": list(Status::Eff),
            "void": list(Status::Void),
            "cut": Value::Array(st.cuts(ix).iter().map(|(id, r)| json!([&**id, rank_json(&rank_out(r))])).collect()),
            "F": pairs(&forks.f),
            "FI": pairs(&forks.fi),
            "RF": ids_json(forks.rf.iter()),
            "PC": ids_json(forks.pc.iter()),
        })
    }

    /// Whether `next` (an adopted checkpoint) may take this room's place: this holds no content
    /// and nothing of the ACL that `next` doesn't hold.
    pub fn replaceable_by(&self, next: &AclRoom) -> bool {
        self.contents.is_empty() && self.r.order.iter().all(|id| next.r.admitted(id))
    }

    pub fn verify_state(&self) -> Option<Value> {
        self.cp_run
            .as_ref()
            .map(|run| run.state.clone())
            .or_else(|| self.cp_end.clone())
    }

    pub fn checkpoint_refusal(why: CpRefusal) -> Value {
        json!(why.as_str())
    }
}

fn key_text(r: &ContentEv) -> String {
    match r.field("key") {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "undefined".into(),
    }
}

impl Hidden {
    /// As the page stores it: a cut's stratum as a rank in the stored form.
    pub fn json_stored(&self) -> Value {
        match self {
            Hidden::Cut { at } => json!({ "why": "cut", "at": rank_json(&rank_out(at)) }),
            h => h.json(),
        }
    }
}
