//! Equivocation: device and identity fork points (FI per epoch), rotation and race evidence,
//! pool candidates (W3(g)), candidates, the void set X, and the revocation tails.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;

use crate::js::{self, Fields, Id};
use crate::reach::{EMPTY, Ix, Map, Set, first_true, push_m};
use crate::rules::{AclEv, Ctx, Rec, introduces, poster, relayed};

/// A header that counts as device evidence: a dropped event's, or one side of a proof.
#[derive(Clone, Debug)]
pub struct Header {
    pub dev: Id,
    pub seq: i64,
    pub aprev: Option<Id>,
}

/// `x` and `y` (two headers of one device) are evidence against it.
pub fn evidence_pair(x: &Header, y: &Header) -> bool {
    x.dev == y.dev
        && (x.seq == y.seq || x.aprev.as_deref().unwrap_or("") == y.aprev.as_deref().unwrap_or(""))
}

/// The header of a dropped event, outside the index. `fr`: its maximal indexed ancestors; `hp`:
/// its header parents.
pub struct Hdr {
    pub ev: Rc<AclEv>,
    pub rec: Rc<Rec>,
    pub fr: Vec<usize>,
    pub hp: Vec<usize>,
}

/// The headers of dropped events (orphan rule), outside the index. They count as every kind of
/// evidence and set no fact. A header is read only against events of its own identity. No held
/// event has a header in its past.
#[derive(Default)]
pub struct Hdrs {
    pub list: Vec<Hdr>,
    pub at: Map<Id, usize>,
    pub by_dev: Map<Id, Vec<usize>>,
    pub by_poster: Map<Id, Vec<usize>>,
    pub id_ops: Vec<usize>,
    anc: RefCell<HashMap<usize, Rc<HashSet<usize>>>>,
}

impl Hdrs {
    /// `evs`: the headers, in any order; each parent is indexed or one of them. The list is in
    /// causal order (a header after its header parents).
    pub fn new(ix: &Ix, evs: &[(Rc<AclEv>, Rc<Rec>)]) -> Hdrs {
        let mut h = Hdrs::default();
        let by_id: HashMap<&str, usize> = evs
            .iter()
            .enumerate()
            .map(|(k, (e, _))| (&*e.id, k))
            .collect();
        for root in 0..evs.len() {
            if h.at.contains_key(&*evs[root].0.id) {
                continue;
            }
            let mut st: Vec<(usize, usize)> = vec![(root, 0)];
            while let Some(top) = st.last_mut() {
                let ap = &evs[top.0].0.ap;
                if top.1 < ap.len() {
                    let pid = &ap[top.1];
                    top.1 += 1;
                    if ix.at.contains_key(pid) || h.at.contains_key(pid) {
                        continue;
                    }
                    let pg = *by_id.get(&**pid).unwrap_or_else(|| {
                        panic!("acl: parent {pid} of header {} not held", evs[top.0].0.id)
                    });
                    st.push((pg, 0));
                    continue;
                }
                let x = top.0;
                st.pop();
                if !h.at.contains_key(&*evs[x].0.id) {
                    h.push(ix, evs[x].0.clone(), evs[x].1.clone());
                }
            }
        }
        h
    }

    fn push(&mut self, ix: &Ix, ev: Rc<AclEv>, rec: Rc<Rec>) {
        let mut cand: Vec<usize> = Vec::new();
        let mut hp: Vec<usize> = Vec::new();
        for pid in &ev.ap {
            match ix.at.get(pid) {
                Some(&p) => cand.push(p),
                None => {
                    let q = self.at[pid];
                    if !hp.contains(&q) {
                        hp.push(q);
                    }
                    cand.extend(self.list[q].fr.iter().copied());
                }
            }
        }
        cand.sort_unstable_by(|a, b| b.cmp(a));
        let mut fr: Vec<usize> = Vec::new();
        for f in cand {
            if !fr.iter().any(|&h| h == f || ix.has(h, f)) {
                fr.push(f);
            }
        }
        let k = self.list.len();
        self.at.insert(ev.id.clone(), k);
        push_m(&mut self.by_dev, &ev.dev, k);
        if rec.pool.is_some() {
            push_m(&mut self.by_poster, poster(&ev), k);
        }
        if rec.depth >= 0 {
            self.id_ops.push(k);
        }
        self.list.push(Hdr { ev, rec, fr, hp });
    }

    /// indexed x ∈ B(header k)
    pub fn has(&self, ix: &Ix, k: usize, x: usize) -> bool {
        self.list[k].fr.iter().any(|&f| f == x || ix.has(f, x))
    }

    /// header u ∈ B(header v)
    pub fn before(&self, u: usize, v: usize) -> bool {
        if let Some(a) = self.anc.borrow().get(&v) {
            return a.contains(&u);
        }
        let mut a = HashSet::new();
        let mut st: Vec<usize> = self.list[v].hp.clone();
        while let Some(h) = st.pop() {
            if !a.insert(h) {
                continue;
            }
            st.extend(self.list[h].hp.iter().copied());
        }
        let has = a.contains(&u);
        self.anc.borrow_mut().insert(v, Rc::new(a));
        has
    }
}

/// An identity op among the held events (`i`) or the headers (`g`).
struct IdRef {
    i: Option<usize>,
    g: Option<usize>,
    e: Rc<AclEv>,
    depth: i64,
    epoch: Id,
    id: Id,
}

/// The fork points of a state: devices (`f`, by seq), identities per epoch (`fi`, by depth),
/// contested identity ops (`rf`) and pool candidates (`pc`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Forks {
    pub f: Map<Id, i64>,
    pub fi: Map<Id, i64>,
    pub rf: Set<Id>,
    pub pc: Set<Id>,
}

/// FI of identity `a` in epoch `epoch` ('' = genesis epoch).
pub fn fi_of(fi: &Map<Id, i64>, a: &str, epoch: &str) -> i64 {
    if fi.is_empty() {
        return i64::MAX;
    }
    fi.get(format!("{a}|{epoch}").as_str())
        .copied()
        .unwrap_or(i64::MAX)
}

fn f_of(f: &Map<Id, i64>, dev: &str) -> i64 {
    f.get(dev).copied().unwrap_or(i64::MAX)
}

/// The watermark a revocation or rotation leaves a device it covers.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub r: usize,
    pub dev: Id,
    pub seen: i64,
}

/// The watermark a rotation gives a device it drops (absent: -1).
pub fn seen_of(e: &AclEv, v: &str) -> i64 {
    match e.c.get("seen") {
        Some(Value::Object(s)) => s.get(v).and_then(Value::as_f64).map_or(-1, |x| x as i64),
        _ => -1,
    }
}

fn seen_num(c: &crate::js::Content) -> i64 {
    c.get("seen")
        .filter(|v| v.is_number())
        .and_then(Value::as_f64)
        .map_or(-1, |x| x as i64)
}

/// Candidacy, fork points and the void set of one evaluation over an index.
pub struct Equiv {
    pub forks: Rc<RefCell<Forks>>,
    pub x: Vec<u8>,
    pub tail: Vec<u8>,
    pub tail_by: Map<usize, Vec<usize>>,
    pub order: Vec<usize>,
    pub ms: Option<Rc<Vec<u8>>>,
    /// Headers of dropped events: evidence only.
    pub hdrs: Option<Rc<Hdrs>>,
    /// The watermarks of the revocations in force.
    pub marks: Vec<Mark>,
    // Whether identity ops are candidates under this evaluation's own forks, by index (-1: not
    // asked yet); kept once they are final, dropped when PC grows.
    idc: RefCell<Option<Vec<i8>>>,
}

/// Fork points as a candidacy test reads them; `pc` absent reads as empty.
#[derive(Clone, Copy)]
pub struct ForkRef<'a> {
    pub f: &'a Map<Id, i64>,
    pub fi: &'a Map<Id, i64>,
    pub rf: Option<&'a Set<Id>>,
    pub pc: Option<&'a Set<Id>>,
}

impl<'a> ForkRef<'a> {
    pub fn of(f: &'a Forks) -> ForkRef<'a> {
        ForkRef {
            f: &f.f,
            fi: &f.fi,
            rf: Some(&f.rf),
            pc: Some(&f.pc),
        }
    }
    pub fn without_pc(f: &'a Forks) -> ForkRef<'a> {
        ForkRef {
            pc: None,
            ..ForkRef::of(f)
        }
    }
    fn same(&self, f: &Forks) -> bool {
        std::ptr::eq(self.f, &f.f)
            && std::ptr::eq(self.fi, &f.fi)
            && self.rf.is_some_and(|r| std::ptr::eq(r, &f.rf))
            && self.pc.is_some_and(|p| std::ptr::eq(p, &f.pc))
    }
}

impl Equiv {
    pub fn new(ix: &Ix, ms: Option<Rc<Vec<u8>>>) -> Equiv {
        let order = match &ms {
            Some(m) => (0..ix.n).filter(|&i| m[i] == 1).collect(),
            None => (0..ix.n).collect(),
        };
        Equiv {
            forks: Rc::default(),
            x: Vec::new(),
            tail: Vec::new(),
            tail_by: Map::default(),
            order,
            ms,
            hdrs: None,
            marks: Vec::new(),
            idc: RefCell::new(None),
        }
    }

    pub fn in_s(&self, i: usize) -> bool {
        self.ms.as_ref().is_none_or(|m| m[i] == 1)
    }

    pub fn fork_points(&mut self, ix: &Ix) {
        let h = self.hdrs.clone();
        let mut f: Map<Id, i64> = Map::default();
        let mut fi: Map<Id, i64> = Map::default();
        let mut rf: Set<Id> = Set::default();
        // Device evidence: the index's groups inside the set; a device with headers is read whole.
        let mut lows: Map<Id, i64> = Map::default();
        let low_at = |lows: &mut Map<Id, i64>, dev: &Id, m: i64| {
            if m < lows.get(dev).copied().unwrap_or(i64::MAX) {
                lows.insert(dev.clone(), m);
            }
        };
        for g in &ix.evidence.groups {
            if h.as_ref().is_some_and(|h| h.by_dev.contains_key(&g.dev)) {
                continue;
            }
            let mut k = 0;
            let mut m = i64::MAX;
            for &j in &g.ix {
                if self.in_s(j) {
                    k += 1;
                    m = m.min(ix.ev[j].seq);
                }
            }
            if k >= 2 {
                low_at(&mut lows, &g.dev, m);
            }
        }
        if let Some(h) = &h {
            for (dev, hs) in &h.by_dev {
                let mut by_seq: HashSet<i64> = HashSet::new();
                let mut by_prev: HashMap<Id, i64> = HashMap::new();
                let mut one = |lows: &mut Map<Id, i64>, e: &AclEv| {
                    if !by_seq.insert(e.seq) {
                        low_at(lows, dev, e.seq);
                    }
                    let pk = e.aprev.clone().unwrap_or_else(js::blank);
                    match by_prev.get(&pk).copied() {
                        Some(s2) => {
                            low_at(lows, dev, e.seq.min(s2));
                            by_prev.insert(pk, s2.min(e.seq));
                        }
                        None => {
                            by_prev.insert(pk, e.seq);
                        }
                    }
                };
                for &k in hs {
                    one(&mut lows, &h.list[k].ev);
                }
                for &i in ix.by_dev.get(dev).map_or(EMPTY, Vec::as_slice) {
                    if self.in_s(i) {
                        one(&mut lows, &ix.ev[i]);
                    }
                }
            }
        }
        // In the order a pass over the devices sets them: indexed devices by their first event,
        // then those with headers only.
        let first = |dev: &str| match ix.by_dev.get(dev) {
            Some(l) => l[0],
            None => ix.n + h.as_ref().expect("a device with headers").by_dev[dev][0],
        };
        let mut devs: Vec<Id> = lows.keys().cloned().collect();
        devs.sort_by_key(|d| first(d));
        for dev in devs {
            f.insert(dev.clone(), lows[&dev]);
        }
        let low = |f: &mut Map<Id, i64>, dev: &str, m: i64| {
            if m < f_of(f, dev) {
                f.insert(js::id(dev), m);
            }
        };
        for &p in &ix.proof_ev {
            if !self.in_s(p) {
                continue;
            }
            let c = &ix.ev[p].c;
            let read = |k: &str| {
                let v = c.get(k)?;
                Some((v.get("dev")?.as_str()?.to_string(), v.get("seq")?.as_f64()?))
            };
            let (Some((xd, xs)), Some((_, ys))) = (read("x"), read("y")) else {
                continue;
            };
            low(&mut f, &xd, xs.min(ys) as i64);
        }
        // identity ops: the held ones in index order, then the headers in causal order
        let mut refs: Vec<IdRef> = Vec::new();
        for &i in &ix.id_ops {
            if self.in_s(i) {
                refs.push(IdRef {
                    i: Some(i),
                    g: None,
                    e: ix.ev[i].clone(),
                    depth: ix.rec[i].depth,
                    epoch: ix.rec[i].epoch.clone(),
                    id: ix.ids[i].clone(),
                });
            }
        }
        if let Some(h) = &h {
            for &k in &h.id_ops {
                let x = &h.list[k];
                refs.push(IdRef {
                    i: None,
                    g: Some(k),
                    e: x.ev.clone(),
                    depth: x.rec.depth,
                    epoch: x.rec.epoch.clone(),
                    id: x.ev.id.clone(),
                });
            }
        }
        // u ∈ B(v)
        let before = |u: &IdRef, v: &IdRef| match (v.g, u.g) {
            (None, None) => ix.has(v.i.expect("held"), u.i.expect("held")),
            (None, Some(_)) => false,
            (Some(vg), None) => h.as_ref().expect("headers").has(ix, vg, u.i.expect("held")),
            (Some(vg), Some(ug)) => h.as_ref().expect("headers").before(ug, vg),
        };
        let mut by_idn: HashMap<String, HashMap<Id, i64>> = HashMap::new();
        for x in &refs {
            if &*x.e.t == "primary_rotate" {
                continue;
            }
            let key = format!("{}|{}", x.e.a, x.epoch);
            let m = by_idn.entry(key.clone()).or_default();
            let pk = x.e.iprev.clone().unwrap_or_else(js::blank);
            match m.get(&pk) {
                Some(&d0) => {
                    let d = d0.min(x.depth);
                    if d < fi.get(key.as_str()).copied().unwrap_or(i64::MAX) {
                        fi.insert(js::id(&key), d);
                    }
                }
                None => {
                    m.insert(pk, x.depth);
                }
            }
        }
        // rotation evidence: any two concurrent rotations of one identity; race evidence: a
        // non-rotation identity op over the iprev of a rotation of its identity
        let mut by_rot: Map<Id, Vec<usize>> = Map::default();
        let mut rot_prev: HashSet<String> = HashSet::new();
        for (n, x) in refs.iter().enumerate() {
            if &*x.e.t == "primary_rotate" {
                push_m(&mut by_rot, &x.e.a, n);
                rot_prev.insert(format!("{}|{}", x.e.a, x.e.iprev.as_deref().unwrap_or("")));
            }
        }
        if !rot_prev.is_empty() {
            for x in &refs {
                if &*x.e.t == "primary_rotate"
                    || !rot_prev.contains(&format!(
                        "{}|{}",
                        x.e.a,
                        x.e.iprev.as_deref().unwrap_or("")
                    ))
                {
                    continue;
                }
                let key = format!("{}|{}", x.e.a, x.epoch);
                if x.depth < fi.get(key.as_str()).copied().unwrap_or(i64::MAX) {
                    fi.insert(js::id(&key), x.depth);
                }
            }
        }
        for rs in by_rot.values() {
            for p in 0..rs.len() {
                for q in p + 1..rs.len() {
                    let (a, b) = (&refs[rs[p]], &refs[rs[q]]);
                    if !before(a, b) && !before(b, a) {
                        rf.insert(a.id.clone());
                        rf.insert(b.id.clone());
                    }
                }
            }
        }
        let mut sib: Vec<usize> = Vec::new();
        for rs in by_rot.values() {
            for &r in rs {
                if rf.contains(&refs[r].id) {
                    sib.push(r);
                }
            }
        }
        if !sib.is_empty() {
            for x in &refs {
                if rf.contains(&x.id) {
                    continue;
                }
                if &*x.e.t == "primary_rotate" {
                    if x.e.iprev.as_ref().is_some_and(|p| rf.contains(p))
                        && sib.iter().any(|&q| {
                            let q = &refs[q];
                            q.e.a == x.e.a && !before(q, x) && !before(x, q)
                        })
                    {
                        rf.insert(x.id.clone());
                    }
                } else if !x.epoch.is_empty() && rf.contains(&x.epoch) {
                    rf.insert(x.id.clone());
                }
            }
        }
        {
            let mut k = self.forks.borrow_mut();
            k.f = f;
            k.fi = fi;
            k.rf = rf;
        }
        let pc = self.pool_cands(ix);
        self.forks.borrow_mut().pc = pc;
        *self.idc.borrow_mut() = None;
    }

    /// Pool candidates (W3(g)): a non-owner's event x other than a rotation or its identity's own
    /// device_revoke whose pool P(x) = U(x) ∪ ⋃ U(y) over the events y of its poster concurrent
    /// with x, held or headers, before their device's fork point, exceeds poolU.
    pub fn pool_cands(&self, ix: &Ix) -> Set<Id> {
        let lim = ix.lim.pool_u as usize;
        let n = ix.n;
        let forks = self.forks.borrow();
        let f = &forks.f;
        let h = self.hdrs.as_deref();
        let ng = h.map_or(0, |h| h.list.len());
        let mut pc: Set<Id> = Set::default();
        let pre_f = |e: &AclEv| e.seq < f_of(f, &e.dev);
        let pool_len = |r: &Rec| r.pool.as_ref().map_or(0, Vec::len);
        // Posters with pooled events in the set, by their first one; a chain's are a chain here.
        let mut by_a: Vec<(Id, Vec<usize>)> = Vec::new();
        for (a, all) in &ix.pool_by {
            if ix.pool_chain.get(a) == Some(&true)
                && !h.is_some_and(|h| h.by_poster.contains_key(a))
            {
                continue;
            }
            let es: Vec<usize> = match &self.ms {
                Some(m) => all.iter().copied().filter(|&i| m[i] == 1).collect(),
                None => all.clone(),
            };
            if !es.is_empty() {
                by_a.push((a.clone(), es));
            }
        }
        if self.ms.is_some() {
            by_a.sort_by_key(|(_, es)| es[0]);
        }
        let mut stamp: Vec<i64> = Vec::new();
        let mut cur: i64 = 0;
        let mut cnt: usize;
        let hslot = |id: &str| h.and_then(|h| h.at.get(id)).map(|k| n + k);
        let pool_ix = |y: usize| ix.pool_ix(y);
        for (a, es) in &by_a {
            let gl: Vec<usize> = h
                .and_then(|h| h.by_poster.get(a))
                .map_or(EMPTY, Vec::as_slice)
                .iter()
                .copied()
                .filter(|&k| pre_f(&h.expect("headers").list[k].ev))
                .collect();
            if es.len() + gl.len() <= 1 {
                continue;
            }
            if gl.is_empty() && (1..es.len()).all(|k| ix.has(es[k], es[k - 1])) {
                continue;
            }
            let mut by_d: Map<Id, Vec<usize>> = Map::default();
            for &i in es {
                if pre_f(&ix.ev[i]) {
                    push_m(&mut by_d, &ix.ev[i].dev, i);
                }
            }
            struct Seg {
                l: Vec<usize>,
                lin: bool,
                pre: Vec<usize>,
                bits: Option<Vec<u32>>,
            }
            let mut segs: Vec<Seg> = Vec::new();
            for l in by_d.into_values() {
                let lin = (1..l.len()).all(|k| ix.has(l[k], l[k - 1]));
                let mut pre = vec![0];
                for &y in &l {
                    pre.push(pre[pre.len() - 1] + pool_len(&ix.rec[y]));
                }
                let bits = (!lin).then(|| {
                    let mut b = vec![0u32; (n + 31) >> 5];
                    for &y in &l {
                        b[y >> 5] |= 1 << (y & 31);
                    }
                    b
                });
                segs.push(Seg { l, lin, pre, bits });
            }
            let mut sp = vec![0usize; segs.len()];
            let mut sq = vec![0usize; segs.len()];
            let mut conc: Vec<Vec<usize>> = vec![Vec::new(); segs.len()];
            for &x in es {
                let xe = &ix.ev[x];
                if &*xe.t == "primary_rotate" || (&*xe.t == "device_revoke" && !relayed(xe)) {
                    continue;
                }
                let ux = pool_len(&ix.rec[x]);
                let mut lo = ux;
                let mut hi = ux;
                let mut over = false;
                for (si, seg) in segs.iter().enumerate() {
                    if over {
                        break;
                    }
                    let mut p = 0;
                    let mut q = 0;
                    if seg.lin {
                        let l = &seg.l;
                        let a0 = first_true(0, l.len(), |m| !ix.has(x, l[m]));
                        p = a0;
                        q = first_true(a0, l.len(), |m| l[m] == x || ix.has(l[m], x));
                        if q > p {
                            lo += q - p;
                            hi += seg.pre[q] - seg.pre[p];
                        }
                        if lo > lim {
                            over = true;
                        }
                    } else {
                        let bits = seg.bits.as_ref().expect("bits of a non-linear chain");
                        let xw = x >> 5;
                        let below = |w: usize| {
                            let mut m = bits[w] & !ix.anc_word(x, w);
                            if w == xw {
                                m &= (1u32 << (x & 31)).wrapping_sub(1);
                            }
                            m
                        };
                        let c: usize = (0..=xw).map(|w| below(w).count_ones() as usize).sum();
                        lo += c;
                        if lo > lim {
                            over = true;
                            break;
                        }
                        let mut cl: Vec<usize> = Vec::new();
                        for w in 0..=xw {
                            let mut m = below(w);
                            while m != 0 {
                                let t = m.isolate_lowest_one();
                                cl.push((w << 5) + t.trailing_zeros() as usize);
                                m ^= t;
                            }
                        }
                        for &y in &cl {
                            hi += pool_len(&ix.rec[y]);
                        }
                        let l = &seg.l;
                        let start = first_true(0, l.len(), |j| l[j] > x);
                        for &y in &l[start..] {
                            if ix.has(y, x) {
                                continue;
                            }
                            cl.push(y);
                            lo += 1;
                            hi += pool_len(&ix.rec[y]);
                            if lo > lim {
                                over = true;
                                break;
                            }
                        }
                        conc[si] = cl;
                    }
                    sp[si] = p;
                    sq[si] = q;
                }
                let mut gc: Vec<usize> = Vec::new();
                if !over {
                    for &k in &gl {
                        let hd = h.expect("headers when gl is not empty");
                        if hd.has(ix, k, x) {
                            continue;
                        }
                        gc.push(k);
                        lo += 1;
                        hi += pool_len(&hd.list[k].rec);
                        if lo > lim {
                            over = true;
                            break;
                        }
                    }
                }
                if over {
                    pc.insert(ix.ids[x].clone());
                    continue;
                }
                if hi <= lim {
                    continue;
                }
                if stamp.is_empty() {
                    stamp = vec![0; n + ng];
                }
                cur += 1;
                cnt = 0;
                let mut add = |z: Option<usize>, cnt: &mut usize| {
                    if let Some(z) = z
                        && stamp[z] != cur
                    {
                        stamp[z] = cur;
                        *cnt += 1;
                    }
                };
                let add_pool =
                    |y: usize, add: &mut dyn FnMut(Option<usize>, &mut usize), cnt: &mut usize| {
                        let p = pool_ix(y);
                        let ids = ix.rec[y].pool.as_ref().expect("a pooled event");
                        for (k, &z) in p.iter().enumerate() {
                            if z >= 0 {
                                add(Some(z as usize), cnt);
                            } else if ng > 0 {
                                add(hslot(&ids[k]), cnt);
                            }
                        }
                    };
                add_pool(x, &mut add, &mut cnt);
                for (si, seg) in segs.iter().enumerate() {
                    if cnt > lim {
                        break;
                    }
                    if seg.lin {
                        for &y in &seg.l[sp[si]..sq[si]] {
                            add(Some(y), &mut cnt);
                        }
                        if sq[si] > sp[si] {
                            add_pool(seg.l[sq[si] - 1], &mut add, &mut cnt);
                        }
                    } else {
                        for &y in &conc[si] {
                            add_pool(y, &mut add, &mut cnt);
                        }
                    }
                }
                for &k in &gc {
                    if cnt > lim {
                        break;
                    }
                    let hd = h.expect("headers");
                    for id in hd.list[k].rec.pool.as_ref().expect("a pooled header") {
                        let z = ix.at.get(id).copied().or_else(|| hslot(id));
                        add(z, &mut cnt);
                    }
                }
                for (si, seg) in segs.iter().enumerate() {
                    if cnt > lim {
                        break;
                    }
                    if seg.lin && sq[si] > 0 {
                        let mut k = sp[si];
                        while k + 1 < sq[si] && cnt <= lim {
                            add_pool(seg.l[k], &mut add, &mut cnt);
                            k += 1;
                        }
                    }
                }
                if cnt > lim {
                    pc.insert(ix.ids[x].clone());
                }
            }
        }
        pc
    }

    /// An identity op (or the genesis) is a candidate, structurally: no witness or X involved.
    pub fn id_cand(&self, ix: &Ix, x: usize, k: ForkRef) -> bool {
        let e = &ix.ev[x];
        let r = &ix.rec[x];
        let id = &ix.ids[x];
        if &*e.t == "genesis" {
            return false;
        }
        if &*e.t == "primary_rotate" {
            return k.rf.is_some_and(|rf| rf.contains(id));
        }
        if e.seq >= f_of(k.f, &e.dev) {
            return true;
        }
        if k.pc.is_some_and(|pc| pc.contains(id)) {
            return true;
        }
        r.depth >= fi_of(k.fi, &e.a, &r.epoch) || k.rf.is_some_and(|rf| rf.contains(id))
    }

    fn clean_intro(&self, ix: &Ix, x: usize) -> bool {
        let e = &ix.ev[x];
        let r = &ix.rec[x];
        let k = self.forks.borrow();
        !k.rf.contains(&ix.ids[x])
            && !k.pc.contains(&ix.ids[x])
            && (&*e.t == "primary_rotate" || r.depth < fi_of(&k.fi, &e.a, &r.epoch))
    }

    /// Some identity op of the identity whose device signed `w`, in C(w), introduces w.dev
    /// cleanly.
    fn introduced_cleanly(&self, ix: &Ix, w: usize) -> bool {
        let we = &ix.ev[w];
        let by = poster(we);
        ix.intro_ev
            .get(&we.dev)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .any(|&x| {
                (x == w || ix.has(w, x))
                    && ix.rec[x].depth >= 0
                    && ix.ev[x].a == *by
                    && self.clean_intro(ix, x)
            })
    }

    /// drops(r, S): devices of r's identity introduced by an event not after r, other than r's
    /// own and its keep; `skip` leaves out introductions.
    pub fn dropped_s(&self, ix: &Ix, r: usize, skip: &dyn Fn(usize) -> bool) -> Vec<Id> {
        let re = &ix.ev[r];
        let keep: HashSet<Id> = introduces(re).into_iter().collect();
        let mut out: Set<Id> = Set::default();
        for &x in ix.intro_by.get(&re.a).map_or(EMPTY, Vec::as_slice) {
            if x == r || !self.in_s(x) || ix.has(x, r) || skip(x) {
                continue;
            }
            for v in introduces(&ix.ev[x]) {
                if !keep.contains(&v) {
                    out.insert(v);
                }
            }
        }
        let mut out: Vec<Id> = out.into_iter().collect();
        out.sort_by(|a, b| js::cmp(a, b));
        out
    }

    /// Candidate x in a state with fork points `k`.
    pub fn candidate_in(&self, ix: &Ix, x: usize, k: ForkRef) -> bool {
        let e = &ix.ev[x];
        let r = &ix.rec[x];
        if r.depth >= 0 || &*e.t == "genesis" {
            return self.id_cand(ix, x, k);
        }
        if e.seq >= f_of(k.f, &e.dev) {
            return true;
        }
        if k.pc.is_some_and(|pc| pc.contains(&ix.ids[x])) {
            return true;
        }
        let own = k.same(&self.forks.borrow());
        let mut n = 0;
        for &y in ix.intro_ev.get(&e.dev).map_or(EMPTY, Vec::as_slice) {
            if !ix.has(x, y) || ix.rec[y].depth < 0 {
                continue;
            }
            let cand = match own {
                true => self.own_id_cand(ix, y),
                false => self.id_cand(ix, y, k),
            };
            if !cand {
                return false;
            }
            n += 1;
        }
        n > 0
    }

    fn own_id_cand(&self, ix: &Ix, y: usize) -> bool {
        {
            let mut m = self.idc.borrow_mut();
            let grow = m.as_ref().is_none_or(|v| v.len() <= y);
            if grow {
                let mut grown = vec![-1i8; ix.n];
                if let Some(old) = m.as_ref() {
                    grown[..old.len()].copy_from_slice(old);
                }
                *m = Some(grown);
            }
            let v = m.as_ref().expect("grown above")[y];
            if v >= 0 {
                return v == 1;
            }
        }
        let v = self.id_cand(ix, y, ForkRef::of(&self.forks.borrow()));
        self.idc.borrow_mut().as_mut().expect("grown above")[y] = i8::from(v);
        v
    }

    /// PC took `id` (an event on the heads).
    pub fn grew_pc(&mut self, id: Id) {
        self.forks.borrow_mut().pc.insert(id);
        *self.idc.borrow_mut() = None;
    }

    /// X: the candidates no clean witness of another identity acknowledged in good faith.
    pub fn void_set(&mut self, ix: &Ix) {
        let n = ix.n;
        let mut wm: HashMap<Id, i64> = HashMap::new();
        let lower = |wm: &mut HashMap<Id, i64>, v: &Id, s: i64| {
            if s < wm.get(v).copied().unwrap_or(i64::MAX) {
                wm.insert(v.clone(), s);
            }
        };
        let forks = self.forks.clone();
        let fk = forks.borrow();
        let own = ForkRef::of(&fk);
        for &i in &self.order {
            let e = &ix.ev[i];
            if &*e.t == "device_revoke"
                && let Some(dk) = e.c.s("dk")
                && e.seq < f_of(&fk.f, &e.dev)
                && !fk.pc.contains(&ix.ids[i])
                && self.introduced_cleanly(ix, i)
            {
                lower(&mut wm, &js::id(dk), seen_num(&e.c));
            }
            if &*e.t == "primary_rotate" && !fk.rf.contains(&ix.ids[i]) {
                for v in self.dropped_s(ix, i, &|x| self.id_cand(ix, x, own)) {
                    let s = seen_of(e, &v);
                    lower(&mut wm, &v, s);
                }
            }
        }
        let mut clean = vec![-1i8; n];
        let mut is_clean = |w: usize| {
            if clean[w] >= 0 {
                return clean[w] == 1;
            }
            let we = &ix.ev[w];
            let r = &ix.rec[w];
            let v = we.seq < f_of(&fk.f, &we.dev)
                && we.seq <= wm.get(&we.dev).copied().unwrap_or(i64::MAX)
                && !(r.depth >= 0
                    && &*we.t != "primary_rotate"
                    && r.depth >= fi_of(&fk.fi, &we.a, &r.epoch))
                && !(r.depth >= 0 && fk.rf.contains(&ix.ids[w]))
                && !fk.pc.contains(&ix.ids[w])
                && self.introduced_cleanly(ix, w);
            clean[w] = i8::from(v);
            v
        };
        let mut x = vec![0u8; n];
        let mut seen = vec![usize::MAX; n];
        for &i in &self.order {
            if !self.candidate_in(ix, i, own) {
                continue;
            }
            // witnessed: a descendant by another identity, clean, in good faith.
            let a = &ix.ev[i].a;
            let pa = poster(&ix.ev[i]);
            let mut wit = false;
            let mut st = vec![i];
            while let Some(y) = st.pop() {
                if wit {
                    break;
                }
                for &w in &ix.kids[y] {
                    if seen[w] == i || !self.in_s(w) {
                        continue;
                    }
                    seen[w] = i;
                    let lo = ix.rec[w].local.get(ix);
                    let lf = lo.forks();
                    let lf = lf.borrow();
                    if self.candidate_in(ix, i, ForkRef::of(&lf)) {
                        if !self.candidate_in(ix, i, ForkRef::without_pc(&lf)) {
                            st.push(w);
                        }
                        continue;
                    }
                    let we = &ix.ev[w];
                    let wp = poster(we);
                    if we.a != *a && we.a != *pa && wp != a && wp != pa && is_clean(w) {
                        wit = true;
                        break;
                    }
                    st.push(w);
                }
            }
            if !wit {
                x[i] = 1;
            }
        }
        self.x = x;
    }

    /// Tail: the events of revoked or dropped devices past the watermark, with the revocations
    /// whose tail holds them. Returns the revocations in force.
    pub fn tails(&mut self, ix: &Ix) -> Vec<usize> {
        let n = ix.n;
        self.tail = vec![0; n];
        self.marks = Vec::new();
        let revs: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| {
                matches!(&*ix.ev[i].t, "device_revoke" | "primary_rotate") && self.x[i] == 0
            })
            .collect();
        for &r in &revs {
            let re = &ix.ev[r];
            let covered: Vec<(Id, i64)> = match &*re.t {
                "device_revoke" => vec![(js::id(re.c.s("dk").unwrap_or("")), seen_num(&re.c))],
                _ => self
                    .dropped_s(ix, r, &|x| self.x[x] == 1)
                    .into_iter()
                    .map(|v| {
                        let s = seen_of(re, &v);
                        (v, s)
                    })
                    .collect(),
            };
            for (dev, seen) in covered {
                self.marks.push(Mark {
                    r,
                    dev: dev.clone(),
                    seen,
                });
                for &o in ix.by_dev.get(&dev).map_or(EMPTY, Vec::as_slice) {
                    if !self.in_s(o) || ix.ev[o].seq <= seen || ix.fixed[o] {
                        continue;
                    }
                    let l = self.tail_by.entry(o).or_default();
                    if !l.contains(&r) {
                        l.push(r);
                    }
                    self.tail[o] = 1;
                }
            }
        }
        revs
    }
}

/// The orphan rule (storage only) on the held set `ids` with state `st`: X events with no held
/// descendant, other than the genesis, upgrades and proofs, that are structural candidates, and
/// whose drop leaves FI (on the genesis epoch and every epoch whose rotation is not contested)
/// and the contested identity ops among the held events unchanged; tried in descending id order
/// until nothing more can go. Returns the dropped ids; their headers stay as evidence
/// (`ghosts`), except those `bare` gets: past their device's fork point, no identity op, in no
/// kept header's past, and with F, FI and the contested ops unchanged without the header.
pub fn orphan_drops(
    ids: &[Id],
    st_x: &Set<Id>,
    st_forks: &Forks,
    cx: &dyn Ctx,
    ghosts: &[Id],
    bare: Option<&mut Set<Id>>,
) -> Set<Id> {
    let mut out: Set<Id> = Set::default();
    let mut gone: Set<Id> = Set::default();
    if st_x.is_empty() {
        return out;
    }
    let fp = |e: &[Id], g: &[Id]| {
        let ix = Ix::of(e.iter().map(|s| &**s), cx);
        let mut q = Equiv::new(&ix, None);
        if !g.is_empty() {
            let evs: Vec<(Rc<AclEv>, Rc<Rec>)> =
                g.iter().map(|id| (cx.ev(id), cx.rec(id))).collect();
            q.hdrs = Some(Rc::new(Hdrs::new(&ix, &evs)));
        }
        q.fork_points(&ix);
        q.forks.borrow().clone()
    };
    let full = fp(ids, ghosts);
    let live_key = |k: &str| {
        let ep = &k[k.find('|').map_or(0, |i| i + 1)..];
        ep.is_empty() || !full.rf.contains(ep)
    };
    let key_fi = |m: &Map<Id, i64>| {
        let mut l: Vec<String> = m
            .iter()
            .filter(|(k, _)| live_key(k))
            .map(|(k, v)| format!("{k},{v}"))
            .collect();
        l.sort_by(|a, b| js::cmp(a, b));
        l.join(";")
    };
    let key_f = |m: &Map<Id, i64>| {
        let mut l: Vec<String> = m.iter().map(|(k, v)| format!("{k},{v}")).collect();
        l.sort_by(|a, b| js::cmp(a, b));
        l.join(";")
    };
    let fi_full = key_fi(&full.fi);
    let f_full = key_f(&full.f);
    let rf_same = |q: &Forks, rest: &[Id], skip: Option<&Id>| {
        !full
            .rf
            .iter()
            .any(|x| Some(x) != skip && rest.contains(x) && !q.rf.contains(x))
            && !q.rf.iter().any(|x| !full.rf.contains(x))
    };
    let mut kept: Vec<Id> = ids.to_vec();
    let anc = Ix::of(ids.iter().map(|s| &**s), cx);
    let s = Equiv::new(&anc, None);
    let mut cands: Vec<Id> = st_x
        .iter()
        .filter(|x| anc.at.contains_key(&***x))
        .cloned()
        .collect();
    cands.sort_by(|a, b| js::cmp(b, a));
    let past_has = |x: &Id, id: &Id| {
        let target = anc.at[&**id];
        if let Some(&xi) = anc.at.get(x) {
            return anc.has(xi, target);
        }
        let mut seen: HashSet<Id> = HashSet::new();
        let mut st: Vec<Id> = cx.ev(x).ap.clone();
        while let Some(p) = st.pop() {
            if p == *id {
                return true;
            }
            if !seen.insert(p.clone()) {
                continue;
            }
            if let Some(&pi) = anc.at.get(&p) {
                if anc.has(pi, target) {
                    return true;
                }
                continue;
            }
            st.extend(cx.ev(&p).ap.iter().cloned());
        }
        false
    };
    let st_ref = ForkRef::without_pc(st_forks);
    let mut changed = true;
    while changed {
        changed = false;
        for id in &cands {
            if out.contains(id) {
                continue;
            }
            let e = cx.ev(id);
            if matches!(&*e.t, "upgrade" | "genesis" | "proof") {
                continue;
            }
            let xi = anc.at[&**id];
            if !s.candidate_in(&anc, xi, st_ref) {
                continue;
            }
            if kept.iter().any(|x| x != id && anc.has(anc.at[&**x], xi)) {
                continue;
            }
            let rest: Vec<Id> = kept.iter().filter(|x| *x != id).cloned().collect();
            let h: Vec<Id> = ghosts
                .iter()
                .cloned()
                .chain(out.iter().filter(|x| !gone.contains(*x)).cloned())
                .collect();
            let mut with_id = h.clone();
            with_id.push(id.clone());
            let f2 = fp(&rest, &with_id);
            if key_fi(&f2.fi) != fi_full || !rf_same(&f2, &rest, Some(id)) {
                continue;
            }
            kept = rest.clone();
            out.insert(id.clone());
            changed = true;
            if e.seq < f_of(&full.f, &e.dev) || cx.rec(id).depth >= 0 {
                continue;
            }
            if h.iter().any(|x| past_has(x, id)) {
                continue;
            }
            let f3 = fp(&rest, &h);
            if key_f(&f3.f) != f_full || key_fi(&f3.fi) != fi_full || !rf_same(&f3, &rest, None) {
                continue;
            }
            gone.insert(id.clone());
        }
    }
    if let Some(bare) = bare {
        for x in gone {
            bare.insert(x);
        }
    }
    out
}
