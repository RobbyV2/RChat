//! The packed state codec: statuses of a recorded state in chunked bitsets and ordinals, their
//! deltas, and the shared chunks between a state and the one it was built from.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::equivocation::Forks;
use crate::js::Id;
use crate::reach::Ix;
use crate::rules::{Rank, rkey};

/// Indices per chunk. Start-only: the shifts below assume 2048.
pub const CB: usize = 2048;
pub const CW: usize = CB >> 5;

/// A chunked bitset: chunk k holds indices [k*CB, (k+1)*CB). Chunks are shared between states.
pub type Bits = Vec<Option<Rc<[u32; CW]>>>;
/// Per index, 1 + the ordinal of the stratum it is cut at ([`rank_ord`]), 0 when not cut.
pub type Ords = Vec<Option<Rc<[u32; CB]>>>;

pub fn bit_of(b: &Bits, x: usize) -> bool {
    b.get(x >> 11)
        .and_then(Option::as_ref)
        .is_some_and(|c| (c[(x >> 5) & 63] >> (x & 31)) & 1 == 1)
}

pub fn ord_of(o: &Ords, x: usize) -> u32 {
    o.get(x >> 11)
        .and_then(Option::as_ref)
        .map_or(0, |c| c[x & (CB - 1)])
}

thread_local! {
    static RANKS: RefCell<(Vec<Rank>, HashMap<String, u32>)> = RefCell::default();
}

/// The ordinal of a rank, 1 and up, the same for every state of this thread.
pub fn rank_ord(r: &Rank) -> u32 {
    RANKS.with(|t| {
        let mut t = t.borrow_mut();
        let k = rkey(r);
        if let Some(&o) = t.1.get(&k) {
            return o + 1;
        }
        let o = t.0.len() as u32;
        t.0.push(r.clone());
        t.1.insert(k, o);
        o + 1
    })
}

pub fn ord_rank(o: u32) -> Rank {
    RANKS.with(|t| t.borrow().0[(o - 1) as usize].clone())
}

fn same_words<const N: usize>(a: Option<&Rc<[u32; N]>>, b: Option<&Rc<[u32; N]>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a[..] == b[..],
        _ => false,
    }
}

fn zero(a: &[u32]) -> bool {
    a.iter().all(|w| *w == 0)
}

/// A copy-on-write writer over a base's chunks.
pub struct BitsW {
    b: Bits,
    own: Vec<usize>,
}

impl BitsW {
    pub fn new(base: &Bits) -> BitsW {
        BitsW {
            b: base.clone(),
            own: Vec::new(),
        }
    }
    fn chunk(&mut self, k: usize) -> &mut [u32; CW] {
        if self.b.len() <= k {
            self.b.resize(k + 1, None);
        }
        if !self.own.contains(&k) {
            let c = match &self.b[k] {
                Some(c) => **c,
                None => [0; CW],
            };
            self.b[k] = Some(Rc::new(c));
            self.own.push(k);
        }
        Rc::get_mut(self.b[k].as_mut().expect("made above")).expect("owned")
    }
    pub fn set(&mut self, x: usize, on: bool) {
        if bit_of(&self.b, x) == on {
            return;
        }
        let c = self.chunk(x >> 11);
        match on {
            true => c[(x >> 5) & 63] |= 1 << (x & 31),
            false => c[(x >> 5) & 63] &= !(1 << (x & 31)),
        }
    }
    pub fn done(mut self) -> Bits {
        for &k in &self.own {
            if self.b[k].as_ref().is_some_and(|c| zero(&c[..])) {
                self.b[k] = None;
            }
        }
        self.b
    }
}

/// A copy-on-write writer of ordinals.
pub struct OrdsW {
    o: Ords,
    own: Vec<usize>,
}

impl OrdsW {
    pub fn new(base: &Ords) -> OrdsW {
        OrdsW {
            o: base.clone(),
            own: Vec::new(),
        }
    }
    pub fn put(&mut self, x: usize, v: u32) {
        if ord_of(&self.o, x) == v {
            return;
        }
        let k = x >> 11;
        if self.o.len() <= k {
            self.o.resize(k + 1, None);
        }
        if !self.own.contains(&k) {
            let c = match &self.o[k] {
                Some(c) => **c,
                None => [0; CB],
            };
            self.o[k] = Some(Rc::new(c));
            self.own.push(k);
        }
        Rc::get_mut(self.o[k].as_mut().expect("made above")).expect("owned")[x & (CB - 1)] = v;
    }
    pub fn done(mut self) -> Ords {
        for &k in &self.own {
            if self.o[k].as_ref().is_some_and(|c| zero(&c[..])) {
                self.o[k] = None;
            }
        }
        self.o
    }
}

/// A flat word bitset as chunks, sharing those equal to `base`'s.
pub fn chunked(flat: &[u32], base: &Bits) -> Bits {
    let mut out: Bits = Vec::new();
    let mut k = 0;
    while k * CW < flat.len() {
        let mut c = [0u32; CW];
        let end = flat.len().min((k + 1) * CW);
        c[..end - k * CW].copy_from_slice(&flat[k * CW..end]);
        let b = base.get(k).and_then(Option::as_ref);
        out.push(match b {
            Some(b) if b[..] == c[..] => Some(b.clone()),
            _ if zero(&c) => None,
            _ => Some(Rc::new(c)),
        });
        k += 1;
    }
    out
}

/// Shares every chunk of `b` equal to `base`'s.
pub fn shared_ords(b: Ords, base: &Ords) -> Ords {
    b.into_iter()
        .enumerate()
        .map(|(k, c)| match base.get(k).and_then(Option::as_ref) {
            Some(x) if same_words(c.as_ref(), Some(x)) => Some(x.clone()),
            _ => c,
        })
        .collect()
}

/// Indices set in a chunked bitset, ascending.
pub fn bits_in(b: &Bits) -> impl Iterator<Item = usize> + '_ {
    b.iter().enumerate().flat_map(|(k, c)| {
        c.iter().flat_map(move |c| {
            c.iter().enumerate().flat_map(move |(w, &x)| {
                let mut x = x;
                std::iter::from_fn(move || {
                    if x == 0 {
                        return None;
                    }
                    let t = x.isolate_lowest_one();
                    x ^= t;
                    Some((k << 11) | (w << 5) | t.trailing_zeros() as usize)
                })
            })
        })
    })
}

pub fn ords_in(o: &Ords) -> impl Iterator<Item = (usize, u32)> + '_ {
    o.iter().enumerate().flat_map(|(k, c)| {
        c.iter().flat_map(move |c| {
            c.iter()
                .enumerate()
                .filter(|(_, v)| **v != 0)
                .map(move |(j, v)| ((k << 11) | j, *v))
        })
    })
}

/// The statuses of a recorded state over a downset of the index.
#[derive(Clone)]
pub struct Packed {
    pub len: usize,
    pub set: Bits,
    pub x: Bits,
    pub t: Bits,
    pub v: Bits,
    pub e: Bits,
    /// None: not kept (a content position's state, rendering never reads its cuts); worked out
    /// again from `set` when asked.
    pub cut: RefCell<Option<Ords>>,
    pub forks: Rc<RefCell<Forks>>,
    /// The identity of this state's effective denies, as an epoch key.
    pub token: u64,
    /// The index it is numbered over, and that index's ids.
    pub ix_token: u64,
    pub names: Rc<RefCell<crate::reach::Names>>,
}

pub fn token() -> u64 {
    thread_local! {
        static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    }
    NEXT.with(|n| {
        let t = n.get();
        n.set(t + 1);
        t
    })
}

impl Packed {
    pub fn empty() -> Packed {
        Packed {
            len: 0,
            set: Vec::new(),
            x: Vec::new(),
            t: Vec::new(),
            v: Vec::new(),
            e: Vec::new(),
            cut: RefCell::new(Some(Vec::new())),
            forks: Rc::default(),
            token: token(),
            ix_token: 0,
            names: Rc::default(),
        }
    }
}

/// What a recorded state lists that another doesn't (its persisted form): ids added and removed
/// per status, cuts added or changed (with their strata) and removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StDelta {
    pub x: Option<(Vec<Id>, Vec<Id>)>,
    pub t: Option<(Vec<Id>, Vec<Id>)>,
    pub e: Option<(Vec<Id>, Vec<Id>)>,
    pub v: Option<(Vec<Id>, Vec<Id>)>,
    pub c: Option<Vec<(Id, Rank)>>,
    pub cd: Option<Vec<Id>>,
}

fn bits_delta(ix: &Ix, cur: &Bits, base: &Bits) -> Option<(Vec<Id>, Vec<Id>)> {
    let mut add = Vec::new();
    let mut del = Vec::new();
    for k in 0..cur.len().max(base.len()) {
        let a = cur.get(k).and_then(Option::as_ref);
        let b = base.get(k).and_then(Option::as_ref);
        if same_words(a, b) {
            continue;
        }
        for w in 0..CW {
            let x = a.map_or(0, |a| a[w]);
            let y = b.map_or(0, |b| b[w]);
            let mut d = x ^ y;
            while d != 0 {
                let t = d.isolate_lowest_one();
                let i = (k << 11) | (w << 5) | t.trailing_zeros() as usize;
                match x & t != 0 {
                    true => add.push(ix.ids[i].clone()),
                    false => del.push(ix.ids[i].clone()),
                }
                d ^= t;
            }
        }
    }
    (!add.is_empty() || !del.is_empty()).then_some((add, del))
}

/// The delta of `cur` against `base`, over chunks: O(the chunks that differ). `cuts` gives a
/// state's cuts when it did not keep them.
pub fn diff_packed(
    ix: &Ix,
    cur: &Packed,
    base: &Packed,
    cuts: &dyn Fn(&Packed) -> Ords,
) -> StDelta {
    let c = cur.cut.borrow().clone().unwrap_or_else(|| cuts(cur));
    let b = base.cut.borrow().clone().unwrap_or_else(|| cuts(base));
    let mut changed: Vec<(Id, Rank)> = Vec::new();
    let mut gone: Vec<Id> = Vec::new();
    for k in 0..c.len().max(b.len()) {
        let x = c.get(k).and_then(Option::as_ref);
        let y = b.get(k).and_then(Option::as_ref);
        if same_words(x, y) {
            continue;
        }
        for j in 0..CB {
            let u = x.map_or(0, |x| x[j]);
            let v = y.map_or(0, |y| y[j]);
            if u == v {
                continue;
            }
            let id = ix.ids[(k << 11) | j].clone();
            match u {
                0 => gone.push(id),
                u => changed.push((id, ord_rank(u))),
            }
        }
    }
    StDelta {
        x: bits_delta(ix, &cur.x, &base.x),
        t: bits_delta(ix, &cur.t, &base.t),
        e: bits_delta(ix, &cur.e, &base.e),
        v: bits_delta(ix, &cur.v, &base.v),
        c: (!changed.is_empty()).then_some(changed),
        cd: (!gone.is_empty()).then_some(gone),
    }
}

/// A recorded state Eval(C(ap)) rebuilt from `base`'s and a delta, sharing base's chunks.
pub fn apply_delta(
    ix: &Ix,
    ap: &[Id],
    base: &Packed,
    d: &StDelta,
    forks: Forks,
    cuts: &dyn Fn(&Packed) -> Ords,
) -> Packed {
    let n = ix.n;
    let put = |b: &Bits, x: &Option<(Vec<Id>, Vec<Id>)>| {
        let Some((add, del)) = x else {
            return b.clone();
        };
        let mut w = BitsW::new(b);
        for id in del {
            if let Some(&i) = ix.at.get(id) {
                w.set(i, false);
            }
        }
        for id in add {
            if let Some(&i) = ix.at.get(id) {
                w.set(i, true);
            }
        }
        w.done()
    };
    let base_cut = base.cut.borrow().clone().unwrap_or_else(|| cuts(base));
    let mut cw = OrdsW::new(&base_cut);
    for id in d.cd.iter().flatten() {
        if let Some(&i) = ix.at.get(id) {
            cw.put(i, 0);
        }
    }
    for (id, r) in d.c.iter().flatten() {
        if let Some(&i) = ix.at.get(id) {
            cw.put(i, rank_ord(r));
        }
    }
    let set = match ap.is_empty() {
        true => vec![0u32; (n + 31) >> 5],
        false => ix.closure(ap).0,
    };
    Packed {
        len: n,
        set: chunked(&set, &base.set),
        x: put(&base.x, &d.x),
        t: put(&base.t, &d.t),
        v: put(&base.v, &d.v),
        e: put(&base.e, &d.e),
        cut: RefCell::new(Some(cw.done())),
        forks: Rc::new(RefCell::new(forks)),
        token: token(),
        ix_token: ix.token,
        names: ix.names.clone(),
    }
}

/// Whether two packed states hold the same statuses over the same set.
pub fn same_packed(a: &Packed, b: &Packed, cuts: &dyn Fn(&Packed) -> Ords) -> bool {
    fn eq<const N: usize>(x: &[Option<Rc<[u32; N]>>], y: &[Option<Rc<[u32; N]>>]) -> bool {
        (0..x.len().max(y.len())).all(|k| {
            let p = x
                .get(k)
                .and_then(Option::as_ref)
                .map_or(&[0u32; N][..], |c| &c[..]);
            let q = y
                .get(k)
                .and_then(Option::as_ref)
                .map_or(&[0u32; N][..], |c| &c[..]);
            p == q
        })
    }
    let ca = a.cut.borrow().clone().unwrap_or_else(|| cuts(a));
    let cb = b.cut.borrow().clone().unwrap_or_else(|| cuts(b));
    let (fa, fb) = (a.forks.borrow(), b.forks.borrow());
    let same_map = |x: &crate::reach::Map<Id, i64>, y: &crate::reach::Map<Id, i64>| {
        x.len() == y.len() && x.iter().all(|(k, v)| y.get(k) == Some(v))
    };
    let same_set = |x: &crate::reach::Set<Id>, y: &crate::reach::Set<Id>| {
        x.len() == y.len() && x.iter().all(|k| y.contains(k))
    };
    eq(&a.set, &b.set)
        && eq(&a.x, &b.x)
        && eq(&a.t, &b.t)
        && eq(&a.v, &b.v)
        && eq(&a.e, &b.e)
        && eq(&ca, &cb)
        && same_map(&fa.f, &fb.f)
        && same_map(&fa.fi, &fb.fi)
        && same_set(&fa.rf, &fb.rf)
        && same_set(&fa.pc, &fb.pc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_share_untouched_chunks_and_drop_empty_ones() {
        let mut w = BitsW::new(&Vec::new());
        w.set(5, true);
        w.set(5000, true);
        let a = w.done();
        assert_eq!(bits_in(&a).collect::<Vec<_>>(), vec![5, 5000]);
        let mut w = BitsW::new(&a);
        w.set(5000, false);
        let b = w.done();
        assert!(Rc::ptr_eq(a[0].as_ref().unwrap(), b[0].as_ref().unwrap()));
        assert!(b[2].is_none());
        let flat = {
            let mut f = vec![0u32; 200];
            f[0] = 1 << 5;
            f
        };
        let c = chunked(&flat, &a);
        assert!(Rc::ptr_eq(a[0].as_ref().unwrap(), c[0].as_ref().unwrap()));
    }

    #[test]
    fn ordinals_round_trip() {
        let r = Rank(3.0, crate::js::id("r"));
        let o = rank_ord(&r);
        assert_eq!(rank_ord(&r), o);
        assert_eq!(ord_rank(o), r);
        let mut w = OrdsW::new(&Vec::new());
        w.put(4097, o);
        let ords = w.done();
        assert_eq!(ords_in(&ords).collect::<Vec<_>>(), vec![(4097, o)]);
        assert_eq!(ord_of(&ords, 4097), o);
    }
}
