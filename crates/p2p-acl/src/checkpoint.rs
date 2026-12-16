//! The checkpoint artifact: what an owner's device signs so a joiner can show a server's state
//! before it has admitted the history itself. It changes no rule and no result. Every event of
//! C(frontier) travels with its admission record and its admission state St(e), packed as the
//! difference from the frontier state on B(e) (the frontier state travels once). That form is the
//! same on every honest replica whatever order it admitted the events in, so the signer builds it
//! per checkpoint from its recorded states, and verification compares only in this form. Ids
//! travel as positions in the id order of C(frontier), as deltas.

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;

use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::{b64u, from_b64u};
use rchat_p2p_proto::event2::identity_texts;
use rchat_p2p_proto::keys::{
    KeyPair, hybrid_key_of, hybrid_sign, is_hybrid_sig, is_key_id, pin_digest, sign, verify,
    verify_hybrid_sig,
};
use serde_json::{Map as JsonMap, Value};

use crate::admit::AclReplica;
use crate::cache::AclState;
use crate::equivocation::Forks;
use crate::js::{self, Id};
use crate::packed::{Bits, CB, CW, Ords, Packed, bits_in, ord_rank, ords_in, token};
use crate::reach::{Ix, Map, Set};
use crate::rules::{AclEv, Cls, Ctx, Local, Rank, Rec, quantum_rules, rkey};
use crate::state::{EvalResult, Kind, State};

pub const CHECKPOINT_TAG: &str = "rchat-p2p-checkpoint2\0";

/// St(e) packed against the frontier state: the positions of B(e) whose membership in each set
/// differs from the frontier state's (deltas), and St(e)'s fork maps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpPacked {
    pub v: Vec<u64>,
    pub e: Vec<u64>,
    pub x: Vec<u64>,
    pub rf: Vec<u64>,
    pub pc: Vec<u64>,
    pub f: Vec<(Id, f64)>,
    pub fi: Vec<(Id, f64)>,
}

/// The frontier state's sets (deltas of positions), carried once; cuts as (position, rank key).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpFront {
    pub void: Vec<u64>,
    pub eff: Vec<u64>,
    pub x: Vec<u64>,
    pub rf: Vec<u64>,
    pub pc: Vec<u64>,
    pub tail: Vec<u64>,
    pub cut: Vec<(i64, String)>,
}

/// An event's admission record without its admission state. Infinite ranks travel as ±2^53.
#[derive(Clone, Debug, PartialEq)]
pub struct CpRecord {
    pub k: Rank,
    pub cls: Cls,
    pub self_d: bool,
    pub exempt: bool,
    pub depth: i64,
    pub epoch: Id,
    pub pool: Option<Vec<Id>>,
}

/// What the signer signs (version 2).
#[derive(Clone, Debug, PartialEq)]
pub struct CheckpointBody {
    pub srv: Id,
    /// The heads of C(frontier), sorted, and |C(frontier)|.
    pub frontier: Vec<Id>,
    pub count: i64,
    /// Digests: of (id, record, packed St(e)) over C(frontier) in id order; of the frontier
    /// state's sets; of the kept headers; of the summary of Eval(C(frontier)).
    pub recs: String,
    pub front: String,
    pub hdrs: String,
    pub sum: String,
    /// The signer's evaluator version: a difference across versions is a bug report.
    pub imp: i64,
    pub signer: Id,
    pub dev: Id,
}

/// A checkpoint signed by the owner's device, and in a server of rules 6 by the owner's
/// identity: its hybrid signature and key, whose digest is the owner's genesis entry `ikd`.
#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub body: CheckpointBody,
    pub sig: String,
    pub isig: Option<String>,
    pub ikh: Option<String>,
}

/// What travels to a joiner: the checkpoint, the events in an order they can be admitted in, and
/// by position in id order: the ids, each one's record and packed state; the frontier state.
#[derive(Clone, Debug, PartialEq)]
pub struct Transfer<W = Value> {
    pub cp: Checkpoint,
    pub events: Vec<W>,
    pub ids: Vec<Id>,
    pub recs: Vec<CpRecord>,
    pub packed: Vec<CpPacked>,
    pub front: CpFront,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Digests {
    pub recs: String,
    pub front: String,
    pub hdrs: String,
}

/// The signer's pass, before signing: the transfer without its signature and events (`order`:
/// the ids in the signer's admission order).
#[derive(Clone, Debug, PartialEq)]
pub struct CpForm {
    pub frontier: Vec<Id>,
    pub count: usize,
    pub order: Vec<Id>,
    pub ids: Vec<Id>,
    pub recs: Vec<CpRecord>,
    pub packed: Vec<CpPacked>,
    pub front: CpFront,
    pub digests: Digests,
}

const BIG: f64 = 9_007_199_254_740_992.0;

pub fn rank_out(r: &Rank) -> Rank {
    let p = r.0;
    let p = if p == f64::INFINITY {
        BIG
    } else if p == f64::NEG_INFINITY {
        -BIG
    } else {
        p
    };
    Rank(p, r.1.clone())
}

pub fn rank_in(r: &Rank) -> Rank {
    let p = r.0;
    let p = if p == BIG {
        f64::INFINITY
    } else if p == -BIG {
        f64::NEG_INFINITY
    } else {
        p
    };
    Rank(p, r.1.clone())
}

fn digest(s: &str) -> String {
    b64u(&sha256(s.as_bytes()))
}

/// Positions as deltas, and back.
pub fn deltas(mut ps: Vec<u64>) -> Vec<u64> {
    ps.sort_unstable();
    let mut prev = 0;
    ps.into_iter()
        .enumerate()
        .map(|(i, p)| {
            let d = if i == 0 { p } else { p - prev };
            prev = p;
            d
        })
        .collect()
}

pub fn undeltas(ds: &[u64]) -> Vec<u64> {
    let mut at = 0u64;
    ds.iter()
        .map(|&d| {
            at = at.saturating_add(d);
            at
        })
        .collect()
}

// ----- JSON text, as the client's `JSON.stringify` writes it -----

fn jstr(s: &str) -> String {
    serde_json::to_string(s).expect("a string")
}

fn jlist<T>(xs: &[T], f: impl Fn(&T) -> String) -> String {
    let items: Vec<String> = xs.iter().map(f).collect();
    format!("[{}]", items.join(","))
}

fn jnums(xs: &[u64]) -> String {
    jlist(xs, u64::to_string)
}

fn jpairs(xs: &[(Id, f64)]) -> String {
    jlist(xs, |(k, v)| format!("[{},{}]", jstr(k), js::num(*v)))
}

fn jids(xs: &[Id]) -> String {
    jlist(xs, |x| jstr(x))
}

fn cls_text(c: Cls) -> &'static str {
    match c {
        Cls::G => "G",
        Cls::D => "D",
        Cls::R => "R",
        Cls::A => "A",
    }
}

impl CpRecord {
    pub fn json(&self) -> String {
        let CpRecord {
            k,
            cls,
            self_d,
            exempt,
            depth,
            epoch,
            pool,
        } = self;
        format!(
            "{{\"k\":[{},{}],\"cls\":\"{}\",\"self\":{self_d},\"exempt\":{exempt},\"depth\":{depth},\"epoch\":{},\"pool\":{}}}",
            js::num(k.0),
            jstr(&k.1),
            cls_text(*cls),
            jstr(epoch),
            pool.as_ref().map_or("null".into(), |p| jids(p)),
        )
    }

    fn key(&self) -> String {
        let CpRecord {
            k,
            cls,
            self_d,
            exempt,
            depth,
            epoch,
            pool,
        } = self;
        format!(
            "[{},\"{}\",{self_d},{exempt},{depth},{},{}]",
            jstr(&rkey(k)),
            cls_text(*cls),
            jstr(epoch),
            pool.as_ref().map_or("null".into(), |p| jids(p)),
        )
    }
}

impl CpPacked {
    pub fn json(&self) -> String {
        let CpPacked {
            v,
            e,
            x,
            rf,
            pc,
            f,
            fi,
        } = self;
        format!(
            "{{\"v\":{},\"e\":{},\"x\":{},\"rf\":{},\"pc\":{},\"F\":{},\"FI\":{}}}",
            jnums(v),
            jnums(e),
            jnums(x),
            jnums(rf),
            jnums(pc),
            jpairs(f),
            jpairs(fi),
        )
    }

    fn key(&self) -> String {
        let CpPacked {
            v,
            e,
            x,
            rf,
            pc,
            f,
            fi,
        } = self;
        format!(
            "[{},{},{},{},{},{},{}]",
            jnums(v),
            jnums(e),
            jnums(x),
            jnums(rf),
            jnums(pc),
            jpairs(f),
            jpairs(fi),
        )
    }
}

impl CpFront {
    pub fn json(&self) -> String {
        let CpFront {
            void,
            eff,
            x,
            rf,
            pc,
            tail,
            cut,
        } = self;
        format!(
            "{{\"void\":{},\"eff\":{},\"X\":{},\"RF\":{},\"PC\":{},\"tail\":{},\"cut\":{}}}",
            jnums(void),
            jnums(eff),
            jnums(x),
            jnums(rf),
            jnums(pc),
            jnums(tail),
            jlist(cut, |(p, k)| format!("[{p},{}]", jstr(k))),
        )
    }
}

impl Checkpoint {
    pub fn json(&self) -> String {
        let Checkpoint {
            body,
            sig,
            isig,
            ikh,
        } = self;
        let CheckpointBody {
            srv,
            frontier,
            count,
            recs,
            front,
            hdrs,
            sum,
            imp,
            signer,
            dev,
        } = body;
        let mut out = format!(
            "{{\"v\":2,\"srv\":{},\"frontier\":{},\"count\":{count},\"recs\":{},\"front\":{},\"hdrs\":{},\"sum\":{},\"impl\":{imp},\"signer\":{},\"dev\":{},\"sig\":{}",
            jstr(srv),
            jids(frontier),
            jstr(recs),
            jstr(front),
            jstr(hdrs),
            jstr(sum),
            jstr(signer),
            jstr(dev),
            jstr(sig),
        );
        if let Some(isig) = isig {
            out += &format!(",\"isig\":{}", jstr(isig));
        }
        if let Some(ikh) = ikh {
            out += &format!(",\"ikh\":{}", jstr(ikh));
        }
        out + "}"
    }
}

impl Transfer<Value> {
    pub fn json(&self) -> String {
        let Transfer {
            cp,
            events,
            ids,
            recs,
            packed,
            front,
        } = self;
        format!(
            "{{\"cp\":{},\"events\":{},\"ids\":{},\"recs\":{},\"packed\":{},\"front\":{}}}",
            cp.json(),
            jlist(events, |e| e.to_string()),
            jids(ids),
            jlist(recs, CpRecord::json),
            jlist(packed, CpPacked::json),
            front.json(),
        )
    }
}

impl CpForm {
    /// The form's ids, records, packed states and frontier state as the signer's pass lists them
    /// (admission order first).
    pub fn json(&self) -> String {
        format!(
            "[{},{},{},{},{}]",
            jids(&self.order),
            jids(&self.ids),
            jlist(&self.recs, CpRecord::json),
            jlist(&self.packed, CpPacked::json),
            self.front.json(),
        )
    }
}

pub fn record_of(r: &Rec) -> CpRecord {
    let Rec {
        k,
        cls,
        self_d,
        exempt,
        depth,
        epoch,
        local: _,
        pool,
    } = r;
    CpRecord {
        k: rank_out(k),
        cls: *cls,
        self_d: *self_d,
        exempt: *exempt,
        depth: *depth,
        epoch: epoch.clone(),
        pool: pool.clone(),
    }
}

pub fn same_entry(a: &CpRecord, ap: &CpPacked, b: &CpRecord, bp: &CpPacked) -> bool {
    a.key() == b.key() && ap.key() == bp.key()
}

/// The records digest: by position in id order, each event's id and its wire's signature (so
/// the signer answers for every wire it serves), record and packed state.
pub fn recs_digest(ids: &[Id], sigs: &[String], recs: &[CpRecord], packed: &[CpPacked]) -> String {
    let mut text = String::new();
    for (((id, sig), r), p) in ids.iter().zip(sigs).zip(recs).zip(packed) {
        text += &format!("{id}:{sig}={}|{}\n", r.key(), p.key());
    }
    digest(&text)
}

pub fn front_digest(f: &CpFront) -> String {
    digest(&f.json())
}

pub fn hdrs_digest(ids: &[Id]) -> String {
    let mut ids = ids.to_vec();
    ids.sort_by(|a, b| js::cmp(a, b));
    digest(&jids(&ids))
}

pub fn sum_digest(canonical: &str) -> String {
    digest(canonical)
}

/// The bytes signed: the tag, then the content in a fixed order.
pub fn signed_bytes(c: &CheckpointBody) -> Vec<u8> {
    let CheckpointBody {
        srv,
        frontier,
        count,
        recs,
        front,
        hdrs,
        sum,
        imp,
        signer,
        dev,
    } = c;
    format!(
        "{CHECKPOINT_TAG}[2,{},{},{count},{},{},{},{},{imp},{},{}]",
        jstr(srv),
        jids(frontier),
        jstr(recs),
        jstr(front),
        jstr(hdrs),
        jstr(sum),
        jstr(signer),
        jstr(dev),
    )
    .into_bytes()
}

/// A checkpoint signed by the owner's device `dk`, and from rules 6 by the owner's identity `ik`.
pub fn sign_checkpoint(
    body: CheckpointBody,
    ik: &KeyPair,
    dk: &KeyPair,
    rules: Option<i64>,
) -> Checkpoint {
    let bytes = signed_bytes(&body);
    let sig = b64u(&sign(&dk.sk, &bytes));
    let (isig, ikh) = match quantum_rules(rules) {
        true => (
            Some(b64u(&hybrid_sign(&ik.sk, &bytes))),
            Some(identity_texts(ik).0),
        ),
        false => (None, None),
    };
    Checkpoint {
        body,
        sig,
        isig,
        ikh,
    }
}

// ----- The signer's pass -----

fn chunk<const N: usize>(b: &[Option<Rc<[u32; N]>>], k: usize) -> Option<&Rc<[u32; N]>> {
    b.get(k).and_then(Option::as_ref)
}

fn same_chunk(a: Option<&Rc<[u32; CW]>>, b: Option<&Rc<[u32; CW]>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

/// Positions set in `a` and not in `b` or the other way round, among the indices `set` holds.
fn diff_bits(set: &Bits, a: &Bits, b: &Bits, len: usize, pos: &[usize]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut k = 0;
    while k * CB < len {
        let (s, x, y) = (chunk(set, k), chunk(a, k), chunk(b, k));
        if let Some(s) = s
            && !same_chunk(x, y)
        {
            for w in 0..CW {
                let mut m = s[w] & (x.map_or(0, |c| c[w]) ^ y.map_or(0, |c| c[w]));
                while m != 0 {
                    let t = m.isolate_lowest_one();
                    out.push(pos[(k << 11) | (w << 5) | t.trailing_zeros() as usize] as u64);
                    m ^= t;
                }
            }
        }
        k += 1;
    }
    deltas(out)
}

/// The positions where St(e)'s set `a` and the frontier's `f` on B(e) differ; `fl`: the
/// frontier's members by index, ascending (those of B(e) are below e's index).
fn diff_ids(ix: &Ix, i: usize, a: &Set<Id>, f: &Set<Id>, fl: &[usize], pos: &[usize]) -> Vec<u64> {
    let mut out = Vec::new();
    for x in a {
        if !f.contains(x)
            && let Some(&j) = ix.at.get(x)
        {
            out.push(pos[j] as u64);
        }
    }
    let floor = ix.anc_floor(i) << 5;
    for &j in fl {
        if j >= i {
            break;
        }
        if (j < floor || ix.has(i, j)) && !a.contains(&ix.ids[j]) {
            out.push(pos[j] as u64);
        }
    }
    deltas(out)
}

/// A frontier set's members by index, ascending.
fn by_index(ix: &Ix, f: &Set<Id>) -> Vec<usize> {
    let mut out: Vec<usize> = f.iter().filter_map(|x| ix.at.get(x).copied()).collect();
    out.sort_unstable();
    out
}

fn sorted_pairs(m: &Map<Id, i64>) -> Vec<(Id, f64)> {
    let mut out: Vec<(Id, f64)> = m.iter().map(|(k, &v)| (k.clone(), v as f64)).collect();
    out.sort_by(|a, b| js::cmp(&a.0, &b.0));
    out
}

/// St(e) of the event at index `i` packed against the frontier state `pf` (`fl`: its RF and PC
/// by index).
pub fn pack_at(
    ix: &Ix,
    i: usize,
    pe: &Packed,
    pf: &Packed,
    fl: (&[usize], &[usize]),
    pos: &[usize],
) -> CpPacked {
    let ef = pe.forks.borrow();
    let ff = pf.forks.borrow();
    CpPacked {
        v: diff_bits(&pe.set, &pe.v, &pf.v, pe.len, pos),
        e: diff_bits(&pe.set, &pe.e, &pf.e, pe.len, pos),
        x: diff_bits(&pe.set, &pe.x, &pf.x, pe.len, pos),
        rf: diff_ids(ix, i, &ef.rf, &ff.rf, fl.0, pos),
        pc: diff_ids(ix, i, &ef.pc, &ff.pc, fl.1, pos),
        f: sorted_pairs(&ef.f),
        fi: sorted_pairs(&ef.fi),
    }
}

fn pos_list(b: &Bits, pos: &[usize]) -> Vec<u64> {
    deltas(bits_in(b).map(|i| pos[i] as u64).collect())
}

fn id_list(ix: &Ix, s: &Set<Id>, pos: &[usize]) -> Vec<u64> {
    deltas(
        s.iter()
            .filter_map(|x| ix.at.get(x).map(|&j| pos[j] as u64))
            .collect(),
    )
}

pub fn front_of(ix: &Ix, pf: &Packed, cut: &Ords, pos: &[usize]) -> CpFront {
    let forks = pf.forks.borrow();
    let mut cuts: Vec<(i64, String)> = ords_in(cut)
        .map(|(i, o)| (pos[i] as i64, rkey(&ord_rank(o))))
        .collect();
    cuts.sort_by_key(|c| c.0);
    CpFront {
        void: pos_list(&pf.v, pos),
        eff: pos_list(&pf.e, pos),
        x: pos_list(&pf.x, pos),
        rf: id_list(ix, &forks.rf, pos),
        pc: id_list(ix, &forks.pc, pos),
        tail: pos_list(&pf.t, pos),
        cut: cuts,
    }
}

/// Positions in id order of the index's events, by index; and the ids in that order.
pub fn positions(ix: &Ix) -> (Vec<usize>, Vec<Id>) {
    let mut by_id: Vec<usize> = (0..ix.n).collect();
    by_id.sort_by(|&a, &b| js::cmp(&ix.ids[a], &ix.ids[b]));
    let mut pos = vec![0; ix.n];
    for (p, &i) in by_id.iter().enumerate() {
        pos[i] = p;
    }
    (pos, by_id.iter().map(|&i| ix.ids[i].clone()).collect())
}

/// The heads of the index: the events no other event names as a parent.
pub fn heads_of(ix: &Ix) -> Vec<Id> {
    let mut cited = vec![false; ix.n];
    for i in 0..ix.n {
        for p in &ix.ev[i].ap {
            cited[ix.at.get(p).copied().unwrap_or(i)] = true;
        }
    }
    let mut out: Vec<Id> = (0..ix.n)
        .filter(|&i| !cited[i])
        .map(|i| ix.ids[i].clone())
        .collect();
    out.sort_by(|a, b| js::cmp(a, b));
    out
}

/// The frontier state's form over the whole index.
pub fn front_form(acl: &mut AclState, cx: &dyn Ctx, pos: &[usize]) -> (Rc<Packed>, CpFront) {
    let st = acl.state(cx);
    let pf = acl.packed_of(&st);
    let cut = State::cuts_of(&acl.ix, &pf);
    let front = front_of(&acl.ix, &pf, &cut, pos);
    (pf, front)
}

/// The signer's pass over every recorded state of the index (C(frontier) is the whole index: the
/// signer holds no header). `sig`: each event's wire signature.
pub fn form_of(acl: &mut AclState, cx: &dyn Ctx, sig: &dyn Fn(&str) -> String) -> CpForm {
    let (pos, ids) = positions(&acl.ix);
    let (pf, front) = front_form(acl, cx, &pos);
    let n = acl.ix.n;
    let (fl_rf, fl_pc) = {
        let forks = pf.forks.borrow();
        (by_index(&acl.ix, &forks.rf), by_index(&acl.ix, &forks.pc))
    };
    let mut recs = vec![None; n];
    let mut packed = vec![None; n];
    for i in 0..n {
        let id = acl.ix.ids[i].clone();
        let r = cx.rec(&id);
        let st = r.local.get(&acl.ix).clone();
        let pe = acl.packed_of(&st);
        recs[pos[i]] = Some(record_of(&r));
        packed[pos[i]] = Some(pack_at(&acl.ix, i, &pe, &pf, (&fl_rf, &fl_pc), &pos));
    }
    let recs: Vec<CpRecord> = recs.into_iter().map(|r| r.expect("a record")).collect();
    let packed: Vec<CpPacked> = packed.into_iter().map(|p| p.expect("a state")).collect();
    let sigs: Vec<String> = ids.iter().map(|id| sig(id)).collect();
    let digests = Digests {
        recs: recs_digest(&ids, &sigs, &recs, &packed),
        front: front_digest(&front),
        hdrs: hdrs_digest(&[]),
    };
    CpForm {
        frontier: heads_of(&acl.ix),
        count: n,
        order: acl.ix.ids[..n].to_vec(),
        ids,
        recs,
        packed,
        front,
        digests,
    }
}

// ----- Adoption -----

thread_local! {
    static FULL: Rc<[u32; CW]> = Rc::new([u32::MAX; CW]);
}

fn bits_of_pos(ps: &[u64], idx: &[usize]) -> Bits {
    let mut out: Vec<Option<[u32; CW]>> = Vec::new();
    for p in undeltas(ps) {
        let Some(&i) = idx.get(p as usize) else {
            continue;
        };
        let k = i >> 11;
        if out.len() <= k {
            out.resize(k + 1, None);
        }
        let c = out[k].get_or_insert([0; CW]);
        c[(i >> 5) & 63] |= 1 << (i & 31);
    }
    out.into_iter().map(|c| c.map(Rc::new)).collect()
}

/// The frontier state over the joiner's index (`idx`: index by position).
pub struct FrontBits {
    pub v: Bits,
    pub e: Bits,
    pub x: Bits,
    pub rf: Set<Id>,
    pub pc: Set<Id>,
}

fn ids_of(ds: &[u64], ids: &[Id]) -> Set<Id> {
    undeltas(ds)
        .into_iter()
        .filter_map(|p| ids.get(p as usize).cloned())
        .collect()
}

pub fn front_bits(f: &CpFront, ids: &[Id], idx: &[usize]) -> FrontBits {
    FrontBits {
        v: bits_of_pos(&f.void, idx),
        e: bits_of_pos(&f.eff, idx),
        x: bits_of_pos(&f.x, idx),
        rf: ids_of(&f.rf, ids),
        pc: ids_of(&f.pc, ids),
    }
}

fn fork_map(ps: &[(Id, f64)]) -> Map<Id, i64> {
    ps.iter()
        .map(|(k, v)| (k.clone(), v.ceil() as i64))
        .collect()
}

/// St(e) of the event at index `i` restored from its packed form: B(e) from the index, each
/// status the frontier's on B(e) with the packed positions flipped (chunks wholly in B(e) that no
/// position flips are the frontier's own). Restored states keep no cuts and no tails.
pub fn restored_at(
    ix: &Ix,
    i: usize,
    p: &CpPacked,
    fb: &FrontBits,
    ids: &[Id],
    idx: &[usize],
) -> EvalResult {
    let full = FULL.with(Rc::clone);
    let floor = ix.anc_floor(i);
    let nw = (i + 31) >> 5;
    let mut set: Vec<Rc<[u32; CW]>> = Vec::new();
    let mut k = 0;
    while k * CB < i {
        let w0 = k << 6;
        if w0 + 64 <= floor {
            set.push(full.clone());
        } else {
            let mut c = [0u32; CW];
            for w in w0..(w0 + 64).min(nw) {
                c[w - w0] = ix.anc_word(i, w);
            }
            set.push(Rc::new(c));
        }
        k += 1;
    }
    let status = |front: &Bits, d: &[u64]| -> Bits {
        let flip = bits_of_pos(d, idx);
        set.iter()
            .enumerate()
            .map(|(k, s)| {
                let f = chunk(front, k);
                let x = chunk(&flip, k);
                if Rc::ptr_eq(s, &full) && x.is_none() {
                    return f.cloned();
                }
                let mut c = [0u32; CW];
                for (w, c) in c.iter_mut().enumerate() {
                    *c = (f.map_or(0, |f| f[w]) ^ x.map_or(0, |x| x[w])) & s[w];
                }
                Some(Rc::new(c))
            })
            .collect()
    };
    let in_b = |x: &Id| ix.at.get(x).is_some_and(|&j| j < i && ix.has(i, j));
    let of_ids = |front: &Set<Id>, d: &[u64]| -> Set<Id> {
        let flip = ids_of(d, ids);
        let has = |x: &Id| (front.contains(x) && in_b(x)) != flip.contains(x);
        front
            .iter()
            .chain(flip.iter())
            .filter(|x| has(x))
            .cloned()
            .collect()
    };
    let forks = Forks {
        f: fork_map(&p.f),
        fi: fork_map(&p.fi),
        rf: of_ids(&fb.rf, &p.rf),
        pc: of_ids(&fb.pc, &p.pc),
    };
    let packed = Packed {
        len: i,
        x: status(&fb.x, &p.x),
        t: Vec::new(),
        v: status(&fb.v, &p.v),
        e: status(&fb.e, &p.e),
        set: set.into_iter().map(Some).collect(),
        cut: RefCell::new(Some(Vec::new())),
        forks: Rc::new(RefCell::new(forks)),
        token: token(),
        ix_token: ix.token,
        names: ix.names.clone(),
    };
    State::new(Kind::Packed(Rc::new(packed)))
}

/// The adopted positions of a transfer: the index of each, and the frontier state over the
/// joiner's index, once every event is restored.
pub struct Adoption {
    ids: Vec<Id>,
    front: CpFront,
    ready: OnceCell<(Vec<usize>, FrontBits)>,
}

impl Adoption {
    pub fn new(ids: Vec<Id>, front: CpFront) -> Adoption {
        Adoption {
            ids,
            front,
            ready: OnceCell::new(),
        }
    }

    fn ready(&self, ix: &Ix) -> &(Vec<usize>, FrontBits) {
        self.ready.get_or_init(|| {
            let idx: Vec<usize> = self
                .ids
                .iter()
                .map(|id| {
                    *ix.at
                        .get(id)
                        .expect("a checkpoint state read after its events are restored")
                })
                .collect();
            let fb = front_bits(&self.front, &self.ids, &idx);
            (idx, fb)
        })
    }
}

/// An adopted admission state, restored from its packed form when first read.
pub struct Adopted {
    ad: Rc<Adoption>,
    id: Id,
    p: CpPacked,
    st: OnceCell<EvalResult>,
}

impl Adopted {
    pub fn state(&self, ix: &Ix) -> &EvalResult {
        self.st.get_or_init(|| {
            let (idx, fb) = self.ad.ready(ix);
            let i = ix.at[&self.id];
            restored_at(ix, i, &self.p, fb, &self.ad.ids, idx)
        })
    }
}

fn adopted_rec(ad: &Rc<Adoption>, id: &Id, r: &CpRecord, p: &CpPacked) -> Rec {
    let CpRecord {
        k,
        cls,
        self_d,
        exempt,
        depth,
        epoch,
        pool,
    } = r;
    Rec {
        k: rank_in(k),
        cls: *cls,
        self_d: *self_d,
        exempt: *exempt,
        depth: *depth,
        epoch: epoch.clone(),
        local: Local::Adopted(Rc::new(Adopted {
            ad: ad.clone(),
            id: id.clone(),
            p: p.clone(),
            st: OnceCell::new(),
        })),
        pool: pool.clone(),
    }
}

/// The parts of a transfer restoration reads.
pub struct FormParts<'a> {
    pub ids: &'a [Id],
    pub recs: &'a [CpRecord],
    pub packed: &'a [CpPacked],
    pub front: &'a CpFront,
}

/// Restores the events into the replica `r`, in an order they can be admitted in, each with its
/// record and packed state (no event decided). Checked first, so nothing is restored unless they
/// are exactly the form's ids, each after its parents, each with content of its rules.
pub fn restore_form(r: &mut AclReplica, evs: &[Rc<AclEv>], f: &FormParts) -> bool {
    let n = f.ids.len();
    if evs.len() != n || f.recs.len() != n || f.packed.len() != n {
        return false;
    }
    let mut taken = vec![false; n];
    let mut at = Vec::with_capacity(n);
    let mut seen: rustc_hash::FxHashSet<&str> = Default::default();
    let first_genesis = r.acl.ix.genesis.is_none() && r.unknown_rules.is_none();
    for (i, e) in evs.iter().enumerate() {
        let Some(p) = bsearch(f.ids, &e.id) else {
            return false;
        };
        if taken[p] {
            return false;
        }
        taken[p] = true;
        at.push(p);
        if (i > 0 || &*e.t != "genesis")
            && (e.ap.is_empty()
                || !e
                    .ap
                    .iter()
                    .all(|q| r.indexed(q) || seen.contains(q.as_ref())))
        {
            return false;
        }
        let ok = match i > 0 && first_genesis && &*evs[0].t == "genesis" {
            true => rchat_p2p_proto::acl_content::acl_content_ok(
                &e.t,
                &Value::Object((*e.c).clone()),
                evs[0].c.get("rules"),
            ),
            false => r.content_ok(e),
        };
        if !ok {
            return false;
        }
        seen.insert(&e.id);
    }
    let ad = Rc::new(Adoption::new(f.ids.to_vec(), f.front.clone()));
    for (e, &p) in evs.iter().zip(&at) {
        r.restore(
            e.clone(),
            adopted_rec(&ad, &f.ids[p], &f.recs[p], &f.packed[p]),
        );
    }
    true
}

// ----- Checks -----

/// Why a transfer is not adopted. `Impl`: signed by another evaluator version (its records may
/// differ without anyone lying: such a checkpoint is not taken).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpRefusal {
    Shape,
    Impl,
    Srv,
    Signer,
    Sig,
    Frontier,
    Records,
    Front,
    Headers,
    Device,
}

impl CpRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            CpRefusal::Shape => "shape",
            CpRefusal::Impl => "impl",
            CpRefusal::Srv => "srv",
            CpRefusal::Signer => "signer",
            CpRefusal::Sig => "sig",
            CpRefusal::Frontier => "frontier",
            CpRefusal::Records => "records",
            CpRefusal::Front => "front",
            CpRefusal::Headers => "headers",
            CpRefusal::Device => "device",
        }
    }
}

const SAFE: f64 = 9_007_199_254_740_991.0;

fn safe_int(v: &Value) -> Option<i64> {
    let n = v.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= SAFE).then_some(n as i64)
}

fn text(v: &Value) -> Option<Id> {
    v.as_str().map(Id::from)
}

fn texts(v: &Value) -> Option<Vec<Id>> {
    v.as_array()?.iter().map(text).collect()
}

fn nums(v: Option<&Value>) -> Option<Vec<u64>> {
    v?.as_array()?
        .iter()
        .map(|x| safe_int(x).filter(|&n| n >= 0).map(|n| n as u64))
        .collect()
}

fn pairs(v: Option<&Value>) -> Option<Vec<(Id, f64)>> {
    v?.as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [k, n] => Some((text(k)?, n.as_f64()?)),
            _ => None,
        })
        .collect()
}

fn parse_packed(p: &Value) -> Option<CpPacked> {
    let o = p.as_object()?;
    Some(CpPacked {
        v: nums(o.get("v"))?,
        e: nums(o.get("e"))?,
        x: nums(o.get("x"))?,
        rf: nums(o.get("rf"))?,
        pc: nums(o.get("pc"))?,
        f: pairs(o.get("F"))?,
        fi: pairs(o.get("FI"))?,
    })
}

fn parse_cls(v: &Value) -> Option<Cls> {
    match v.as_str()? {
        "G" => Some(Cls::G),
        "D" => Some(Cls::D),
        "R" => Some(Cls::R),
        "A" => Some(Cls::A),
        _ => None,
    }
}

fn parse_record(r: &Value) -> Option<CpRecord> {
    let o = r.as_object()?;
    let k = match o.get("k")?.as_array()?.as_slice() {
        [p, t] => Rank(p.as_f64()?, text(t)?),
        _ => return None,
    };
    Some(CpRecord {
        k,
        cls: parse_cls(o.get("cls")?)?,
        self_d: o.get("self")?.as_bool()?,
        exempt: o.get("exempt")?.as_bool()?,
        depth: safe_int(o.get("depth")?)?,
        epoch: text(o.get("epoch")?)?,
        pool: match o.get("pool")? {
            Value::Null => None,
            p => Some(texts(p)?),
        },
    })
}

fn parse_front(f: &Value) -> Option<CpFront> {
    let o = f.as_object()?;
    let cut = o
        .get("cut")?
        .as_array()?
        .iter()
        .map(|c| match c.as_array()?.as_slice() {
            [p, k] => Some((safe_int(p)?, k.as_str()?.to_string())),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CpFront {
        void: nums(o.get("void"))?,
        eff: nums(o.get("eff"))?,
        x: nums(o.get("X"))?,
        rf: nums(o.get("RF"))?,
        pc: nums(o.get("PC"))?,
        tail: nums(o.get("tail"))?,
        cut,
    })
}

fn opt_text(o: &JsonMap<String, Value>, k: &str) -> Option<Option<String>> {
    match o.get(k) {
        None => Some(None),
        Some(v) => Some(Some(v.as_str()?.to_string())),
    }
}

fn parse_checkpoint(c: &Value) -> Option<Checkpoint> {
    let o = c.as_object()?;
    if o.get("v")?.as_f64()? != 2.0 {
        return None;
    }
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
    Some(Checkpoint {
        body: CheckpointBody {
            srv: text(o.get("srv")?)?,
            frontier: texts(o.get("frontier")?)?,
            count: safe_int(o.get("count")?)?,
            recs: s("recs")?,
            front: s("front")?,
            hdrs: s("hdrs")?,
            sum: s("sum")?,
            imp: safe_int(o.get("impl")?)?,
            signer: text(o.get("signer")?)?,
            dev: text(o.get("dev")?)?,
        },
        sig: s("sig")?,
        isig: opt_text(o, "isig")?,
        ikh: opt_text(o, "ikh")?,
    })
}

/// A transfer as received: None unless every known field has its shape (other fields are left
/// alone).
pub fn parse_transfer(x: &Value) -> Option<Transfer> {
    let o = x.as_object()?;
    let cp = parse_checkpoint(o.get("cp")?)?;
    let events = o.get("events")?.as_array()?.clone();
    let ids = texts(o.get("ids")?)?;
    let recs = o.get("recs")?.as_array()?;
    let packed = o.get("packed")?.as_array()?;
    let front = parse_front(o.get("front")?)?;
    let n = ids.len();
    if events.len() != n || recs.len() != n || packed.len() != n {
        return None;
    }
    Some(Transfer {
        cp,
        events,
        ids,
        recs: recs.iter().map(parse_record).collect::<Option<_>>()?,
        packed: packed.iter().map(parse_packed).collect::<Option<_>>()?,
        front,
    })
}

/// The positions a transfer names are inside it.
fn in_range<W>(t: &Transfer<W>) -> bool {
    let n = t.ids.len() as f64;
    let ok = |ds: &[u64]| ds.iter().map(|&d| d as f64).sum::<f64>() < n || ds.is_empty();
    let f = &t.front;
    t.packed
        .iter()
        .all(|p| ok(&p.v) && ok(&p.e) && ok(&p.x) && ok(&p.rf) && ok(&p.pc))
        && [&f.void, &f.eff, &f.x, &f.rf, &f.pc, &f.tail]
            .iter()
            .all(|d| ok(d))
        && f.cut.iter().all(|c| (c.0 as f64) < n)
}

pub fn bsearch(xs: &[Id], x: &str) -> Option<usize> {
    xs.binary_search_by(|y| js::cmp(y, x)).ok()
}

fn signed_by(cp: &Checkpoint) -> bool {
    let (Some(pk), Some(sig)) = (from_b64u(&cp.body.dev), from_b64u(&cp.sig)) else {
        return false;
    };
    verify(&pk, &signed_bytes(&cp.body), &sig)
}

fn owner_signed(cp: &Checkpoint, owner: &Value) -> bool {
    let ikh = cp.ikh.clone().map_or(Value::Null, Value::String);
    let isig = cp.isig.clone().map_or(Value::Null, Value::String);
    let Some(key) = hybrid_key_of(owner.get("ik").unwrap_or(&Value::Null), &ikh) else {
        return false;
    };
    let Some(sig) = cp.isig.as_deref().and_then(from_b64u) else {
        return false;
    };
    owner.get("ikd").and_then(Value::as_str) == Some(pin_digest(&key).as_str())
        && is_hybrid_sig(&isig)
        && verify_hybrid_sig(&key, &signed_bytes(&cp.body), &sig)
}

/// The checks before adopting, but the records digest (it takes the events' signatures) and the
/// signing device (its binding and liveness): of this evaluator version, a genesis owner signed
/// for server `srv` of `rules`, the signatures verify (from rules 6 the owner's under the key its
/// genesis entry names), the ids are `count` in id order with the frontier among them, and the
/// frontier state and headers match their digests.
pub fn check_transfer<W>(
    t: &Transfer<W>,
    owners: &[Value],
    srv: &str,
    imp: i64,
    rules: Option<i64>,
) -> Option<CpRefusal> {
    let cp = &t.cp;
    let b = &cp.body;
    if b.imp != imp {
        return Some(CpRefusal::Impl);
    }
    if &*b.srv != srv {
        return Some(CpRefusal::Srv);
    }
    let Some(owner) = owners
        .iter()
        .find(|o| o.get("ik").and_then(Value::as_str) == Some(&*b.signer))
    else {
        return Some(CpRefusal::Signer);
    };
    if !is_key_id(&Value::String(b.dev.to_string())) || !signed_by(cp) {
        return Some(CpRefusal::Sig);
    }
    if quantum_rules(rules) && !owner_signed(cp, owner) {
        return Some(CpRefusal::Sig);
    }
    if t.ids
        .windows(2)
        .any(|w| js::cmp(&w[0], &w[1]) != Ordering::Less)
    {
        return Some(CpRefusal::Records);
    }
    if t.ids.len() as i64 != b.count || !b.frontier.iter().all(|f| bsearch(&t.ids, f).is_some()) {
        return Some(CpRefusal::Frontier);
    }
    if !in_range(t) {
        return Some(CpRefusal::Records);
    }
    if front_digest(&t.front) != b.front {
        return Some(CpRefusal::Front);
    }
    if b.hdrs != hdrs_digest(&[]) {
        return Some(CpRefusal::Headers);
    }
    None
}

/// Two checkpoints of one server for one frontier that differ: no evidence by themselves; a
/// client reports only one its own verification refutes.
pub fn conflicting(a: &Checkpoint, b: &Checkpoint) -> bool {
    let (a, b) = (&a.body, &b.body);
    a.srv == b.srv
        && a.frontier == b.frontier
        && (a.recs != b.recs || a.sum != b.sum || a.count != b.count)
}
