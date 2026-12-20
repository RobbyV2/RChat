//! Eval(S): the stratified evaluation over an index. Views are keyed and lazy (`facts`); every
//! authority check is such a view.

use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::equivocation::{Equiv, ForkRef, Forks, Hdrs, Mark, seen_of};
use crate::facts::{ChanReader, Sets, View, full_facts};
use crate::js::{self, C, Fields, Id};
use crate::packed::{
    BitsW, Ords, OrdsW, Packed, bits_in, chunked, ord_rank, rank_ord, shared_ords, token,
};
use crate::reach::{EMPTY, Ix, Map, Set, chain_cover, first_true, push_m};
use crate::rules::{
    AclEv, AuthCtx, Ctx, EVERYONE, KICK, Rank, Target, admin_rank, auth_core, bot, cmp, device_ok,
    exposed_to, gt, is_revocation_t, is_withdrawal_t, min_r, neg, perms_q, poster,
    protected_target, relayed, rkey, target, top,
};
use crate::state::{EvalResult, Kind, Snap, State, Status};
use crate::worlds::W;

/// What the strata above the one being processed decided, and this stratum's cuts so far; or, for
/// a head append, the decisions above a rank of the final state.
#[derive(Clone)]
pub struct Strat<'a> {
    pub s: i64,
    pub kk: Rank,
    fe: &'a FastEval,
    above: bool,
}

impl Strat<'_> {
    #[allow(non_snake_case)]
    pub fn K(&self, x: usize) -> bool {
        match self.above {
            true => self
                .fe
                .cut_rank(x)
                .is_some_and(|r| cmp(&r, &self.kk) == Ordering::Greater),
            false => {
                let o = self.fe.cut_ord(x);
                o >= 0 && (o as i64) < self.s
            }
        }
    }
    pub fn here(&self, x: usize) -> bool {
        !self.above && self.fe.cut_ord(x) as i64 == self.s
    }
    pub fn void_k(&self, x: usize) -> bool {
        self.fe.eq.x[x] == 1 || self.fe.eq.tail[x] == 1 || self.K(x)
    }
    pub fn high(&self, x: usize) -> bool {
        let o = self.fe.eff_ord(x);
        match self.above {
            true => {
                o == -1
                    || self
                        .fe
                        .eff_rank(x)
                        .is_some_and(|r| cmp(&r, &self.kk) == Ordering::Greater)
            }
            false => o >= -1 && (o as i64) < self.s,
        }
    }
    pub fn in_s(&self, x: usize) -> bool {
        self.fe.eq.in_s(x)
    }
    pub fn is_x(&self, x: usize) -> bool {
        self.fe.eq.x[x] == 1
    }
}

/// What an authority check is anchored at: an indexed operation o (B(o), St(o)), or a content
/// event (C(m.ap), St(m)), which is never in the index.
pub trait Anchor {
    fn e(&self) -> &Rc<AclEv>;
    fn in_b(&self, x: usize) -> bool;
    fn hi(&self) -> usize;
    fn lo(&self) -> &EvalResult;
    /// The admission state's statuses by index, when they are numbered over this index.
    fn li(&self) -> Option<crate::state::Idx<'_>>;
}

/// An op's anchor: B(o) by its ancestor bitset, its admission state's statuses by index.
pub struct OpAnchor<'a> {
    ix: &'a Ix,
    o: usize,
    lo: EvalResult,
    li_ok: bool,
}

pub fn anchor_of(ix: &Ix, o: usize) -> Rc<OpAnchor<'_>> {
    let lo = ix.rec[o].local.get(ix).clone();
    let li_ok = lo.idx().is_some_and(|li| li.ix_token() == ix.token);
    Rc::new(OpAnchor { ix, o, lo, li_ok })
}

impl Anchor for OpAnchor<'_> {
    fn e(&self) -> &Rc<AclEv> {
        &self.ix.ev[self.o]
    }
    fn in_b(&self, x: usize) -> bool {
        self.ix.has(self.o, x)
    }
    fn hi(&self) -> usize {
        self.o
    }
    fn lo(&self) -> &EvalResult {
        &self.lo
    }
    fn li(&self) -> Option<crate::state::Idx<'_>> {
        match self.li_ok {
            true => self.lo.idx(),
            false => None,
        }
    }
}

pub type NPred<'a> = Option<&'a dyn Fn(usize) -> bool>;

/// V_o(K ∪ N, +D) (mode R, resources) and V°_o(K, N) (mode O, obstacles).
pub struct OpView<'a> {
    ix: &'a Ix,
    pub an: Rc<dyn Anchor + 'a>,
    st: Option<Strat<'a>>,
    resources: bool,
    n: NPred<'a>,
    pub extra: RefCell<Rc<BTreeSet<usize>>>,
    ov: Cell<Option<(usize, f64)>>,
}

impl OpView<'_> {
    fn recorded(&self, x: usize) -> Option<crate::state::Idx<'_>> {
        match x < self.an.hi() {
            true => self.an.li(),
            false => None,
        }
    }
    pub fn lo_void(&self, x: usize) -> bool {
        match self.recorded(x) {
            Some(li) => li.void(x),
            None => self.an.lo().has(self.ix, Status::Void, &self.ix.ids[x]),
        }
    }
    pub fn lo_eff(&self, x: usize) -> bool {
        match self.recorded(x) {
            Some(li) => li.eff(x),
            None => self.an.lo().has(self.ix, Status::Eff, &self.ix.ids[x]),
        }
    }
    fn has_extra(&self, x: usize) -> bool {
        self.extra.borrow().contains(&x)
    }
}

impl Sets for OpView<'_> {
    fn in_e(&self, x: usize) -> bool {
        self.an.in_b(x) || self.has_extra(x)
    }
    fn in_d(&self, x: usize) -> bool {
        self.an.in_b(x)
    }
    fn extra_e(&self) -> Vec<usize> {
        self.extra.borrow().iter().copied().collect()
    }
    fn hi_e(&self, _ix: &Ix) -> usize {
        self.an.hi()
    }
    fn is_xv(&self, x: usize) -> bool {
        match self.recorded(x) {
            Some(li) => li.x(x),
            None => self.an.lo().has(self.ix, Status::X, &self.ix.ids[x]),
        }
    }
    fn is_void(&self, x: usize) -> bool {
        if self.lo_void(x) {
            return true;
        }
        let Some(st) = &self.st else { return false };
        if self.ix.is_d[x] || !self.an.in_b(x) {
            return false;
        }
        if st.K(x) {
            return true;
        }
        self.resources && self.n.is_some_and(|n| n(x))
    }
    fn is_eff(&self, x: usize) -> bool {
        if self.resources {
            return self.has_extra(x) || self.lo_eff(x);
        }
        if !self.lo_eff(x) {
            return false;
        }
        let Some(st) = &self.st else { return true };
        if !self.ix.is_d[x] {
            return true;
        }
        if st.K(x) {
            return false;
        }
        !self.n.is_some_and(|n| n(x))
    }
    fn pos_at(&self, ix: &Ix, x: usize) -> f64 {
        match self.ov.get() {
            Some((ox, p)) if ox == x => p,
            _ => ix.ev[x].c.n("pos").unwrap_or(f64::NAN),
        }
    }
}

/// V_γ (no `later`) and V_γ^p (the decisions after p, removed).
pub struct CauseView<'a> {
    ix: &'a Ix,
    g: usize,
    st: Strat<'a>,
    later: Option<Rc<HashSet<usize>>>,
}

impl<'a> CauseView<'a> {
    /// V_γ of cause `g` under the decisions `st`.
    pub fn new(ix: &'a Ix, g: usize, st: Strat<'a>) -> CauseView<'a> {
        CauseView {
            ix,
            g,
            st,
            later: None,
        }
    }
}

impl Sets for CauseView<'_> {
    fn in_e(&self, x: usize) -> bool {
        self.st.in_s(x) && !self.ix.has(x, self.g)
    }
    fn is_xv(&self, x: usize) -> bool {
        self.st.is_x(x)
    }
    fn is_void(&self, x: usize) -> bool {
        self.st.void_k(x)
    }
    fn is_eff(&self, x: usize) -> bool {
        self.st.high(x) && !self.later.as_ref().is_some_and(|l| l.contains(&x))
    }
}

/// The final state: S with X ∪ cut ∪ Tail voided and the effective denies.
pub struct FullView<'a> {
    void_a: &'a [u8],
    eff_a: &'a [u8],
    ms: Option<&'a [u8]>,
    xa: &'a [u8],
}

impl Sets for FullView<'_> {
    fn in_e(&self, x: usize) -> bool {
        self.ms.is_none_or(|m| m.get(x) == Some(&1))
    }
    fn is_xv(&self, x: usize) -> bool {
        self.xa.get(x) == Some(&1)
    }
    fn is_void(&self, x: usize) -> bool {
        self.void_a.get(x) == Some(&1)
    }
    fn is_eff(&self, x: usize) -> bool {
        self.eff_a.get(x) == Some(&1)
    }
}

/// `w` beats `w2` in the stratified register: the higher k, then the lower pos, then the lower id.
pub fn beats_i(ix: &Ix, w: usize, w2: usize) -> bool {
    let c = cmp(ix.k(w), ix.k(w2));
    if c != Ordering::Equal {
        return c == Ordering::Greater;
    }
    let p = ix.ev[w].c.n("pos").unwrap_or(f64::NAN);
    let p2 = ix.ev[w2].c.n("pos").unwrap_or(f64::NAN);
    p < p2 || (p == p2 && js::lt(&ix.ids[w], &ix.ids[w2]))
}

/// The position hull over L* (`star`) and its non-removable writes (`tops`): a write w is the
/// value for some removal set iff every top that beats w is below w or below a write of L* that is
/// not after w and does not beat w.
pub fn hull_from_star(ix: &Ix, star: &[usize], tops: &[usize], min: bool) -> Option<f64> {
    let pos = |x: usize| ix.ev[x].c.n("pos").unwrap_or(f64::NAN);
    let mut cand: Vec<usize> = star.to_vec();
    cand.sort_by(|&a, &b| {
        let d = match min {
            true => pos(a) - pos(b),
            false => pos(b) - pos(a),
        };
        d.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
    });
    for &w in &cand {
        let ok = tops.iter().all(|&y| {
            if y == w || !beats_i(ix, y, w) || ix.before(y, w) {
                return true;
            }
            star.iter()
                .any(|&k| k != w && ix.before(y, k) && !ix.before(w, k) && !beats_i(ix, k, w))
        });
        if ok {
            return Some(pos(w));
        }
    }
    None
}

/// The channels of a view, as authority reads them.
struct ViewChan<'v, 'a>(&'v View<'a, OpView<'a>>);

impl ChanReader for ViewChan<'_, '_> {
    fn channel(&self, ch: &str) -> Option<C> {
        self.0.channel(ch)
    }
    fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
        self.0.overwrite(ch, subj)
    }
    fn rows(&self, subj: &str) -> Vec<(Id, C)> {
        self.0.overwrites_of(subj)
    }
}

/// The monotone authority context (authorized_{K,N}(o, +D)) over keyed lazy views.
pub struct Mono<'a> {
    ix: &'a Ix,
    an: Rc<dyn Anchor + 'a>,
    st: Option<Strat<'a>>,
    n: NPred<'a>,
    pub fr: View<'a, OpView<'a>>,
    pub fo: View<'a, OpView<'a>>,
    me_v: RefCell<Option<Rank>>,
    memo_r: RefCell<HashMap<Id, Rank>>,
}

impl<'a> Mono<'a> {
    pub fn new(
        ix: &'a Ix,
        an: Rc<dyn Anchor + 'a>,
        st: Option<Strat<'a>>,
        n: NPred<'a>,
        extra: BTreeSet<usize>,
    ) -> Mono<'a> {
        let view = |resources: bool, extra: BTreeSet<usize>| {
            View::new(
                ix,
                OpView {
                    ix,
                    an: an.clone(),
                    st: st.clone(),
                    resources,
                    n,
                    extra: RefCell::new(Rc::new(extra)),
                    ov: Cell::new(None),
                },
            )
        };
        let fr = view(true, extra);
        let fo = view(false, BTreeSet::new());
        Mono {
            ix,
            an,
            st,
            n,
            fr,
            fo,
            me_v: RefCell::new(None),
            memo_r: RefCell::new(HashMap::new()),
        }
    }

    pub fn reset_me(&self) {
        *self.me_v.borrow_mut() = None;
    }

    /// PosHull over the writes `in_l` of R with removable writes `rem`: `None` when L* holds no
    /// removable write (then the hull is the plain register value), `Some(None)` when no write
    /// is the value for every removal set.
    fn hull_scan(
        &self,
        r: &str,
        in_l: &dyn Fn(usize) -> bool,
        rem: &dyn Fn(usize) -> bool,
        min: bool,
        extra: &[usize],
    ) -> Option<Option<f64>> {
        let ix = self.ix;
        let hi0 = self.an.hi();
        let ws = ix.pos_w.get(r).map_or(EMPTY, Vec::as_slice);
        let cov = ix.pos_cov(r);
        let mut star: Vec<usize> = Vec::new();
        let mut tops: Vec<usize> = Vec::new();
        let mut any_rem = false;
        // Takes `x` (the `k`th write of R) into L*; answers whether the scan stops there.
        let mut take = |x: usize, k: usize| {
            if tops.iter().any(|&y| ix.before(x, y)) {
                return false;
            }
            star.push(x);
            if rem(x) {
                any_rem = true;
                return false;
            }
            tops.push(x);
            cov[k]
        };
        let mut stop = false;
        let a = first_true(0, ws.len(), |m| ws[m] >= hi0);
        let mut ex: Vec<usize> = extra.iter().copied().filter(|&x| x >= hi0).collect();
        ex.sort_unstable_by(|p, q| q.cmp(p));
        for x in ex {
            let lo = first_true(a, ws.len(), |m| ws[m] >= x);
            if lo < ws.len() && ws[lo] == x && in_l(x) && take(x, lo) {
                stop = true;
            }
            if stop {
                break;
            }
        }
        let mut k = a;
        while k > 0 && !stop {
            k -= 1;
            if in_l(ws[k]) && take(ws[k], k) {
                stop = true;
            }
        }
        if !any_rem {
            return None;
        }
        Some(hull_from_star(ix, &star, &tops, min))
    }

    /// The author's rank as a resource: PosHull⁻ over N's cut position grants of a held role.
    pub fn me(&self) -> Rank {
        if let Some(m) = self.me_v.borrow().as_ref() {
            return m.clone();
        }
        let ix = self.ix;
        let a = self.an.e().a.clone();
        let fr = &self.fr;
        let me = if ix.owners.contains(&a) {
            top()
        } else if !fr.mem(&a) {
            neg()
        } else {
            let mut me = bot();
            let extra: Vec<usize> = fr.s.extra_e();
            for r in fr.holds(&a).iter() {
                let mut p = fr.pos(r).unwrap_or(-1.0);
                if let (Some(n), Some(st)) = (self.n, &self.st) {
                    let an = &self.an;
                    let in_l = |x: usize| {
                        if !fr.s.in_e(x) {
                            return false;
                        }
                        let in_b = an.in_b(x);
                        let bv = fr.s.lo_void(x) || (in_b && !ix.is_d[x] && st.K(x));
                        if &*ix.ev[x].t == "role_create" {
                            return ix.ids[x] == *r && !bv;
                        }
                        fr.s.has_extra(x)
                            || fr.s.lo_eff(x)
                            || (!bv && ix.rec[x].cls == crate::rules::Cls::G)
                    };
                    let rem = |x: usize| {
                        &*ix.ev[x].t == "role_move" && !ix.is_d[x] && an.in_b(x) && !st.K(x) && n(x)
                    };
                    if let Some(h) = self.hull_scan(r, &in_l, &rem, true, &extra) {
                        p = h.unwrap_or(p);
                    }
                }
                let q = Rank(p, r.clone());
                if gt(&q, &me) {
                    me = q;
                }
            }
            me
        };
        *self.me_v.borrow_mut() = Some(me.clone());
        me
    }

    pub fn obs_rank_of(&self, r: &str) -> Rank {
        if r == EVERYONE {
            return bot();
        }
        if let Some(v) = self.memo_r.borrow().get(r) {
            return v.clone();
        }
        let fo = &self.fo;
        let mut p = fo.pos(r).unwrap_or(-1.0);
        if let (Some(n), Some(st)) = (self.n, &self.st) {
            let ix = self.ix;
            let an = &self.an;
            let rem = |x: usize| {
                &*ix.ev[x].t == "role_move" && ix.is_d[x] && an.in_b(x) && !st.K(x) && n(x)
            };
            let in_l = |x: usize| {
                if !an.in_b(x) {
                    return false;
                }
                if &*ix.ev[x].t == "role_create" {
                    return &*ix.ids[x] == r && !fo.s.is_void(x);
                }
                rem(x)
                    || fo.s.is_eff(x)
                    || (!fo.s.is_void(x) && ix.rec[x].cls == crate::rules::Cls::G)
            };
            if let Some(h) = self.hull_scan(r, &in_l, &rem, false, &[]) {
                p = h.unwrap_or(p);
            }
        }
        let out = Rank(p, js::id(r));
        self.memo_r.borrow_mut().insert(js::id(r), out.clone());
        out
    }

    pub fn rank_t(&self, t: &str) -> Rank {
        if self.ix.owners.contains(t) {
            return top();
        }
        if !self.fo.mem(t) {
            return neg();
        }
        let mut r = bot();
        for role in self.fo.holds(t).iter() {
            let q = self.obs_rank_of(role);
            if gt(&q, &r) {
                r = q;
            }
        }
        r
    }

    pub fn authorized(&self) -> bool {
        let e = self.an.e().clone();
        if !device_ok(&e, &self.fr) {
            return false;
        }
        let me = || self.me();
        let rank_of = |r: &str| self.obs_rank_of(r);
        let rank_t = |t: &str| self.rank_t(t);
        let chan = ViewChan(&self.fr);
        let x = AuthCtx {
            fr: &self.fr,
            fo: &self.fo,
            me: &me,
            rank_of: &rank_of,
            rank_t: &rank_t,
            rules: self.ix.rules(),
            chan: Some(&chan),
        };
        auth_core(&e, &x, None)
    }

    /// Authorized with the author's rank at its floor and every obstacle rank at its ceiling: if
    /// this holds, the op is authorized under any cuts that are all role moves.
    pub fn floor_authorized(&self) -> bool {
        let ix = self.ix;
        let e = self.an.e().clone();
        let a = &e.a;
        let fr = &self.fr;
        let fo = &self.fo;
        let me = if ix.owners.contains(a) {
            top()
        } else if fr.mem(a) {
            bot()
        } else {
            neg()
        };
        let me_f = || me.clone();
        let rank_of = |r: &str| if r == EVERYONE { bot() } else { top() };
        let rank_t = |t: &str| {
            if ix.owners.contains(t) {
                top()
            } else if !fo.mem(t) {
                neg()
            } else if !fo.holds(t).is_empty() {
                top()
            } else {
                bot()
            }
        };
        let chan = ViewChan(fr);
        let x = AuthCtx {
            fr,
            fo,
            me: &me_f,
            rank_of: &rank_of,
            rank_t: &rank_t,
            rules: ix.rules(),
            chan: Some(&chan),
        };
        device_ok(&e, fr) && auth_core(&e, &x, None)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EvalStats {
    pub strata: usize,
    pub causes: usize,
    pub max_causes: usize,
    pub broken_tests: usize,
    pub worlds: usize,
    pub fallbacks: usize,
    pub max_classes: usize,
    pub max_region: usize,
    pub max_flat: usize,
    pub probes: usize,
    pub terms: usize,
    pub floor_skips: usize,
}

/// The cascade of a stratum as content visibility reads it later: its causes and what decides
/// whether a world of causes makes each of the stratum's cuts on its own.
pub struct StratumInfo {
    pub s: i64,
    pub kk: Rank,
    pub causes: Vec<usize>,
    dc: HashMap<usize, W>,
    um: RefCell<HashMap<usize, W>>,
    gm: HashMap<usize, W>,
    casc_top: Option<HashMap<usize, bool>>,
    casc: RefCell<HashMap<usize, HashMap<W, bool>>>,
    wm: RefCell<HashMap<usize, WMemo>>,
}

#[derive(Default)]
struct WMemo {
    t: Vec<W>,
    f: Vec<W>,
    tr: Vec<Trace>,
}

struct Trace {
    xs: Vec<usize>,
    a: Vec<bool>,
    v: bool,
}

/// Per role, the highest position known to break an op and the lowest known not to.
pub type Intervals = HashMap<Id, (f64, f64)>;
/// The maximal position writes of a role in an op's past.
type MaxW = Rc<Vec<usize>>;

/// One stratum's context: its decisions above, the memos of its tests.
pub struct Sx<'a> {
    pub fe: &'a FastEval,
    pub ix: &'a Ix,
    pub st: Strat<'a>,
    ks_memo: RefCell<HashMap<usize, Rank>>,
    auth_k: RefCell<HashMap<usize, bool>>,
    auth_k_mono: RefCell<HashMap<usize, Rc<Mono<'a>>>>,
    sig_memo: RefCell<HashMap<usize, HashMap<String, bool>>>,
    pub ivl: RefCell<HashMap<usize, Intervals>>,
    mx_memo: RefCell<HashMap<(usize, Id), MaxW>>,
    v_memo: RefCell<HashMap<String, Rc<View<'a, CauseView<'a>>>>>,
}

impl<'a> Sx<'a> {
    pub fn new(fe: &'a FastEval, ix: &'a Ix, st: Strat<'a>) -> Sx<'a> {
        Sx {
            fe,
            ix,
            st,
            ks_memo: RefCell::default(),
            auth_k: RefCell::default(),
            auth_k_mono: RefCell::default(),
            sig_memo: RefCell::default(),
            ivl: RefCell::default(),
            mx_memo: RefCell::default(),
            v_memo: RefCell::default(),
        }
    }
    fn kk(&self) -> &Rank {
        &self.st.kk
    }
    pub fn alive(&self, i: usize) -> bool {
        self.fe.eq.in_s(i) && self.fe.cut_ord(i) < 0 && !self.ix.fixed[i]
    }
    fn live_deny(&self, i: usize) -> bool {
        self.alive(i) && self.fe.eq.x[i] == 0 && self.fe.eq.tail[i] == 0 && self.ix.is_d[i]
    }
    fn at_k(&self, i: usize) -> bool {
        cmp(self.ix.k(i), self.kk()) == Ordering::Equal
    }
    fn mono<'b>(&'b self, o: usize, n: NPred<'b>, extra: BTreeSet<usize>) -> Mono<'b> {
        Mono::new(
            self.ix,
            anchor_of(self.ix, o),
            Some(self.st.clone()),
            n,
            extra,
        )
    }
    pub fn kstar(&self, o: usize, n: NPred<'_>) -> Rank {
        let ix = self.ix;
        if ix.is_d[o] {
            return ix.k(o).clone();
        }
        if n.is_none()
            && let Some(v) = self.ks_memo.borrow().get(&o)
        {
            return v.clone();
        }
        let mut extra = BTreeSet::new();
        for d in self.fe.relevant_highs(ix, &ix.ev[o].a) {
            if self.st.high(d) && self.fe.frontier(ix, o, d) {
                extra.insert(d);
            }
        }
        let me = Mono::new(ix, anchor_of(ix, o), Some(self.st.clone()), n, extra).me();
        let v = min_r(ix.k(o), &me);
        if n.is_none() {
            self.ks_memo.borrow_mut().insert(o, v.clone());
        }
        v
    }
    pub fn below(&self, o: usize, n: NPred<'_>) -> bool {
        let ix = self.ix;
        cmp(ix.k(o), self.kk()) == Ordering::Less
            || (!ix.is_d[o] && cmp(&self.kstar(o, n), self.kk()) == Ordering::Less)
    }
    fn at_or_below(&self, o: usize) -> bool {
        let ix = self.ix;
        cmp(ix.k(o), self.kk()) != Ordering::Greater
            || (!ix.is_d[o] && cmp(&self.kstar(o, None), self.kk()) != Ordering::Greater)
    }
    pub fn authorized_k(&self, o: usize) -> bool {
        if let Some(v) = self.auth_k.borrow().get(&o) {
            return *v;
        }
        let m = Rc::new(Mono::new(
            self.ix,
            anchor_of(self.ix, o),
            Some(self.st.clone()),
            None,
            BTreeSet::new(),
        ));
        self.auth_k_mono.borrow_mut().insert(o, m.clone());
        let v = m.authorized();
        self.auth_k.borrow_mut().insert(o, v);
        v
    }
    pub fn mono_k(&self, o: usize) -> Rc<Mono<'a>> {
        self.authorized_k(o);
        if let Some(m) = self.auth_k_mono.borrow().get(&o) {
            return m.clone();
        }
        let m = Rc::new(Mono::new(
            self.ix,
            anchor_of(self.ix, o),
            Some(self.st.clone()),
            None,
            BTreeSet::new(),
        ));
        self.auth_k_mono.borrow_mut().insert(o, m.clone());
        m
    }
    pub fn floor_k(&self, o: usize) -> bool {
        self.mono_k(o).floor_authorized()
    }
    fn uses_exact(&self, o: usize, d: usize) -> bool {
        !self.mono(o, None, BTreeSet::from([d])).authorized()
    }
    /// The maximal position writes of R in B(o), from the top, stopping at a covering one.
    pub fn max_w(&self, o: usize, r: &str) -> Rc<Vec<usize>> {
        let key = (o, js::id(r));
        if let Some(m) = self.mx_memo.borrow().get(&key) {
            return m.clone();
        }
        let ix = self.ix;
        let ws = ix.pos_w.get(r).map_or(EMPTY, Vec::as_slice);
        let cov = ix.pos_cov(r);
        let a = first_true(0, ws.len(), |h| ws[h] >= o);
        let mut m: Vec<usize> = Vec::new();
        let mut k = a;
        while k > 0 {
            k -= 1;
            let x = ws[k];
            if !ix.has(o, x) {
                continue;
            }
            if m.iter().any(|&y| ix.has(y, x)) {
                continue;
            }
            m.push(x);
            if cov[k] {
                break;
            }
        }
        let m = Rc::new(m);
        self.mx_memo.borrow_mut().insert(key, m.clone());
        m
    }
    /// Whether o's authority relies on what deny d takes away. A deny on a role that o has not
    /// seen changes o's resources only through the role: memoized per op and per (R, b) or R; a
    /// covering move is monotone in its position, so each op keeps the highest position known to
    /// break it and the lowest not to.
    pub fn uses(&self, o: usize, d: usize) -> bool {
        if !self.authorized_k(o) {
            return false;
        }
        let ix = self.ix;
        let de = &ix.ev[d];
        if ix.has(o, d) {
            return self.uses_exact(o, d);
        }
        let role = de.c.s("role").unwrap_or("");
        let key = match &*de.t {
            "role_del" => Some(format!("d|{role}")),
            "role_bits" if !de.c.yes("on") => Some(format!(
                "b|{role}|{}",
                js::num(de.c.n("bit").unwrap_or(f64::NAN))
            )),
            _ => None,
        };
        if let Some(key) = key {
            if let Some(v) = self.sig_memo.borrow().get(&o).and_then(|m| m.get(&key)) {
                return *v;
            }
            let v = self.uses_exact(o, d);
            self.sig_memo
                .borrow_mut()
                .entry(o)
                .or_default()
                .insert(key, v);
            return v;
        }
        if &*de.t == "role_move" {
            for &x in self.max_w(o, role).iter() {
                if !ix.has(d, x) {
                    return self.uses_exact(o, d);
                }
            }
            let p = de.c.n("pos").unwrap_or(f64::NAN);
            let iv = self
                .ivl
                .borrow_mut()
                .entry(o)
                .or_default()
                .entry(js::id(role))
                .or_insert((f64::INFINITY, f64::NEG_INFINITY))
                .to_owned();
            if p >= iv.0 {
                return false;
            }
            if p <= iv.1 {
                return true;
            }
            let v = self.uses_exact(o, d);
            let mut ivl = self.ivl.borrow_mut();
            let iv = ivl
                .entry(o)
                .or_default()
                .entry(js::id(role))
                .or_insert((f64::INFINITY, f64::NEG_INFINITY));
            match v {
                true => iv.1 = iv.1.max(p),
                false => iv.0 = iv.0.min(p),
            }
            return v;
        }
        self.uses_exact(o, d)
    }
    pub fn v_of(&self, g: usize) -> Rc<View<'a, CauseView<'a>>> {
        let key = g.to_string();
        if let Some(v) = self.v_memo.borrow().get(&key) {
            return v.clone();
        }
        let v = Rc::new(View::new(
            self.ix,
            CauseView {
                ix: self.ix,
                g,
                st: self.st.clone(),
                later: None,
            },
        ));
        self.v_memo.borrow_mut().insert(key, v.clone());
        v
    }
    pub fn v_for(&self, g: usize, p: usize) -> Rc<View<'a, CauseView<'a>>> {
        let ix = self.ix;
        let mut later: Vec<usize> = self
            .fe
            .relevant_highs(ix, &ix.ev[p].a)
            .into_iter()
            .filter(|&d| ix.has(d, p))
            .collect();
        later.sort_unstable();
        if later.is_empty() {
            return self.v_of(g);
        }
        let key = format!(
            "{g}|{}",
            later
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if let Some(v) = self.v_memo.borrow().get(&key) {
            return v.clone();
        }
        let v = Rc::new(View::new(
            ix,
            CauseView {
                ix,
                g,
                st: self.st.clone(),
                later: Some(Rc::new(later.into_iter().collect())),
            },
        ));
        self.v_memo.borrow_mut().insert(key, v.clone());
        v
    }
    /// Exposure to every cause of this stratum other than revocations and withdrawals, decided
    /// by the author's rank bound alone (true), or to be read in the cause's view (false).
    pub fn bound_exposed(&self, pe: &AclEv) -> bool {
        if self.ix.owners.contains(&pe.a) {
            return false;
        }
        let ub = self.fe.rank_bound(self.ix, &pe.a);
        match &*pe.t == "join" {
            true => cmp(&ub, self.kk()) == Ordering::Less,
            false => !gt(&ub, self.kk()),
        }
    }
    pub fn exposed_e(
        &self,
        pe: &AclEv,
        g: usize,
        v: &dyn Fn() -> Rc<View<'a, CauseView<'a>>>,
    ) -> bool {
        let ix = self.ix;
        let ge = &ix.ev[g];
        if ix.owners.contains(&pe.a) {
            return false;
        }
        let g_facts = crate::facts::local_facts(ix, g);
        if is_revocation_t(&ge.t) {
            if !gt(&self.fe.rank_bound(ix, &pe.a), self.kk()) {
                return true;
            }
        } else if &*pe.t == "join"
            && is_withdrawal_t(&ge.t)
            && perms_q(&*g_facts, &ge.a) & KICK == 0
        {
            return false;
        } else if self.bound_exposed(pe) {
            return true;
        }
        exposed_to(pe, ge, &*g_facts, &*v(), self.kk())
    }
    pub fn exposed(&self, p: usize, g: usize, v: &dyn Fn() -> Rc<View<'a, CauseView<'a>>>) -> bool {
        self.exposed_e(&self.ix.ev[p], g, v)
    }

    fn info_in_w(&self, info: &StratumInfo, x: usize, w: &W) -> bool {
        if info.dc.get(&x).is_some_and(|d| d.meets(w)) {
            return true;
        }
        if let Some(top) = &info.casc_top {
            return top.get(&x) == Some(&true)
                && (&self.u(info, x) & info.gm.get(&x).unwrap_or(&W::empty()))
                    .minus(w)
                    .is_zero();
        }
        let wx = w & &self.u(info, x);
        !wx.is_zero() && self.cascade_in(info, x, &wx)
    }

    fn u(&self, info: &StratumInfo, p: usize) -> W {
        if let Some(m) = info.um.borrow().get(&p) {
            return m.clone();
        }
        let ix = self.ix;
        let pe = &ix.ev[p];
        let m = if !ix.owners.contains(&pe.a)
            && &*pe.t != "join"
            && !gt(&self.fe.rank_bound(ix, &pe.a), self.kk())
        {
            W::below(info.causes.len())
        } else {
            let is: Vec<usize> = info
                .causes
                .iter()
                .enumerate()
                .filter(|(_, g)| self.exposed(p, **g, &|| self.v_for(**g, p)))
                .map(|(i, _)| i)
                .collect();
            W::of(&is)
        };
        info.um.borrow_mut().insert(p, m.clone());
        m
    }

    fn cascade_in(&self, info: &StratumInfo, q: usize, wq: &W) -> bool {
        if let Some(v) = info.casc.borrow().get(&q).and_then(|m| m.get(wq)) {
            return *v;
        }
        let ix = self.ix;
        let s = self.st.s;
        let mut v = false;
        if self.authorized_k(q) {
            let known = {
                let wm = info.wm.borrow();
                wm.get(&q).and_then(|m| {
                    if m.t.iter().any(|t| t.within(wq)) {
                        return Some(true);
                    }
                    if m.f.iter().any(|f| wq.within(f)) {
                        return Some(false);
                    }
                    None
                })
            };
            let known = known.or_else(|| {
                let traces: Vec<(Vec<usize>, Vec<bool>, bool)> = info
                    .wm
                    .borrow()
                    .get(&q)
                    .map(|m| {
                        m.tr.iter()
                            .map(|t| (t.xs.clone(), t.a.clone(), t.v))
                            .collect()
                    })
                    .unwrap_or_default();
                traces.into_iter().find_map(|(xs, a, tv)| {
                    xs.iter()
                        .zip(&a)
                        .all(|(&x, &ans)| self.info_in_w(info, x, wq) == ans)
                        .then_some(tv)
                })
            });
            match known {
                Some(k) => v = k,
                None => {
                    let xs: RefCell<Vec<usize>> = RefCell::default();
                    let ans: RefCell<Vec<bool>> = RefCell::default();
                    let asked: RefCell<HashMap<usize, bool>> = RefCell::default();
                    let n = |x: usize| {
                        if !ix.has(q, x) || self.fe.cut_ord(x) as i64 != s {
                            return false;
                        }
                        if let Some(a) = asked.borrow().get(&x) {
                            return *a;
                        }
                        let a = self.info_in_w(info, x, wq);
                        asked.borrow_mut().insert(x, a);
                        xs.borrow_mut().push(x);
                        ans.borrow_mut().push(a);
                        a
                    };
                    self.fe.stats.borrow_mut().broken_tests += 1;
                    v = self.below(q, Some(&n))
                        && !self.mono(q, Some(&n), BTreeSet::new()).authorized();
                    info.wm.borrow_mut().entry(q).or_default().tr.push(Trace {
                        xs: xs.into_inner(),
                        a: ans.into_inner(),
                        v,
                    });
                }
            }
            let mut wm = info.wm.borrow_mut();
            let m = wm.entry(q).or_default();
            match v {
                true => {
                    if !m.t.iter().any(|t| t.within(wq)) {
                        m.t.retain(|t| !wq.within(t));
                        m.t.push(wq.clone());
                    }
                }
                false => {
                    if !m.f.iter().any(|f| wq.within(f)) {
                        m.f.retain(|f| !f.within(wq));
                        m.f.push(wq.clone());
                    }
                }
            }
        }
        info.casc
            .borrow_mut()
            .entry(q)
            .or_default()
            .insert(wq.clone(), v);
        v
    }
}

impl StratumInfo {
    /// Whether world `w` (cause indices) makes the stratum's cut of `x`.
    pub fn in_w(&self, fe: &FastEval, ix: &Ix, x: usize, w: &W) -> bool {
        if fe.cut_ord(x) as i64 != self.s {
            return false;
        }
        let sx = Sx::new(fe, ix, fe.strat(self.s, self.kk.clone()));
        sx.info_in_w(self, x, w)
    }
    /// Whether `p`'s author is exposed to cause `g` of this stratum.
    pub fn exposed(&self, fe: &FastEval, ix: &Ix, p: &AclEv, g: usize) -> bool {
        let sx = Sx::new(fe, ix, fe.strat(self.s, self.kk.clone()));
        sx.exposed_e(p, g, &|| sx.v_of(g))
    }
}

/// Eval(S) over an index.
pub struct FastEval {
    pub eq: Equiv,
    cut_ord: Vec<Cell<i32>>,
    cut_rank: Vec<Cell<u32>>,
    eff_ord: Vec<Cell<i32>>,
    eff_rank: Vec<Cell<u32>>,
    infos: RefCell<Vec<Rc<StratumInfo>>>,
    /// Taken from storage: the stratum loop's own records weren't kept, and the first read of
    /// them runs it.
    adopted: Cell<bool>,
    pub stats: RefCell<EvalStats>,
    max_pos: RefCell<HashMap<Id, f64>>,
    high_by_target: RefCell<Map<Id, Vec<usize>>>,
    high_by_role: RefCell<Map<Id, Vec<usize>>>,
    /// This evaluation's identity: its epoch key.
    pub token: u64,
    /// The index it runs over, and that index's ids.
    pub ix_token: u64,
    pub names: Rc<RefCell<crate::reach::Names>>,
}

fn cells(n: usize, v: i32) -> Vec<Cell<i32>> {
    (0..n).map(|_| Cell::new(v)).collect()
}

impl FastEval {
    pub fn new(ix: &Ix, ms: Option<Rc<Vec<u8>>>) -> FastEval {
        FastEval {
            eq: Equiv::new(ix, ms),
            cut_ord: Vec::new(),
            cut_rank: Vec::new(),
            eff_ord: Vec::new(),
            eff_rank: Vec::new(),
            infos: RefCell::default(),
            adopted: Cell::new(false),
            stats: RefCell::default(),
            max_pos: RefCell::default(),
            high_by_target: RefCell::default(),
            high_by_role: RefCell::default(),
            token: token(),
            ix_token: ix.token,
            names: ix.names.clone(),
        }
    }

    pub fn cut_ord(&self, i: usize) -> i32 {
        self.cut_ord.get(i).map_or(-1, Cell::get)
    }
    pub fn cut_rank(&self, i: usize) -> Option<Rank> {
        match self.cut_rank.get(i).map_or(0, Cell::get) {
            0 => None,
            o => Some(ord_rank(o)),
        }
    }
    pub fn eff_ord(&self, i: usize) -> i32 {
        self.eff_ord.get(i).map_or(-2, Cell::get)
    }
    pub fn eff_rank(&self, i: usize) -> Option<Rank> {
        match self.eff_rank.get(i).map_or(0, Cell::get) {
            0 => None,
            o => Some(ord_rank(o)),
        }
    }
    fn set_cut(&self, i: usize, s: i32, kk: &Rank) {
        self.cut_ord[i].set(s);
        self.cut_rank[i].set(rank_ord(kk));
    }

    /// The stratum loop's records, run again first for an adopted evaluation.
    pub fn strata_info(&self, ix: &Ix) -> Vec<Rc<StratumInfo>> {
        if self.adopted.get() {
            self.rerun(ix);
        }
        self.infos.borrow().clone()
    }

    /// The highest position any write in S gives role R (an upper bound in every view), or -1.
    pub fn max_pos_of(&self, ix: &Ix, r: &str) -> f64 {
        if let Some(m) = self.max_pos.borrow().get(r) {
            return *m;
        }
        let mut m: f64 = -1.0;
        for &x in ix.pos_w.get(r).map_or(EMPTY, Vec::as_slice) {
            m = js_max(m, ix.ev[x].c.n("pos").unwrap_or(f64::NAN));
        }
        self.max_pos.borrow_mut().insert(js::id(r), m);
        m
    }
    /// An upper bound of rank(P) in every view of S.
    pub fn rank_bound(&self, ix: &Ix, p: &str) -> Rank {
        if ix.owners.contains(p) {
            return top();
        }
        if ix.admin_ev.contains_key(p) {
            return admin_rank();
        }
        let mut r = bot();
        for role in ix.ever_held.get(p).into_iter().flatten() {
            let q = Rank(self.max_pos_of(ix, role), role.clone());
            if gt(&q, &r) {
                r = q;
            }
        }
        r
    }
    fn note_effective(&self, ix: &Ix, d: usize) {
        let e = &ix.ev[d];
        let s = |k: &str| e.c.s(k).unwrap_or("").to_string();
        match &*e.t {
            "kick" | "ban" | "revoke" | "admin" => {
                push_m(&mut self.high_by_target.borrow_mut(), &s("to"), d)
            }
            "leave" => push_m(&mut self.high_by_target.borrow_mut(), &e.a, d),
            "role_move" | "role_bits" | "role_del" => {
                push_m(&mut self.high_by_role.borrow_mut(), &s("role"), d)
            }
            _ => {}
        }
    }
    /// The effective denies against member P: kick, ban and revoke of P, and P's own leave.
    pub fn against_member(&self, p: &str) -> Vec<usize> {
        self.high_by_target
            .borrow()
            .get(p)
            .cloned()
            .unwrap_or_default()
    }
    /// The effective higher denies that can change P's rank: the only ones that matter for k*
    /// and V_γ^p.
    pub fn relevant_highs(&self, ix: &Ix, p: &str) -> Vec<usize> {
        let mut out = self.against_member(p);
        let roles = self.high_by_role.borrow();
        for r in ix.ever_held.get(p).into_iter().flatten() {
            out.extend(roles.get(r).map_or(EMPTY, Vec::as_slice));
        }
        out
    }
    /// frontier(o, d): o did not see d as effective.
    pub fn frontier(&self, ix: &Ix, o: usize, d: usize) -> bool {
        if o == d || ix.has(d, o) {
            return false;
        }
        if !ix.has(o, d) {
            return true;
        }
        let lo = ix.rec[o].local.get(ix);
        match lo.idx().filter(|li| li.ix_token() == ix.token) {
            Some(li) => !li.eff(d),
            None => !lo.has(ix, Status::Eff, &ix.ids[d]),
        }
    }

    pub fn in_s(&self, i: usize) -> bool {
        self.eq.in_s(i)
    }
    pub fn is_void_i(&self, i: usize) -> bool {
        self.eq.x.get(i) == Some(&1) || self.eq.tail.get(i) == Some(&1) || self.cut_ord(i) >= 0
    }
    pub fn is_eff_i(&self, i: usize) -> bool {
        self.eff_ord(i) >= -1
    }
    /// The epoch's eff: the final state and every head-path snapshot of this evaluation agree on
    /// it over their common events.
    pub fn ep_eff(&self, i: usize) -> bool {
        self.in_s(i) && self.eff_ord(i) >= -1
    }

    /// The decisions of the strata above `s`, as its stratum context.
    pub fn strat(&self, s: i64, kk: Rank) -> Strat<'_> {
        Strat {
            s,
            kk,
            fe: self,
            above: false,
        }
    }
    /// The decisions above stratum `kk` of the final state, as a stratum context (no cuts at
    /// kk).
    pub fn above(&self, kk: Rank) -> Strat<'_> {
        Strat {
            s: -1,
            kk,
            fe: self,
            above: true,
        }
    }

    pub fn compute(&mut self, ix: &Ix) {
        self.eq.fork_points(ix);
        self.eq.void_set(ix);
        let revs = self.eq.tails(ix);
        let n = ix.n;
        self.cut_ord = cells(n, -1);
        self.cut_rank = (0..n).map(|_| Cell::new(0)).collect();
        self.eff_ord = cells(n, -2);
        self.eff_rank = (0..n).map(|_| Cell::new(0)).collect();
        for r in revs {
            self.eff_ord[r].set(-1);
        }
        let mut strata: Map<String, Rank> = Map::default();
        let mut tail_at: Map<Id, Vec<usize>> = Map::default();
        for &i in &self.eq.order {
            let k = ix.k(i);
            if self.eq.tail[i] == 1 {
                strata.insert(rkey(k), k.clone());
                push_m(&mut tail_at, &rkey(k), i);
            } else if self.eq.x[i] == 0 && ix.is_d[i] && !ix.fixed[i] {
                strata.insert(rkey(k), k.clone());
            }
        }
        let mut strata: Vec<Rank> = strata.into_values().collect();
        strata.sort_by(|a, b| cmp(b, a));
        self.stats.borrow_mut().strata = strata.len();
        let this: &FastEval = self;
        for (s, kk) in strata.iter().enumerate() {
            let here = tail_at.get(rkey(kk).as_str()).cloned().unwrap_or_default();
            this.stratum(ix, s as i64, kk.clone(), &here);
        }
    }

    pub fn run(mut self, ix: &Ix) -> EvalResult {
        self.compute(ix);
        FastEval::result(Rc::new(RefCell::new(self)), ix, false)
    }

    fn stratum(&self, ix: &Ix, s: i64, kk: Rank, tail_here: &[usize]) {
        let sx = Sx::new(self, ix, self.strat(s, kk.clone()));
        let mut direct: Map<usize, Vec<usize>> = Map::default();
        let add_d = |direct: &mut Map<usize, Vec<usize>>, g: usize, o: usize| {
            direct.entry(g).or_default().push(o)
        };

        // 0. revocation cuts: tail ops at this stratum, attributed to every revocation whose
        // tail holds them
        for &o in tail_here {
            if sx.alive(o) {
                for &r in self.eq.tail_by.get(&o).expect("a tail op has revocations") {
                    add_d(&mut direct, r, o);
                }
            }
        }

        // 1. self-denies at kk: effective; they cut their author's ops that did not see them
        let denies: Vec<usize> = ix
            .denies_at
            .get(rkey(&kk).as_str())
            .cloned()
            .unwrap_or_default();
        let selves: Vec<usize> = denies
            .iter()
            .copied()
            .filter(|&d| sx.live_deny(d) && ix.is_self_d[d] && sx.at_k(d))
            .collect();
        let mut self_cuts: HashSet<usize> = HashSet::new();
        for &sd in &selves {
            for &o in ix.by_author.get(&ix.ev[sd].a).map_or(EMPTY, Vec::as_slice) {
                if !sx.alive(o) || o == sd || ix.is_self_d[o] {
                    continue;
                }
                if !sx.at_or_below(o) || !self.frontier(ix, o, sd) {
                    continue;
                }
                if sx.uses(o, sd) {
                    self_cuts.insert(o);
                    add_d(&mut direct, sd, o);
                }
            }
        }

        // 2. other denies at kk: effective unless their target is protected in V_d
        let eff_ns: Vec<usize> = denies
            .iter()
            .copied()
            .filter(|&d| {
                sx.live_deny(d)
                    && !ix.is_self_d[d]
                    && sx.at_k(d)
                    && !self_cuts.contains(&d)
                    && !self.protected_fast(ix, d, &kk, &|g| sx.v_of(g))
            })
            .collect();

        // 3. frontier cuts over the readers of what the deny can take away
        let mut stamp: Vec<usize> = vec![usize::MAX; ix.n];
        let mut by_role_mv: Map<Id, Vec<usize>> = Map::default();
        let mut by_clr: Map<String, Vec<usize>> = Map::default();
        let mut order3: Vec<usize> = Vec::new();
        for &d in &eff_ns {
            let de = &ix.ev[d];
            let role = de.c.s("role").unwrap_or("");
            match &*de.t {
                "role_move" => push_m(&mut by_role_mv, role, d),
                "role_del" => by_clr.entry(format!("d|{role}")).or_default().push(d),
                "role_bits" if !de.c.yes("on") => by_clr
                    .entry(format!(
                        "b|{role}|{}",
                        js::num(de.c.n("bit").unwrap_or(f64::NAN))
                    ))
                    .or_default()
                    .push(d),
                _ => order3.push(d),
            }
        }
        for &d in &order3 {
            let de = &ix.ev[d];
            let tg = target(de, &*crate::facts::local_facts(ix, d));
            let mut visit = |o: usize| {
                if stamp[o] == d {
                    return;
                }
                stamp[o] = d;
                if !sx.alive(o) || !self.frontier(ix, o, d) {
                    return;
                }
                let same_target =
                    !ix.is_d[o] && matches!(&tg, Target::Member(w) if *w == ix.ev[o].a);
                let ok = match same_target {
                    true => sx.at_or_below(o),
                    false => sx.below(o, None),
                };
                if !ok {
                    return;
                }
                let exposed = match same_target {
                    true => sx.exposed(o, d, &|| sx.v_of(d)),
                    false => sx.exposed(o, d, &|| sx.v_for(d, o)),
                };
                if !exposed {
                    return;
                }
                if sx.uses(o, d) {
                    add_d(&mut direct, d, o);
                }
            };
            self.readers(ix, d, &mut visit);
        }
        let mv = self.chain_cuts(&sx, &by_role_mv, &by_clr, &mut direct);

        // 4. the cascade with exact per-cause protection
        let cause_set: BTreeSet<usize> = selves
            .iter()
            .chain(&eff_ns)
            .copied()
            .filter(|g| direct.contains_key(g) || mv.cut_by.contains(g))
            .chain(
                direct
                    .keys()
                    .copied()
                    .filter(|&g| is_revocation_t(&ix.ev[g].t)),
            )
            .collect();
        let mut causes: Vec<usize> = cause_set
            .iter()
            .copied()
            .filter(|g| !mv.block_role.contains_key(g))
            .collect();
        causes.sort_by(|&a, &b| js::cmp(&ix.ids[a], &ix.ids[b]));
        let term_dc = mv.masks(&mut causes, &cause_set);
        {
            let mut stats = self.stats.borrow_mut();
            stats.causes += causes.len();
            stats.max_causes = stats.max_causes.max(causes.len());
        }
        if !causes.is_empty() {
            let info = self.cascade(&sx, causes, &direct, term_dc);
            // what the stratum kept for content visibility holds only results; its caches are
            // built again by what asks
            info.casc.borrow_mut().clear();
            info.wm.borrow_mut().clear();
            self.infos.borrow_mut().push(Rc::new(info));
        }
        for &d in selves.iter().chain(&eff_ns) {
            self.eff_ord[d].set(s as i32);
            self.eff_rank[d].set(rank_ord(&kk));
            self.note_effective(ix, d);
        }
    }

    /// Step 3 for the effective moves, bit clears and deletions at this stratum: per role (per
    /// role and bit, for clears) they are split into chains per author and device, and each
    /// reader is matched against each chain by binary search. The cuts of a mover chain's
    /// covering range are a range term (chain, lo, hi, r) found by probes; those of a clearer
    /// chain's concurrent range are one role-wide `uses` test, a term without threshold.
    fn chain_cuts(
        &self,
        sx: &Sx<'_>,
        by_role_mv: &Map<Id, Vec<usize>>,
        by_clr: &Map<String, Vec<usize>>,
        direct: &mut Map<usize, Vec<usize>>,
    ) -> ChainCuts {
        let ix = sx.ix;
        struct Ch {
            c: Vec<usize>,
            rk: Vec<usize>,
            role: usize,
        }
        struct Rl {
            gs: Vec<usize>,
            terms: bool,
        }
        let mut chains: Vec<Ch> = Vec::new();
        let mut roles: Vec<Rl> = Vec::new();
        let mut terms: Map<usize, Vec<usize>> = Map::default();
        let mut ep_l: HashMap<u64, HashMap<usize, Option<Vec<usize>>>> = HashMap::new();
        let ne_list = |ep_l: &mut HashMap<u64, HashMap<usize, Option<Vec<usize>>>>,
                       chains: &[Ch],
                       o: usize,
                       ci: usize|
         -> Option<Vec<usize>> {
            let lo = ix.rec[o].local.get(ix);
            let li = lo.idx()?;
            let same = li.ix_token() == ix.token;
            let key = li.ep_key();
            let m = ep_l.entry(key).or_default();
            if let Some(l) = m.get(&ci) {
                return l.clone();
            }
            let c = &chains[ci].c;
            let l = match same {
                false => None,
                true => Some(
                    c.iter()
                        .enumerate()
                        .filter(|(_, x)| !li.ep_eff(**x))
                        .map(|(j, _)| j)
                        .collect(),
                ),
            };
            m.insert(ci, l.clone());
            l
        };
        let chains_of = |chains: &mut Vec<Ch>, gs: &[usize], ri: usize| -> Vec<usize> {
            let rk: HashMap<usize, usize> = gs.iter().enumerate().map(|(i, &d)| (d, i)).collect();
            let mut runs_by: Map<String, Vec<Vec<usize>>> = Map::default();
            let mut sorted = gs.to_vec();
            sorted.sort_unstable();
            for d in sorted {
                let k = format!("{}\u{1}{}", ix.ev[d].a, ix.ev[d].dev);
                let runs = runs_by.entry(k).or_default();
                chain_cover(ix, d, runs);
            }
            let mut chs = Vec::new();
            for rs in runs_by.into_values() {
                for c in rs {
                    chs.push(chains.len());
                    let r = c.iter().map(|d| rk[d]).collect();
                    chains.push(Ch { c, rk: r, role: ri });
                }
            }
            chs
        };
        // fr: per chain, the range concurrent with o; seen: the chain's events in B(o) that o's
        // admission state does not hold effective
        let mut fr: Vec<(usize, usize, usize)> = Vec::new();
        let mut seen: Vec<usize> = Vec::new();
        let frontier_of = |ep_l: &mut HashMap<u64, HashMap<usize, Option<Vec<usize>>>>,
                           chains: &[Ch],
                           fr: &mut Vec<(usize, usize, usize)>,
                           seen: &mut Vec<usize>,
                           o: usize,
                           chs: &[usize]|
         -> bool {
            fr.clear();
            seen.clear();
            for &ci in chs {
                let c = &chains[ci].c;
                let m = c.len();
                let pa = first_true(0, m, |j| !ix.has(o, c[j]));
                let pb = first_true(pa, m, |j| ix.has(c[j], o));
                if pa < pb && c[pa] != o {
                    fr.push((ci, pa, pb));
                }
                if pa > 0 {
                    match ne_list(ep_l, chains, o, ci) {
                        Some(l) => {
                            for &t in l.iter().take_while(|&&t| t < pa) {
                                seen.push(c[t]);
                            }
                        }
                        None => {
                            for &x in &c[..pa] {
                                if self.frontier(ix, o, x) {
                                    seen.push(x);
                                }
                            }
                        }
                    }
                }
            }
            !fr.is_empty() || !seen.is_empty()
        };
        // A reader o of a group: whether its rank bound decides its exposure to the group's
        // denies, after the pair test on the entries o saw but not as effective.
        let pair = |direct: &mut Map<usize, Vec<usize>>, all_exp: bool, o: usize, d: usize| {
            if (all_exp || sx.exposed(o, d, &|| sx.v_for(d, o))) && sx.uses(o, d) {
                direct.entry(d).or_default().push(o);
            }
        };
        let reader_of = |ep_l: &mut HashMap<u64, HashMap<usize, Option<Vec<usize>>>>,
                         chains: &[Ch],
                         fr: &mut Vec<(usize, usize, usize)>,
                         seen: &mut Vec<usize>,
                         direct: &mut Map<usize, Vec<usize>>,
                         o: usize,
                         chs: &[usize]|
         -> Option<bool> {
            if !sx.alive(o)
                || ix.owners.contains(&ix.ev[o].a)
                || !frontier_of(ep_l, chains, fr, seen, o, chs)
            {
                return None;
            }
            if !sx.below(o, None) || !sx.authorized_k(o) {
                return None;
            }
            let all_exp = sx.bound_exposed(&ix.ev[o]);
            for &d in seen.iter() {
                pair(direct, all_exp, o, d);
            }
            Some(all_exp)
        };
        let mut rd_memo: Map<String, Vec<usize>> = Map::default();
        let mut rd_stamp: Vec<usize> = Vec::new();
        for (r, l) in by_role_mv {
            let ri = roles.len();
            let mut gs = l.clone();
            let pos = |d: usize| ix.ev[d].c.n("pos").unwrap_or(f64::NAN);
            gs.sort_by(|&x, &y| {
                let d = pos(x) - pos(y);
                match d.partial_cmp(&0.0) {
                    Some(Ordering::Equal) | None => x.cmp(&y),
                    Some(o) => o,
                }
            });
            let gpos: Vec<f64> = gs.iter().map(|&d| pos(d)).collect();
            let chs = chains_of(&mut chains, &gs, ri);
            roles.push(Rl { gs, terms: false });
            let mut guess: i64 = (gpos.len() >> 1) as i64;
            let mut thr = |o: usize, d_s: usize| -> usize {
                let probe: OnceCell<Rc<Mono<'_>>> = OnceCell::new();
                let f = |p: f64| -> bool {
                    let iv = sx
                        .ivl
                        .borrow_mut()
                        .entry(o)
                        .or_default()
                        .entry(r.clone())
                        .or_insert((f64::INFINITY, f64::NEG_INFINITY))
                        .to_owned();
                    if p >= iv.0 {
                        return false;
                    }
                    if p <= iv.1 {
                        return true;
                    }
                    let m = probe.get_or_init(|| sx.mono_k(o));
                    let v = self.pos_probe(m, d_s, r, p);
                    let mut ivl = sx.ivl.borrow_mut();
                    let iv = ivl
                        .entry(o)
                        .or_default()
                        .entry(r.clone())
                        .or_insert((f64::INFINITY, f64::NEG_INFINITY));
                    match v {
                        true => iv.1 = iv.1.max(p),
                        false => iv.0 = iv.0.min(p),
                    }
                    v
                };
                let n = gpos.len();
                let g = guess.clamp(0, n as i64) as usize;
                let mut lo = 0;
                let mut hi = n;
                if g > 0 {
                    match f(gpos[g - 1]) {
                        true => lo = g,
                        false => hi = g - 1,
                    }
                }
                if lo == g && g < n {
                    match f(gpos[g]) {
                        true => lo = g + 1,
                        false => hi = g,
                    }
                }
                while lo < hi {
                    let md = (lo + hi) >> 1;
                    match f(gpos[md]) {
                        true => lo = md + 1,
                        false => hi = md,
                    }
                }
                guess = lo as i64;
                lo
            };
            let mut move_op = |o: usize,
                               chains: &[Ch],
                               roles: &mut Vec<Rl>,
                               terms: &mut Map<usize, Vec<usize>>,
                               ep_l: &mut HashMap<u64, HashMap<usize, Option<Vec<usize>>>>,
                               fr: &mut Vec<(usize, usize, usize)>,
                               seen: &mut Vec<usize>,
                               direct: &mut Map<usize, Vec<usize>>| {
                let Some(all_exp) = reader_of(ep_l, chains, fr, seen, direct, o, &chs) else {
                    return;
                };
                for &(ci, a, b) in fr.iter() {
                    let c = &chains[ci].c;
                    if !all_exp {
                        for &x in &c[a..b] {
                            pair(direct, false, o, x);
                        }
                        continue;
                    }
                    let mw = sx.max_w(o, r);
                    let pc = first_true(a, b, |j| mw.iter().all(|&x| ix.has(c[j], x)));
                    for &x in &c[a..pc] {
                        pair(direct, true, o, x);
                    }
                    if pc < b {
                        let rr = thr(o, c[pc]);
                        if rr > 0 {
                            let t = terms.entry(o).or_default();
                            t.extend([ci, pc, b, rr]);
                            roles[ri].terms = true;
                            self.stats.borrow_mut().terms += 1;
                        }
                    }
                }
            };
            for p in ix.held_by.get(r).into_iter().flatten() {
                if ix.owners.contains(p) {
                    continue;
                }
                for key in ix.ad_of.get(p).into_iter().flatten() {
                    let runs = ix.runs_of(key);
                    for run in runs.iter() {
                        let ns = match self.eq.ms.is_some() {
                            true => first_true(0, run.len(), |j| !self.in_s(run[j])),
                            false => run.len(),
                        };
                        for &o in &run[..ns] {
                            move_op(
                                o, &chains, &mut roles, &mut terms, &mut ep_l, &mut fr, &mut seen,
                                direct,
                            );
                        }
                    }
                }
            }
        }
        // a concurrent clear of (R, b) or deletion of R changes uses(o, ·) the same way whichever
        // it is, so an exposed reader is a direct cut of the whole range or of none of it
        for l in by_clr.values() {
            let ri = roles.len();
            let mut gs = l.clone();
            gs.sort_unstable();
            let chs = chains_of(&mut chains, &gs, ri);
            let first = gs[0];
            roles.push(Rl {
                gs: gs.clone(),
                terms: false,
            });
            let key = format!(
                "{}|{}",
                ix.ev[first].t,
                ix.ev[first].c.s("role").unwrap_or("")
            );
            if !rd_memo.contains_key(&key) {
                let k = rd_memo.len();
                if rd_stamp.is_empty() {
                    rd_stamp = vec![usize::MAX; ix.n];
                }
                let mut out = Vec::new();
                self.readers(ix, first, &mut |o| {
                    if rd_stamp[o] == k {
                        return;
                    }
                    rd_stamp[o] = k;
                    out.push(o);
                });
                rd_memo.insert(key.clone(), out);
            }
            for &o in &rd_memo[&key] {
                let Some(all_exp) =
                    reader_of(&mut ep_l, &chains, &mut fr, &mut seen, direct, o, &chs)
                else {
                    continue;
                };
                for &(ci, a, b) in fr.iter() {
                    let c = &chains[ci].c;
                    if !all_exp {
                        for &x in &c[a..b] {
                            pair(direct, false, o, x);
                        }
                    } else if sx.uses(o, c[a]) {
                        terms.entry(o).or_default().extend([ci, a, b, gs.len()]);
                        roles[ri].terms = true;
                        self.stats.borrow_mut().terms += 1;
                    }
                }
            }
        }
        let mut cut_by: HashSet<usize> = HashSet::new();
        let mut by_chain: Map<usize, Vec<usize>> = Map::default();
        for ts in terms.values() {
            for t in ts.chunks(4) {
                by_chain.entry(t[0]).or_default().extend([t[1], t[2], t[3]]);
            }
        }
        for (&ci, ts) in &by_chain {
            let ch = &chains[ci];
            let m = ch.c.len();
            let mut best = vec![-1i64; m];
            let mut nxt: Vec<usize> = (0..=m).collect();
            let find = |nxt: &mut Vec<usize>, mut j: usize| {
                let mut r = j;
                while nxt[r] != r {
                    r = nxt[r];
                }
                while nxt[j] != r {
                    let q = nxt[j];
                    nxt[j] = r;
                    j = q;
                }
                r
            };
            let mut ord: Vec<usize> = (0..ts.len() / 3).collect();
            ord.sort_by(|&p, &q| ts[3 * q + 2].cmp(&ts[3 * p + 2]));
            for k in ord {
                let (lo, hi, r) = (ts[3 * k], ts[3 * k + 1], ts[3 * k + 2]);
                let mut j = find(&mut nxt, lo);
                while j < hi {
                    best[j] = r as i64;
                    nxt[j] = j + 1;
                    j = find(&mut nxt, j + 1);
                }
            }
            for (j, &rank) in best.iter().enumerate() {
                if (ch.rk[j] as i64) < rank {
                    cut_by.insert(ch.c[j]);
                }
            }
        }
        let mut block_role: HashMap<usize, usize> = HashMap::new();
        for (ri, rl) in roles.iter().enumerate() {
            if rl.terms {
                for &d in &rl.gs {
                    block_role.insert(d, ri);
                }
            }
        }
        ChainCuts {
            cut_by,
            block_role,
            roles: roles.into_iter().map(|r| (r.gs, r.terms)).collect(),
            chains: chains.into_iter().map(|c| (c.c, c.role)).collect(),
            terms,
        }
    }

    /// A probe of a covering move: whether placing it (`d_s`) at position `p` breaks the op's
    /// authority.
    fn pos_probe(&self, m: &Mono<'_>, d_s: usize, r: &str, p: f64) -> bool {
        let fr = &m.fr;
        let ex0 = fr.s.extra.replace(Rc::new(BTreeSet::from([d_s])));
        fr.s.ov.set(Some((d_s, p)));
        fr.reset_pos(r);
        m.reset_me();
        self.stats.borrow_mut().probes += 1;
        let v = !m.authorized();
        fr.s.extra.replace(ex0);
        fr.s.ov.set(None);
        fr.reset_pos(r);
        m.reset_me();
        v
    }

    /// protectedTarget, skipping the view when the target's rank bound decides it.
    pub fn protected_fast<'v>(
        &self,
        ix: &'v Ix,
        d: usize,
        kk: &Rank,
        v_of: &dyn Fn(usize) -> Rc<View<'v, CauseView<'v>>>,
    ) -> bool {
        let de = &ix.ev[d];
        let st = crate::facts::local_facts(ix, d);
        match target(de, &*st) {
            Target::Member(who) => {
                if ix.owners.contains(&who) {
                    return true;
                }
                if cmp(&self.rank_bound(ix, &who), kk) == Ordering::Less {
                    return false;
                }
            }
            Target::Role(who) => {
                if !gt(&Rank(self.max_pos_of(ix, &who), who.clone()), kk) {
                    return false;
                }
            }
            Target::SelfOnly(_) | Target::None => return false,
        }
        protected_target(de, &*st, &*v_of(d), kk)
    }

    /// The operations whose resources a deny d can change (the authority index): step 3 visits
    /// only these.
    fn readers(&self, ix: &Ix, d: usize, visit: &mut dyn FnMut(usize)) {
        let e = &ix.ev[d];
        let c = &e.c;
        let s = |k: &str| c.s(k).unwrap_or("");
        let each = |l: Option<&Vec<usize>>, visit: &mut dyn FnMut(usize)| {
            for &o in l.map_or(EMPTY, Vec::as_slice) {
                visit(o);
            }
        };
        let ops_of = |p: &str, visit: &mut dyn FnMut(usize)| each(ix.by_author.get(p), visit);
        let code_users = |code: &str, visit: &mut dyn FnMut(usize)| {
            for &g in ix.code_adds.get(code).map_or(EMPTY, Vec::as_slice) {
                visit(g);
                each(ix.join_ev.get(ix.ev[g].c.s("to").unwrap_or("")), visit);
            }
        };
        let codes_of = |p: &str, visit: &mut dyn FnMut(usize)| {
            for &x in ix.by_author.get(p).map_or(EMPTY, Vec::as_slice) {
                if &*ix.ev[x].t == "code" {
                    code_users(&ix.ids[x], visit);
                }
            }
        };
        let holders = |r: &str, codes: bool, visit: &mut dyn FnMut(usize)| {
            for p in ix.held_by.get(r).into_iter().flatten() {
                ops_of(p, visit);
                if codes {
                    codes_of(p, visit);
                }
            }
        };
        match &*e.t {
            "kick" | "revoke" | "admin" => {
                ops_of(s("to"), visit);
                codes_of(s("to"), visit);
            }
            "ban" => {
                ops_of(s("to"), visit);
                codes_of(s("to"), visit);
                each(ix.add_ev.get(s("to")), visit);
                each(ix.unban_ev.get(s("to")), visit);
            }
            "uninvite" => each(ix.join_ev.get(s("to")), visit),
            "timeout" => {}
            "code_revoke" => code_users(s("code"), visit),
            "role_move" => holders(s("role"), false, visit),
            "role_bits" => match s("role") == EVERYONE {
                true => {
                    for &o in &self.eq.order {
                        visit(o);
                    }
                }
                false => holders(s("role"), true, visit),
            },
            "role_del" => {
                holders(s("role"), true, visit);
                each(ix.role_named.get(s("role")), visit);
            }
            _ => {
                for &o in &self.eq.order {
                    visit(o);
                }
            }
        }
    }

    /// Step 4: the region, the flat closure, protection classes, and the exact branch (worlds)
    /// or the fallback.
    fn cascade(
        &self,
        sx: &Sx<'_>,
        causes: Vec<usize>,
        direct: &Map<usize, Vec<usize>>,
        term_dc: HashMap<usize, W>,
    ) -> StratumInfo {
        let ix = sx.ix;
        let n = ix.n;
        let s = sx.st.s;
        let kk = sx.st.kk.clone();
        let bit_ix: HashMap<usize, usize> =
            causes.iter().enumerate().map(|(i, &g)| (g, i)).collect();
        let mut dc_l: Map<usize, Vec<usize>> = Map::default();
        for (g, os) in direct {
            let Some(&b) = bit_ix.get(g) else { continue };
            for &o in os {
                dc_l.entry(o).or_default().push(b);
            }
        }
        let mut dc: HashMap<usize, W> = HashMap::new();
        let mut dc_keys: Vec<usize> = Vec::new();
        for (o, is) in dc_l {
            dc_keys.push(o);
            dc.insert(o, W::of(&is));
        }
        for (o, m) in term_dc {
            if !dc.contains_key(&o) {
                dc_keys.push(o);
            }
            let cur = dc.remove(&o).unwrap_or_default();
            dc.insert(o, &cur | &m);
        }
        let mut info = StratumInfo {
            s,
            kk: kk.clone(),
            causes,
            dc,
            um: RefCell::default(),
            gm: HashMap::new(),
            casc_top: None,
            casc: RefCell::default(),
            wm: RefCell::default(),
        };
        let mut dp = vec![false; n];
        let mut region: Vec<usize> = Vec::new();
        for &i in &self.eq.order {
            if ix.pa[i].iter().any(|&p| dp[p] || info.dc.contains_key(&p)) {
                dp[i] = true;
            }
            if sx.alive(i) && (dp[i] || info.dc.contains_key(&i)) {
                region.push(i);
            }
        }
        let flat_a: RefCell<Vec<bool>> = RefCell::new(vec![false; n]);
        let mut nm = vec![false; n];
        let mut in_r = vec![false; n];
        for &q in &region {
            in_r[q] = true;
        }
        let mut flat: Vec<usize> = Vec::new();
        for &q in &self.eq.order {
            {
                let fa = flat_a.borrow();
                if ix.pa[q]
                    .iter()
                    .any(|&p| nm[p] || (fa[p] && &*ix.ev[p].t != "role_move"))
                {
                    nm[q] = true;
                }
            }
            if !in_r[q] {
                continue;
            }
            let mut f = info.dc.contains_key(&q);
            if !f && sx.authorized_k(q) {
                if !nm[q] && sx.floor_k(q) {
                    self.stats.borrow_mut().floor_skips += 1;
                } else {
                    let n_pred = |x: usize| flat_a.borrow()[x] && ix.has(q, x);
                    self.stats.borrow_mut().broken_tests += 1;
                    f = sx.below(q, Some(&n_pred))
                        && !sx.mono(q, Some(&n_pred), BTreeSet::new()).authorized();
                }
            }
            if f {
                flat_a.borrow_mut()[q] = true;
                flat.push(q);
            }
        }
        let mut gm: HashMap<usize, W> = HashMap::new();
        for &i in &self.eq.order {
            let mut g = info.dc.get(&i).cloned().unwrap_or_default();
            for &p in &ix.pa[i] {
                if let Some(x) = gm.get(&p) {
                    g = &g | x;
                }
            }
            if !g.is_zero() {
                gm.insert(i, g);
            }
        }
        info.gm = gm;
        // Protection classes: distinct U(q) ∩ Γ⁺ over the flat ops outside X, Γ⁺ the causes with
        // a direct cut on an event outside X.
        let mut gp = W::empty();
        for o in &dc_keys {
            if self.eq.x[*o] == 0 {
                gp = &gp | &info.dc[o];
            }
        }
        let mut class_set: HashSet<W> = HashSet::new();
        for &q in &flat {
            if self.eq.x[q] == 1 {
                continue;
            }
            let m = &sx.u(&info, q) & &gp;
            if !m.is_zero() && m != gp {
                class_set.insert(m);
            }
        }
        {
            let mut stats = self.stats.borrow_mut();
            stats.max_classes = stats.max_classes.max(class_set.len());
            stats.max_region = stats.max_region.max(region.len());
            stats.max_flat = stats.max_flat.max(flat.len());
        }
        if class_set.len() as i64 > ix.lim.classes {
            self.stats.borrow_mut().fallbacks += 1;
            let casc_top: RefCell<HashMap<usize, bool>> = RefCell::default();
            for &q in &flat {
                let wq = sx.u(&info, q);
                let mut ct = false;
                if !wq.is_zero() && sx.authorized_k(q) {
                    let n_pred = |x: usize| {
                        ix.has(q, x)
                            && self.cut_ord(x) as i64 == s
                            && (info.dc.get(&x).is_some_and(|d| d.meets(&wq))
                                || (casc_top.borrow().get(&x) == Some(&true)
                                    && (&sx.u(&info, x) & info.gm.get(&x).unwrap_or(&W::empty()))
                                        .minus(&wq)
                                        .is_zero()))
                    };
                    self.stats.borrow_mut().broken_tests += 1;
                    ct = sx.below(q, Some(&n_pred))
                        && !sx.mono(q, Some(&n_pred), BTreeSet::new()).authorized();
                }
                casc_top.borrow_mut().insert(q, ct);
                if info.dc.contains_key(&q) || ct {
                    self.set_cut(q, s as i32, &kk);
                }
            }
            info.casc_top = Some(casc_top.into_inner());
            return info;
        }
        for &q in &flat {
            let mut is_cut = info.dc.contains_key(&q);
            if !is_cut {
                let wq = sx.u(&info, q);
                is_cut = !wq.is_zero() && sx.cascade_in(&info, q, &wq);
            }
            if is_cut {
                self.set_cut(q, s as i32, &kk);
            }
        }
        let worlds: usize = info.casc.borrow().values().map(HashMap::len).sum();
        self.stats.borrow_mut().worlds += worlds;
        info
    }

    /// An event on the heads (C(ap) = S): Eval(S ∪ {e}) = Eval(S) ⊕ e. What is left: whether e
    /// is void, whether e, if a deny, is effective at k(e), and the facts. The decisions read the
    /// event's admission state, a snapshot of this same evaluation, so they run under a shared
    /// borrow after the arrays grew.
    pub fn append_head(fe: &RefCell<FastEval>, ix: &Ix, i: usize) {
        let e = ix.ev[i].clone();
        {
            let mut f = fe.borrow_mut();
            assert!(f.eq.ms.is_none(), "acl: append_head on a subset evaluation");
            let n = ix.n;
            f.eq.x.resize(n, 0);
            f.eq.tail.resize(n, 0);
            f.cut_ord.push(Cell::new(-1));
            f.cut_rank.push(Cell::new(0));
            f.eff_ord.push(Cell::new(-2));
            f.eff_rank.push(Cell::new(0));
            f.eq.order.push(i);
            f.max_pos.borrow_mut().clear();
            let pl = ix.rec[i].pool.as_ref().map_or(0, Vec::len);
            if ix.rec[i].pool.is_some()
                && !ix.owners.contains(poster(&e))
                && &*e.t != "primary_rotate"
                && !(&*e.t == "device_revoke" && !relayed(&e))
                && pl as i64 > ix.lim.pool_u
            {
                f.eq.grew_pc(ix.ids[i].clone());
            }
        }
        let cand = {
            let f = fe.borrow();
            let forks = f.eq.forks.clone();
            let k = forks.borrow();
            f.eq.candidate_in(ix, i, ForkRef::of(&k))
        };
        if cand {
            fe.borrow_mut().eq.x[i] = 1;
            return;
        }
        match &*e.t {
            "device_revoke" => {
                let mut f = fe.borrow_mut();
                f.eff_ord[i].set(-1);
                let seen =
                    e.c.get("seen")
                        .filter(|v| v.is_number())
                        .and_then(|v| v.as_f64());
                f.eq.marks.push(Mark {
                    r: i,
                    dev: js::id(e.c.s("dk").unwrap_or("")),
                    seen: seen.map_or(-1, |s| s as i64),
                });
            }
            "primary_rotate" => {
                let marks: Vec<Mark> = {
                    let f = fe.borrow();
                    f.eff_ord[i].set(-1);
                    f.eq.dropped_s(ix, i, &|y| f.eq.x[y] == 1)
                        .into_iter()
                        .map(|v| {
                            let seen = seen_of(&e, &v);
                            Mark { r: i, dev: v, seen }
                        })
                        .collect()
                };
                fe.borrow_mut().eq.marks.extend(marks);
            }
            _ if ix.is_d[i] => {
                let f = fe.borrow();
                let kk = ix.k(i).clone();
                let effective = ix.is_self_d[i] || {
                    let sx = Sx::new(&f, ix, f.above(kk.clone()));
                    !f.protected_fast(ix, i, &kk, &|g| sx.v_of(g))
                };
                if effective {
                    f.eff_ord[i].set(0);
                    f.eff_rank[i].set(rank_ord(&kk));
                    f.note_effective(ix, i);
                }
            }
            _ => {}
        }
    }

    /// The final state, materialized.
    pub fn result(fe: Rc<RefCell<FastEval>>, ix: &Ix, src: bool) -> EvalResult {
        let (facts, sets, cut, forks, arrays) = {
            let f = fe.borrow();
            let n = ix.n;
            let mut void_a = vec![0u8; n];
            let mut eff_a = vec![0u8; n];
            let mut x = Set::default();
            let mut tail = Set::default();
            let mut cut: Map<Id, Rank> = Map::default();
            let mut eff = Set::default();
            let mut void = Set::default();
            for &i in &f.eq.order {
                let id = ix.ids[i].clone();
                if f.eq.x[i] == 1 {
                    x.insert(id.clone());
                }
                if f.eq.tail[i] == 1 {
                    tail.insert(id.clone());
                }
                if f.cut_ord(i) >= 0 {
                    cut.insert(id.clone(), f.cut_rank(i).expect("a cut's rank"));
                }
                if f.is_void_i(i) {
                    void_a[i] = 1;
                    void.insert(id.clone());
                }
                if f.is_eff_i(i) {
                    eff_a[i] = 1;
                    eff.insert(id);
                }
            }
            let ms = f.eq.ms.clone();
            let xa = f.eq.x.clone();
            let facts = full_facts(&View::new(
                ix,
                FullView {
                    void_a: &void_a,
                    eff_a: &eff_a,
                    ms: ms.as_deref().map(Vec::as_slice),
                    xa: &xa,
                },
            ));
            (
                facts,
                [x, tail, eff, void],
                cut,
                f.eq.forks.clone(),
                (xa, void_a, eff_a, ms),
            )
        };
        State::whole(facts, sets, cut, forks, arrays, fe, ix.n, src)
    }

    /// The decisions a stored evaluation keeps, of the whole index.
    pub fn saved(&self, ix: &Ix) -> crate::eval_store::SavedEval {
        let n = ix.n;
        let bits = |a: &[u8]| {
            let mut w = vec![0u32; (n + 31) >> 5];
            for (i, v) in a.iter().enumerate().take(n) {
                if *v == 1 {
                    w[i >> 5] |= 1 << (i & 31);
                }
            }
            w
        };
        let mut cut = Vec::new();
        let mut eff = Vec::new();
        for i in 0..n {
            if self.cut_ord(i) != -1 {
                cut.push((i, self.cut_ord(i) as i64, self.cut_rank(i)));
            }
            if self.eff_ord(i) != -2 {
                eff.push((i, self.eff_ord(i) as i64, self.eff_rank(i)));
            }
        }
        let f = self.eq.forks.borrow();
        let lists = |m: &Map<Id, Vec<usize>>| {
            m.iter()
                .map(|(k, l)| (k.clone(), l.clone()))
                .collect::<Vec<_>>()
        };
        crate::eval_store::SavedEval {
            f: f.f.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            fi: f.fi.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            rf: f.rf.iter().cloned().collect(),
            pc: f.pc.iter().cloned().collect(),
            x: bits(&self.eq.x),
            tail: bits(&self.eq.tail),
            tail_by: self
                .eq
                .tail_by
                .iter()
                .map(|(o, l)| (*o, l.clone()))
                .collect(),
            marks: self.eq.marks.clone(),
            cut,
            eff,
            high_target: lists(&self.high_by_target.borrow()),
            high_role: lists(&self.high_by_role.borrow()),
        }
    }

    /// An evaluation of the whole index `ix` from its stored decisions (whose shape was checked
    /// for `ix.n` events).
    pub fn restored(ix: &Ix, s: &crate::eval_store::SavedEval) -> FastEval {
        let mut fe = FastEval::new(ix, None);
        let n = ix.n;
        let unbits = |w: &[u32]| -> Vec<u8> {
            (0..n)
                .map(|i| ((w.get(i >> 5).copied().unwrap_or(0) >> (i & 31)) & 1) as u8)
                .collect()
        };
        *fe.eq.forks.borrow_mut() = Forks {
            f: s.f.iter().cloned().collect(),
            fi: s.fi.iter().cloned().collect(),
            rf: s.rf.iter().cloned().collect(),
            pc: s.pc.iter().cloned().collect(),
        };
        fe.eq.x = unbits(&s.x);
        fe.eq.tail = unbits(&s.tail);
        fe.eq.tail_by = s.tail_by.iter().cloned().collect();
        fe.eq.marks = s.marks.clone();
        fe.cut_ord = cells(n, -1);
        fe.cut_rank = (0..n).map(|_| Cell::new(0)).collect();
        fe.eff_ord = cells(n, -2);
        fe.eff_rank = (0..n).map(|_| Cell::new(0)).collect();
        for (i, o, r) in &s.cut {
            fe.cut_ord[*i].set(*o as i32);
            fe.cut_rank[*i].set(r.as_ref().map_or(0, rank_ord));
        }
        for (i, o, r) in &s.eff {
            fe.eff_ord[*i].set(*o as i32);
            fe.eff_rank[*i].set(r.as_ref().map_or(0, rank_ord));
        }
        *fe.high_by_target.borrow_mut() = s.high_target.iter().cloned().collect();
        *fe.high_by_role.borrow_mut() = s.high_role.iter().cloned().collect();
        fe.adopted.set(true);
        fe
    }

    /// An adopted evaluation worked out again (the same decisions, with the loop's records).
    fn rerun(&self, ix: &Ix) {
        self.adopted.set(false);
        let mut again = FastEval::new(ix, self.eq.ms.clone());
        again.eq.hdrs = self.eq.hdrs.clone();
        again.compute(ix);
        *self.infos.borrow_mut() = again.infos.into_inner();
        *self.stats.borrow_mut() = again.stats.into_inner();
        self.max_pos.borrow_mut().clear();
    }
}

/// JavaScript's `Math.max` of two numbers: NaN wins.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// The cuts of a stratum's role-wide denies: what chains cut directly, and the range terms whose
/// worlds the cascade reads.
struct ChainCuts {
    cut_by: HashSet<usize>,
    block_role: HashMap<usize, usize>,
    roles: Vec<(Vec<usize>, bool)>,
    chains: Vec<(Vec<usize>, usize)>,
    terms: Map<usize, Vec<usize>>,
}

impl ChainCuts {
    /// Appends each block (a role's causes in position order) to `causes` and returns the term
    /// masks per op.
    fn masks(&self, causes: &mut Vec<usize>, cause_set: &BTreeSet<usize>) -> HashMap<usize, W> {
        let mut out: HashMap<usize, W> = HashMap::new();
        if self.terms.is_empty() {
            return out;
        }
        let mut base: Vec<usize> = vec![0; self.roles.len()];
        let mut k_of: Vec<Vec<usize>> = vec![Vec::new(); self.roles.len()];
        for (ri, (gs, terms)) in self.roles.iter().enumerate() {
            if !terms {
                continue;
            }
            base[ri] = causes.len();
            let mut k = vec![0usize; gs.len() + 1];
            for (i, g) in gs.iter().enumerate() {
                let is_c = cause_set.contains(g);
                k[i + 1] = k[i] + usize::from(is_c);
                if is_c {
                    causes.push(*g);
                }
            }
            k_of[ri] = k;
        }
        let bit_of: HashMap<usize, usize> =
            causes.iter().enumerate().map(|(i, &g)| (g, i)).collect();
        let mut pref: HashMap<usize, Vec<W>> = HashMap::new();
        for (&o, ts) in &self.terms {
            let mut m = W::empty();
            for t in ts.chunks(4) {
                let ci = t[0];
                let ri = self.chains[ci].1;
                let p = pref.entry(ci).or_insert_with(|| {
                    let c = &self.chains[ci].0;
                    let mut p = vec![W::empty()];
                    for (j, x) in c.iter().enumerate() {
                        let next = match bit_of.get(x) {
                            None => p[j].clone(),
                            Some(&b) => &p[j] | &W::bit(b),
                        };
                        p.push(next);
                    }
                    p
                });
                let span = &p[t[2]] ^ &p[t[1]];
                m = &m | &(&span & &W::below(base[ri] + k_of[ri][t[3]]));
            }
            if !m.is_zero() {
                out.insert(o, m);
            }
        }
        out
    }
}

/// Eval(S) by the production algorithm. `ghosts`: events dropped by the orphan rule whose headers
/// stay: evidence only.
pub fn evaluate<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    cx: &dyn Ctx,
    ghosts: &[Id],
) -> (Ix, EvalResult) {
    let ix = Ix::of(ids, cx);
    let mut fe = FastEval::new(&ix, None);
    if !ghosts.is_empty() {
        let evs: Vec<_> = ghosts.iter().map(|id| (cx.ev(id), cx.rec(id))).collect();
        fe.eq.hdrs = Some(Rc::new(Hdrs::new(&ix, &evs)));
    }
    let r = fe.run(&ix);
    (ix, r)
}

/// The cuts of a packed state that did not keep them, worked out again.
pub fn recut(ix: &Ix, p: &Packed) -> Ords {
    let mut ms = vec![0u8; ix.n];
    for i in bits_in(&p.set) {
        if i < ms.len() {
            ms[i] = 1;
        }
    }
    let mut again = FastEval::new(ix, Some(Rc::new(ms)));
    again.compute(ix);
    cuts_of(&again, &Vec::new())
}

fn cuts_of(fe: &FastEval, base: &Ords) -> Ords {
    let mut w = OrdsW::new(&Vec::new());
    for &i in &fe.eq.order {
        if fe.cut_ord(i) >= 0 {
            w.put(i, rank_ord(&fe.cut_rank(i).expect("a cut's rank")));
        }
    }
    shared_ords(w.done(), base)
}

fn words(n: usize) -> Vec<u32> {
    vec![0u32; (n + 31) >> 5]
}

fn set_bit(b: &mut [u32], x: usize) {
    b[x >> 5] |= 1 << (x & 31);
}

/// The final state of a subset evaluation (an admission state St(e) = Eval(C(ap)) off the heads),
/// sharing the chunks it has in common with `base` (a parent's recorded state). `light`: without
/// its cuts (a content position's, kept for rendering).
pub fn subset_result(ix: &Ix, fe: &FastEval, light: bool, base: Option<&Packed>) -> EvalResult {
    let n = ix.n;
    let (mut set, mut x, mut t, mut v, mut e) = (words(n), words(n), words(n), words(n), words(n));
    for &i in &fe.eq.order {
        set_bit(&mut set, i);
        if fe.eq.x[i] == 1 {
            set_bit(&mut x, i);
        }
        if fe.eq.tail[i] == 1 {
            set_bit(&mut t, i);
        }
        if fe.is_void_i(i) {
            set_bit(&mut v, i);
        }
        if fe.is_eff_i(i) {
            set_bit(&mut e, i);
        }
    }
    let empty = Vec::new();
    let b = |f: fn(&Packed) -> &crate::packed::Bits| base.map_or(&empty, f);
    let cut = match light {
        true => None,
        false => {
            let base_cut = base
                .and_then(|p| p.cut.borrow().clone())
                .unwrap_or_default();
            Some(cuts_of(fe, &base_cut))
        }
    };
    let p = Packed {
        len: n,
        set: chunked(&set, b(|p| &p.set)),
        x: chunked(&x, b(|p| &p.x)),
        t: chunked(&t, b(|p| &p.t)),
        v: chunked(&v, b(|p| &p.v)),
        e: chunked(&e, b(|p| &p.e)),
        cut: RefCell::new(cut),
        forks: fe.eq.forks.clone(),
        token: token(),
        ix_token: ix.token,
        names: ix.names.clone(),
    };
    State::new(Kind::Packed(Rc::new(p)))
}

/// The packed form of a head-path snapshot (the evaluation `fe` after `len` events), built from
/// `prev` (an earlier snapshot of the same evaluation) by the statuses of the events after it: the
/// head path changes no earlier status.
pub fn snap_packed(ix: &Ix, fe: &FastEval, len: usize, prev: Option<(usize, &Packed)>) -> Packed {
    let from = prev.filter(|(l, _)| *l <= len);
    let empty = Packed::empty();
    let b = from.map_or(&empty, |(_, p)| p);
    let mut set = BitsW::new(&b.set);
    let mut x = BitsW::new(&b.x);
    let mut t = BitsW::new(&b.t);
    let mut v = BitsW::new(&b.v);
    let mut e = BitsW::new(&b.e);
    let mut cut = OrdsW::new(&b.cut.borrow().clone().unwrap_or_default());
    for i in from.map_or(0, |(l, _)| l)..len {
        if !fe.in_s(i) {
            continue;
        }
        set.set(i, true);
        if fe.eq.x[i] == 1 {
            x.set(i, true);
        }
        if fe.eq.tail[i] == 1 {
            t.set(i, true);
        }
        if fe.is_void_i(i) {
            v.set(i, true);
        }
        if fe.is_eff_i(i) {
            e.set(i, true);
        }
        if fe.cut_ord(i) >= 0 {
            cut.put(i, rank_ord(&fe.cut_rank(i).expect("a cut's rank")));
        }
    }
    Packed {
        len,
        set: set.done(),
        x: x.done(),
        t: t.done(),
        v: v.done(),
        e: e.done(),
        cut: RefCell::new(Some(cut.done())),
        forks: fe.eq.forks.clone(),
        token: token(),
        ix_token: ix.token,
        names: ix.names.clone(),
    }
}

/// A head-path snapshot as a recorded state.
pub fn snap_result(fe: Rc<RefCell<FastEval>>, len: usize) -> EvalResult {
    State::new(Kind::Snap(Snap { fe, len }))
}

/// The packed form of any recorded state, from its enumerations.
pub fn packed_of_sets(ix: &Ix, r: &State) -> Packed {
    let fill = |st: Status| {
        let mut w = BitsW::new(&Vec::new());
        for id in r.all(ix, st).iter() {
            if let Some(&i) = ix.at.get(id) {
                w.set(i, true);
            }
        }
        w.done()
    };
    let mut cut = OrdsW::new(&Vec::new());
    for (id, k) in r.cuts(ix).iter() {
        if let Some(&i) = ix.at.get(id) {
            cut.put(i, rank_ord(k));
        }
    }
    let mut set = BitsW::new(&Vec::new());
    for st in [Status::X, Status::Tail, Status::Void, Status::Eff] {
        for id in r.all(ix, st).iter() {
            if let Some(&i) = ix.at.get(id) {
                set.set(i, true);
            }
        }
    }
    Packed {
        len: ix.n,
        set: set.done(),
        x: fill(Status::X),
        t: fill(Status::Tail),
        v: fill(Status::Void),
        e: fill(Status::Eff),
        cut: RefCell::new(Some(cut.done())),
        forks: r.forks(),
        token: token(),
        ix_token: ix.token,
        names: ix.names.clone(),
    }
}
