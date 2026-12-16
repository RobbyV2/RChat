//! Recorded states and the client's incremental evaluator. Every admitted event records St(e).
//! On the head path St(e) is the current state, and an event on the heads changes no earlier
//! status, so the state after `len` events is the evaluator's arrays read below `len`: a snapshot
//! costs O(1) memory. Off the heads, St(e) = Eval(C(ap)) is one evaluation of the downset over the
//! shared index, kept in a merge cache keyed by the sorted parents.

use std::cell::RefCell;
use std::rc::Rc;

use crate::equivocation::Hdrs;
use crate::eval::{FastEval, snap_packed, snap_result, subset_result};
use crate::eval_store::SavedEval;
use crate::js::{self, Id};
use crate::packed::Packed;
use crate::reach::{Ix, Map, Set};
use crate::rules::{AclEv, Cls, Ctx, poster, rkey};
use crate::state::{EvalResult, State, Status, empty_result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub head: usize,
    pub conc: usize,
    pub full: usize,
    pub subsets: usize,
    pub hits: usize,
    pub content_hits: usize,
}

/// The client's evaluator state: one append-only index of every admitted ACL event, the current
/// Eval(S), and the admission states St(e) = Eval(C(ap)) through a merge cache.
pub struct AclState {
    pub ix: Ix,
    fe: Option<Rc<RefCell<FastEval>>>,
    cur: Option<EvalResult>,
    cache: Map<String, EvalResult>,
    cap: usize,
    /// Admission states of content positions, kept for rendering within a count and a byte
    /// budget (a packed state takes about five bits per indexed event).
    content: Map<String, EvalResult>,
    content_cap: usize,
    content_bytes: usize,
    pub stats: CacheStats,
    /// Headers of events storage dropped, outside the index: evidence for the current state only
    /// (no held event has one in its past, so no St(e) reads them).
    hdr_ids: Set<Id>,
    hdr_set: Option<Rc<Hdrs>>,
    snaps: Vec<(u64, usize, Rc<Packed>)>,
}

fn key_of(ap: &[Id]) -> String {
    let mut l: Vec<&Id> = ap.iter().collect();
    l.sort_by(|a, b| js::cmp(a, b));
    l.dedup();
    l.iter().map(|s| &***s).collect::<Vec<&str>>().join(",")
}

fn subset_of(ix: &Ix, bits: &[u32]) -> Rc<Vec<u8>> {
    Rc::new(
        (0..ix.n)
            .map(|i| ((bits[i >> 5] >> (i & 31)) & 1) as u8)
            .collect(),
    )
}

impl AclState {
    pub fn new(cx: &dyn Ctx) -> AclState {
        let ix = Ix::new(cx);
        let l = ix.limits().cache;
        AclState {
            ix,
            fe: None,
            cur: None,
            cache: Map::default(),
            cap: l.merge_cap as usize,
            content: Map::default(),
            content_cap: l.content_cap as usize,
            content_bytes: l.content_bytes as usize,
            stats: CacheStats::default(),
            hdr_ids: Set::default(),
            hdr_set: None,
            snaps: Vec::new(),
        }
    }

    pub fn is_header(&self, id: &str) -> bool {
        self.hdr_ids.contains(id)
    }
    pub fn header_ids(&self) -> &Set<Id> {
        &self.hdr_ids
    }
    pub fn add_header(&mut self, id: &str) {
        self.hdr_ids.insert(js::id(id));
        self.hdr_set = None;
        self.invalidate();
    }
    pub fn drop_header(&mut self, id: &str) {
        if !self.hdr_ids.shift_remove(id) {
            return;
        }
        self.hdr_set = None;
        self.ix.reset_pool_ix();
        self.invalidate();
    }
    pub fn headers(&mut self, cx: &dyn Ctx) -> Option<Rc<Hdrs>> {
        if self.hdr_ids.is_empty() {
            return None;
        }
        if self.hdr_set.is_none() {
            let evs: Vec<_> = self
                .hdr_ids
                .iter()
                .map(|id| (cx.ev(id), cx.rec(id)))
                .collect();
            self.hdr_set = Some(Rc::new(Hdrs::new(&self.ix, &evs)));
        }
        self.hdr_set.clone()
    }
    /// An event next to which headers are evidence (its device, poster or identity has some): it
    /// can't take the head path, which reads none.
    fn near_headers(&mut self, e: &AclEv, cx: &dyn Ctx) -> bool {
        let Some(h) = self.headers(cx) else {
            return false;
        };
        h.by_dev.contains_key(&e.dev)
            || h.by_poster.contains_key(poster(e))
            || h.id_ops.iter().any(|&k| h.list[k].ev.a == e.a)
    }

    /// The current Eval(S) of every indexed event.
    pub fn state(&mut self, cx: &dyn Ctx) -> EvalResult {
        if let Some(c) = &self.cur {
            return c.clone();
        }
        let mut fe = FastEval::new(&self.ix, None);
        fe.eq.hdrs = self.headers(cx);
        fe.compute(&self.ix);
        let fe = Rc::new(RefCell::new(fe));
        let cur = FastEval::result(fe.clone(), &self.ix, true);
        self.fe = Some(fe);
        self.cur = Some(cur.clone());
        cur
    }

    /// The current state as stored.
    pub fn saved(&mut self, cx: &dyn Ctx) -> SavedEval {
        self.state(cx);
        self.fe
            .as_ref()
            .expect("made by state()")
            .borrow()
            .saved(&self.ix)
    }

    /// A stored evaluation of exactly the indexed events, as the current state.
    pub fn adopt(&mut self, s: &SavedEval, cx: &dyn Ctx) {
        let mut fe = FastEval::restored(&self.ix, s);
        fe.eq.hdrs = self.headers(cx);
        let fe = Rc::new(RefCell::new(fe));
        self.cur = Some(FastEval::result(fe.clone(), &self.ix, true));
        self.fe = Some(fe);
    }

    /// The packed form of a recorded state: its own, or a head-path snapshot's built from the
    /// nearest earlier one of the same evaluation (kept for a few), or enumerated.
    pub fn packed_of(&mut self, r: &State) -> Rc<Packed> {
        if let Some(p) = r.packed() {
            return p.clone();
        }
        if let Some((fe, len)) = r.src() {
            let tok = fe.borrow().token;
            let prev = self
                .snaps
                .iter()
                .filter(|(t, l, _)| *t == tok && *l <= len)
                .max_by_key(|(_, l, _)| *l)
                .map(|(_, l, p)| (*l, p.clone()));
            if let Some((l, p)) = &prev
                && *l == len
            {
                return p.clone();
            }
            let p = Rc::new(snap_packed(
                &self.ix,
                &fe.borrow(),
                len,
                prev.as_ref().map(|(l, p)| (*l, &**p)),
            ));
            self.snaps.push((tok, len, p.clone()));
            if self.snaps.len() > self.ix.limits().cache.head_snaps as usize {
                self.snaps.remove(0);
            }
            return p;
        }
        Rc::new(crate::eval::packed_of_sets(&self.ix, r))
    }

    /// The recorded state of the latest-admitted parent in `ap`, which a new state shares chunks
    /// with.
    pub fn base_of(&mut self, ap: &[Id]) -> Option<Rc<Packed>> {
        let bi = ap.iter().filter_map(|p| self.ix.at.get(p).copied()).max()?;
        let local = self.ix.rec[bi].local.get(&self.ix).clone();
        Some(self.packed_of(&local))
    }

    /// The evaluation behind the current state (strata, cuts), for content visibility.
    pub fn evaluation(&mut self, cx: &dyn Ctx) -> Rc<RefCell<FastEval>> {
        self.state(cx);
        self.fe.clone().expect("made by state()")
    }

    fn subset(&mut self, ap: &[Id], light: bool) -> Option<EvalResult> {
        let (bits, size) = self.ix.closure(ap);
        if size == self.ix.n {
            return None;
        }
        let ms = subset_of(&self.ix, &bits);
        let mut fe = FastEval::new(&self.ix, Some(ms));
        fe.compute(&self.ix);
        let base = self.base_of(ap);
        self.stats.subsets += 1;
        Some(subset_result(&self.ix, &fe, light, base.as_deref()))
    }

    /// St(e) for an event with ACL parents `ap` (all indexed): Eval(C(ap)).
    pub fn state_of(&mut self, ap: &[Id], cx: &dyn Ctx) -> EvalResult {
        let key = key_of(ap);
        if let Some(hit) = self.cache.shift_remove(&key) {
            self.cache.insert(key, hit.clone());
            self.stats.hits += 1;
            return hit;
        }
        let r = match self.subset(ap, false) {
            Some(r) => r,
            None => self.state(cx),
        };
        self.cache.insert(key, r.clone());
        if self.cache.len() > self.cap {
            self.cache.shift_remove_index(0);
        }
        r
    }

    /// Eval(C(ap)) worked out again, past every cache (checking a recorded state).
    pub fn fresh_state_of(&mut self, ap: &[Id]) -> EvalResult {
        let (bits, size) = self.ix.closure(ap);
        if size == 0 {
            return empty_result();
        }
        let ms = subset_of(&self.ix, &bits);
        let mut fe = FastEval::new(&self.ix, Some(ms));
        fe.compute(&self.ix);
        subset_result(&self.ix, &fe, false, None)
    }

    /// St(m) of a content position: from the content cache, the merge cache, or one evaluation
    /// that the content cache keeps.
    pub fn content_state_of(&mut self, ap: &[Id], cx: &dyn Ctx) -> EvalResult {
        let key = key_of(ap);
        if let Some(hit) = self.content.shift_remove(&key) {
            self.content.insert(key, hit.clone());
            self.stats.content_hits += 1;
            return hit;
        }
        let r = match self.cache.get(&key) {
            Some(r) => r.clone(),
            None => match self.subset(ap, true) {
                Some(r) => r,
                None => self.state(cx),
            },
        };
        self.content.insert(key, r.clone());
        let per = (self.ix.n as f64 * 5.0) / 8.0 + 256.0;
        let max = self
            .content_cap
            .min(64usize.max((self.content_bytes as f64 / per).floor() as usize));
        while self.content.len() > max {
            self.content.shift_remove_index(0);
        }
        r
    }

    /// Indexes an admitted event (its admission record is in `cx`). An event on the heads of a
    /// fresh current state takes the head path; any other arrival, and a proof (it lowers a fork
    /// point), marks the current state stale.
    pub fn append(&mut self, id: &str, cx: &dyn Ctx) {
        let ev = cx.ev(id);
        let cl = match self.cur.is_some()
            && self.fe.is_some()
            && !ev.ap.is_empty()
            && &*ev.t != "proof"
            && !self.near_headers(&ev, cx)
        {
            true => Some(self.ix.closure(&ev.ap)),
            false => None,
        };
        let on_heads = cl.as_ref().is_some_and(|(_, size)| *size == self.ix.n);
        let conc = !on_heads
            && cl
                .as_ref()
                .is_some_and(|(bits, _)| self.concurrent_ok(&ev, bits, cx));
        let i = self.ix.add(id, cx);
        match (&self.fe, on_heads || conc) {
            (Some(fe), true) => {
                FastEval::append_head(fe, &self.ix, i);
                self.cur = Some(snap_result(fe.clone(), self.ix.n));
                match on_heads {
                    true => self.stats.head += 1,
                    false => self.stats.conc += 1,
                }
            }
            _ => {
                self.cur = None;
                self.fe = None;
                self.stats.full += 1;
            }
        }
    }

    /// The second exact head-path case: e is no deny of any kind, no event concurrent with it is
    /// one or of e's identity, and Eval(S) agrees with St(e) on every event of C(ap). Then
    /// Eval(S ∪ {e}) = Eval(S) ⊕ e.
    fn concurrent_ok(&mut self, e: &AclEv, bits: &[u32], cx: &dyn Ctx) -> bool {
        if cx.rec(&e.id).cls == Cls::D || &*e.t == "genesis" {
            return false;
        }
        let in_c = |x: usize| (bits[x >> 5] >> (x & 31)) & 1 == 1;
        let ix = &self.ix;
        for x in 0..ix.n {
            if in_c(x) {
                continue;
            }
            if ix.ev[x].a == e.a || ix.is_d[x] {
                return false;
            }
        }
        let st = self.state_of(&e.ap, cx);
        let ix = &self.ix;
        let fe = self.fe.as_ref().expect("a current state").borrow();
        let (mut nx, mut nt, mut ne, mut nc) = (0, 0, 0, 0);
        for x in (0..ix.n).filter(|&x| in_c(x)) {
            if fe.eq.x[x] == 1 {
                nx += 1;
            }
            if fe.eq.tail[x] == 1 {
                nt += 1;
            }
            if fe.is_eff_i(x) {
                ne += 1;
            }
            if fe.cut_ord(x) >= 0 {
                nc += 1;
            }
        }
        let cuts = st.cuts(ix);
        if nx != st.size(ix, Status::X)
            || nt != st.size(ix, Status::Tail)
            || ne != st.size(ix, Status::Eff)
            || nc != cuts.len()
        {
            return false;
        }
        let at = |id: &Id| ix.at.get(id).copied();
        let all_on = |s: Status, on: &dyn Fn(usize) -> bool| {
            st.all(ix, s).iter().all(|id| at(id).is_some_and(on))
        };
        if !all_on(Status::X, &|x| fe.eq.x[x] == 1)
            || !all_on(Status::Tail, &|x| fe.eq.tail[x] == 1)
            || !all_on(Status::Eff, &|x| fe.is_eff_i(x))
        {
            return false;
        }
        cuts.iter().all(|(id, k)| {
            at(id).is_some_and(|x| {
                fe.cut_ord(x) >= 0 && fe.cut_rank(x).is_some_and(|r| rkey(&r) == rkey(k))
            })
        })
    }

    /// Forgets the current state (the next `state` re-runs the stratum loop over the kept
    /// index), and every cached state, which may have read the headers or contents that changed.
    pub fn invalidate(&mut self) {
        self.cur = None;
        self.fe = None;
        self.cache.clear();
        self.content.clear();
        self.snaps.clear();
    }
}
