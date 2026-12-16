//! What storage may do with admitted events, decided here so storage applies it as given: the
//! orphan rule's drops and the headers they keep, and the deterministic parts of a cause's
//! stability (S2, S3).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;

use crate::equivocation::ForkRef;
use crate::eval::{Anchor, FastEval, Mono, anchor_of};
use crate::js::{Content, Fields, Id};
use crate::limits::EvalLimits;
use crate::reach::Ix;
use crate::rules::{AclEv, Rank, gt, poster};

/// An ACL event the orphan rule lets storage drop; its header stays when `header`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drop {
    pub id: Id,
    pub header: bool,
}

const NEVER: [&str; 3] = ["genesis", "upgrade", "proof"];

/// Events dropped from storage before that the index still holds whole (the live replica), and
/// whether each kept its header.
pub type Gone = HashMap<Id, bool>;

/// The orphan rule on everything held: an X event other than the genesis, an upgrade or a proof,
/// a candidate by structural evidence, may go when nothing held is built on it. Held descendants
/// are the ACL events that stay and the content that holds its position (`cited`). `keep`: events
/// storage keeps whatever. Its header stays unless it is past its device's fork point, no
/// identity op, in no kept header's past, and the device's fork point stays the same without it.
/// The drops are decided in the reference's order (rounds over the candidates in descending id
/// order), so the same headers stay. `gone`: what earlier drops decided.
pub fn orphan_drops(
    fe: &FastEval,
    ix: &Ix,
    cited: &dyn Fn(usize) -> bool,
    keep: &dyn Fn(usize) -> bool,
    gone: &Gone,
) -> Vec<Drop> {
    let n = ix.n;
    let mut held = vec![false; n];
    for i in (0..n).rev() {
        if !fe.in_s(i) {
            continue;
        }
        if !droppable(fe, ix, i, keep) || cited(i) {
            held[i] = true;
            continue;
        }
        if ix.kids[i].iter().any(|&k| held[k]) {
            held[i] = true;
        }
    }
    // the round of each drop: after every descendant, a round later when that one has a lower id
    let mut round = vec![0i64; n];
    let mut list: Vec<usize> = Vec::new();
    for i in (0..n).rev() {
        if !fe.in_s(i) || held[i] {
            continue;
        }
        let mut r = 1;
        for &k in &ix.kids[i] {
            if fe.in_s(k) {
                let later = crate::js::lt(&ix.ids[i], &ix.ids[k]);
                r = r.max(round[k] + if later { 0 } else { 1 });
            }
        }
        round[i] = r;
        list.push(i);
    }
    list.sort_by(|&x, &y| {
        round[x]
            .cmp(&round[y])
            .then_with(|| crate::js::cmp(&ix.ids[y], &ix.ids[x]))
    });
    let mut ev = ForkEvidence::new(fe, ix, gone);
    // in a kept header's past: below a header outside the index, or below a drop that kept its own
    let mut below = vec![false; n];
    if let Some(h) = &fe.eq.hdrs {
        let mut marked = vec![false; n];
        for hd in &h.list {
            for &f in &hd.fr {
                if marked[f] {
                    continue;
                }
                marked[f] = true;
                below[f] = true;
                let mut a = vec![0u32; (f + 31) >> 5];
                ix.or_anc(&mut a, f);
                for (w, &word) in a.iter().enumerate() {
                    let mut m = word;
                    while m != 0 {
                        let t = m.isolate_lowest_one();
                        below[(w << 5) + t.trailing_zeros() as usize] = true;
                        m ^= t;
                    }
                }
            }
        }
    }
    let mut header = vec![false; n];
    let mut out: Vec<Drop> = Vec::new();
    let forks = fe.eq.forks.clone();
    for i in list {
        let id = ix.ids[i].clone();
        for &k in &ix.kids[i] {
            if fe.in_s(k) && (header[k] || below[k]) {
                below[i] = true;
            }
        }
        let was = gone.get(&id).copied();
        let e = &ix.ev[i];
        let f = forks.borrow().f.get(&e.dev).copied().unwrap_or(i64::MAX);
        let h = was.unwrap_or_else(|| {
            !(e.seq >= f && ix.rec[i].depth < 0 && !below[i] && ev.removable(ix, i))
        });
        if h {
            header[i] = true;
        } else if was.is_none() {
            ev.remove(ix, i);
        }
        out.push(Drop { id, header: h });
    }
    out.sort_by_key(|d| ix.at[&d.id]);
    out
}

/// The evidence behind each device's fork point (same seq, same aprev, proofs): which events may
/// go without their header and leave it where it is.
struct ForkEvidence {
    f: HashMap<Id, i64>,
    seq_n: HashMap<(Id, i64), i64>,
    prev_n: HashMap<(Id, Id), i64>,
    prev_at_f: HashMap<(Id, Id), i64>,
    hits: HashMap<Id, i64>,
    dev: HashSet<Id>,
}

fn aprev(e: &AclEv) -> Id {
    e.aprev.clone().unwrap_or_else(crate::js::blank)
}

impl ForkEvidence {
    fn new(fe: &FastEval, ix: &Ix, gone: &Gone) -> ForkEvidence {
        let f: HashMap<Id, i64> = fe
            .eq
            .forks
            .borrow()
            .f
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let mut x = ForkEvidence {
            f,
            seq_n: HashMap::new(),
            prev_n: HashMap::new(),
            prev_at_f: HashMap::new(),
            hits: HashMap::new(),
            dev: HashSet::new(),
        };
        let add = |x: &mut ForkEvidence, e: &AclEv| {
            let Some(&f) = x.f.get(&e.dev) else { return };
            x.dev.insert(e.dev.clone());
            *x.seq_n.entry((e.dev.clone(), e.seq)).or_default() += 1;
            let pk = (e.dev.clone(), aprev(e));
            *x.prev_n.entry(pk.clone()).or_default() += 1;
            if e.seq == f {
                *x.prev_at_f.entry(pk).or_default() += 1;
            }
        };
        for (dev, es) in &ix.by_dev {
            if !x.f.contains_key(dev) {
                continue;
            }
            for &i in es {
                if fe.in_s(i) && gone.get(&ix.ids[i]) != Some(&false) {
                    add(&mut x, &ix.ev[i]);
                }
            }
        }
        if let Some(h) = &fe.eq.hdrs {
            for hd in &h.list {
                add(&mut x, &hd.ev);
            }
        }
        for dev in x.dev.clone() {
            x.hits.insert(dev, 0);
        }
        let seq_hits: Vec<Id> = x
            .seq_n
            .iter()
            .filter(|((dev, sq), c)| **c >= 2 && x.f.get(dev) == Some(sq))
            .map(|((dev, _), _)| dev.clone())
            .collect();
        for dev in seq_hits {
            *x.hits.entry(dev).or_default() += 1;
        }
        let prev_hits: Vec<Id> = x
            .prev_n
            .iter()
            .filter(|(k, c)| **c >= 2 && x.prev_at_f.get(*k).copied().unwrap_or(0) > 0)
            .map(|((dev, _), _)| dev.clone())
            .collect();
        for dev in prev_hits {
            *x.hits.entry(dev).or_default() += 1;
        }
        for &p in &ix.proof_ev {
            if !fe.in_s(p) {
                continue;
            }
            let c = &ix.ev[p].c;
            let read = |k: &str| -> Option<(String, f64)> {
                let v = c.get(k)?;
                Some((
                    v.get("dev")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    v.get("seq")?.as_f64()?,
                ))
            };
            let (Some((xd, xs)), Some((_, ys))) = (read("x"), read("y")) else {
                continue;
            };
            if x.f
                .get(xd.as_str())
                .is_some_and(|&f| xs.min(ys) == f as f64)
            {
                *x.hits.entry(crate::js::id(&xd)).or_default() += 1;
            }
        }
        x
    }

    /// The groups (same seq, same aprev) that give F(dev) and lose that without i.
    fn lost(&self, ix: &Ix, i: usize) -> i64 {
        let e = &ix.ev[i];
        let f = self.f[&e.dev];
        let mut l = 0;
        if e.seq == f && self.seq_n.get(&(e.dev.clone(), e.seq)) == Some(&2) {
            l += 1;
        }
        let pk = (e.dev.clone(), aprev(e));
        let c = self.prev_n.get(&pk).copied().unwrap_or(0);
        let at_f = self.prev_at_f.get(&pk).copied().unwrap_or(0);
        if c >= 2 && at_f > 0 && (c == 2 || (e.seq == f && at_f == 1)) {
            l += 1;
        }
        l
    }

    fn removable(&self, ix: &Ix, i: usize) -> bool {
        let dev = &ix.ev[i].dev;
        self.dev.contains(dev) && self.hits[dev] - self.lost(ix, i) >= 1
    }

    fn remove(&mut self, ix: &Ix, i: usize) {
        let e = &ix.ev[i];
        let f = self.f[&e.dev];
        let l = self.lost(ix, i);
        *self.hits.entry(e.dev.clone()).or_default() -= l;
        *self.seq_n.entry((e.dev.clone(), e.seq)).or_default() -= 1;
        let pk = (e.dev.clone(), aprev(e));
        *self.prev_n.entry(pk.clone()).or_default() -= 1;
        if e.seq == f {
            *self.prev_at_f.entry(pk).or_default() -= 1;
        }
    }
}

pub fn droppable(fe: &FastEval, ix: &Ix, i: usize, keep: &dyn Fn(usize) -> bool) -> bool {
    if fe.eq.x[i] != 1 || NEVER.contains(&&*ix.ev[i].t) || keep(i) {
        return false;
    }
    let forks = fe.eq.forks.clone();
    let k = forks.borrow();
    fe.eq.candidate_in(ix, i, ForkRef::without_pc(&k))
}

/// Events that are droppable or have a droppable event in their past: content citing one of them
/// may be all that holds it.
pub fn under_droppable(fe: &FastEval, ix: &Ix, keep: &dyn Fn(usize) -> bool) -> Vec<bool> {
    let mut out = vec![false; ix.n];
    for i in 0..ix.n {
        if !fe.in_s(i) {
            continue;
        }
        out[i] = droppable(fe, ix, i, keep) || ix.pa[i].iter().any(|&p| out[p]);
    }
    out
}

/// A dropped event's header: its core with what indexing and evidence read of its content
/// (targets, roles, bits, codes, devices, watermarks), without bulk such as certificates and
/// profiles. A header counts as every kind of evidence; it never takes effect.
pub fn header_content(c: Option<&Content>) -> Content {
    let small = |v: &Value| match v {
        Value::Number(_) | Value::Bool(_) => true,
        Value::String(s) => s.encode_utf16().count() <= 128,
        _ => false,
    };
    let mut out = Content::new();
    for (k, v) in c.into_iter().flatten() {
        let keep = small(v)
            || v.as_array()
                .is_some_and(|l| l.len() <= 16 && l.iter().all(|x| x.is_string() && small(x)))
            || v.as_object()
                .is_some_and(|m| m.len() <= 16 && m.values().all(Value::is_number));
        if keep {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

pub fn header_of(e: &AclEv) -> AclEv {
    AclEv {
        c: Rc::new(header_content(Some(&e.c))),
        ..e.clone()
    }
}

/// S2: at least 3 admitted ACL events, none void by equivocation, by at least 2 identities other
/// than `not`, acknowledge the cause (`acks`, tried from index `from` on).
pub fn witnessed(
    fe: &FastEval,
    ix: &Ix,
    from: i64,
    acks: &dyn Fn(usize) -> bool,
    not: &[&str],
) -> bool {
    let l = EvalLimits::start();
    let mut who: HashSet<Id> = HashSet::new();
    let mut n = 0;
    for i in from.max(0) as usize..ix.n {
        if !fe.in_s(i) || fe.eq.x[i] == 1 {
            continue;
        }
        let a = poster(&ix.ev[i]);
        if not.contains(&&**a) || not.contains(&&*ix.ev[i].a) || !acks(i) {
            continue;
        }
        n += 1;
        who.insert(a.clone());
        if n >= l.acl.s2_events && who.len() as u64 >= l.acl.s2_ids {
            return true;
        }
    }
    false
}

/// S3: no admitted deny at a stratum above `k`, concurrent with the cause (`conc`), takes away
/// something in the authority the cause relied on (its anchor).
pub fn uncontested<'a>(
    fe: &FastEval,
    ix: &'a Ix,
    an: Rc<dyn Anchor + 'a>,
    k: &Rank,
    conc: &dyn Fn(usize) -> bool,
) -> bool {
    let base = Mono::new(ix, an.clone(), None, None, BTreeSet::new()).authorized();
    for i in 0..ix.n {
        if !fe.in_s(i) || !ix.is_d[i] || !gt(ix.k(i), k) || !conc(i) {
            continue;
        }
        if !base || !Mono::new(ix, an.clone(), None, None, BTreeSet::from([i])).authorized() {
            return false;
        }
    }
    true
}

/// S2 and S3 of an ACL cause d (a per-member deny, or a ban that hides everything): acknowledged
/// by others than its author and target, and uncontested by a more senior concurrent deny.
pub fn stable_deny(fe: &FastEval, ix: &Ix, d: usize) -> bool {
    let e = &ix.ev[d];
    let to: &str = e.c.s("to").unwrap_or(&e.a);
    let not = [&*e.a, &**poster(e), to];
    if !witnessed(fe, ix, d as i64 + 1, &|i| ix.has(i, d), &not) {
        return false;
    }
    uncontested(fe, ix, anchor_of(ix, d), ix.k(d), &|i| {
        i != d && !ix.has(d, i) && !ix.has(i, d)
    })
}
