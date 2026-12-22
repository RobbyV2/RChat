//! Recorded states: what an evaluation decided for a set of events, kept for later reads. Every
//! admitted event records St(e). A state is materialized (the current state of an evaluation), a
//! head-path snapshot (an evaluation's arrays read below a length), or packed (chunked bitsets of
//! an evaluation off the heads). Its id sets and its facts are built on first read; most recorded
//! states are read only for their fork points, pools and statuses, if at all.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::equivocation::Forks;
use crate::eval::FastEval;
use crate::facts::{
    ChanFacts, ChanReader, CodeFact, Facts, FactsQ, FollowStamp, FullFacts, Held, Memo, Pend, Sets,
    View, Whole, from_of, full_facts, no_held,
};
use crate::js::{C, Id};
use crate::packed::{Ords, Packed, bit_of, bits_in, ord_of, ord_rank, ords_in};
use crate::profile::ResetFact;
use crate::reach::{Ix, Map, Names, Set};
use crate::rules::{AdminFact, EVERYONE, Rank, introduces};

/// A materialized state: the final state of an evaluation, every status and fact built.
pub struct WholeState {
    pub facts: Rc<FullFacts>,
    pub x: Set<Id>,
    pub tail: Set<Id>,
    pub cut: Map<Id, Rank>,
    pub eff: Set<Id>,
    pub void: Set<Id>,
    pub forks: Rc<RefCell<Forks>>,
    xa: Vec<u8>,
    void_a: Vec<u8>,
    eff_a: Vec<u8>,
    ms: Option<Rc<Vec<u8>>>,
    /// The evaluation it came from: its epoch, and for a replica's current state its source.
    pub fe: Rc<RefCell<FastEval>>,
    pub len: usize,
    pub src: bool,
}

/// The final state of an evaluation after its first `len` events, sharing its arrays.
pub struct Snap {
    pub fe: Rc<RefCell<FastEval>>,
    pub len: usize,
}

pub enum Kind {
    /// The admission state of a genesis: the empty set.
    Empty,
    Whole(Box<WholeState>),
    Snap(Snap),
    Packed(Rc<Packed>),
}

/// The overwrites of a channel by subject.
type Rows = Vec<(Id, C)>;
/// A final state's arrays: X, void and eff by index, and the evaluated set.
pub type Arrays = (Vec<u8>, Vec<u8>, Vec<u8>, Option<Rc<Vec<u8>>>);

#[derive(Default)]
struct Lazy {
    view: Rc<Memo>,
    full: OnceCell<Rc<FullFacts>>,
    follow_writes: OnceCell<Rc<Map<Id, FollowStamp>>>,
    fol: OnceCell<Rc<Map<Id, C>>>,
    fwr: OnceCell<Rc<Map<Id, C>>>,
    hooks: OnceCell<Rc<Map<Id, C>>>,
    hooks_out: OnceCell<Rc<Map<Id, C>>>,
    frames: OnceCell<Rc<Map<Id, C>>>,
    guest_mods: OnceCell<Rc<Map<Id, C>>>,
    store_writes: OnceCell<Rc<Set<Id>>>,
    overwrites: RefCell<FxHashMap<Id, Option<Rows>>>,
}

#[derive(Default)]
struct Sets2 {
    x: OnceCell<Rc<Set<Id>>>,
    tail: OnceCell<Rc<Set<Id>>>,
    eff: OnceCell<Rc<Set<Id>>>,
    void: OnceCell<Rc<Set<Id>>>,
    cut: OnceCell<Rc<Map<Id, Rank>>>,
}

pub struct State {
    pub kind: Kind,
    lazy: RefCell<Option<Rc<Lazy>>>,
    sets: Sets2,
}

pub type EvalResult = Rc<State>;

/// The admission state of a genesis: the empty set.
pub fn empty_result() -> EvalResult {
    State::new(Kind::Empty)
}

thread_local! {
    static EMPTY_FACTS: Rc<FullFacts> = Rc::new(FullFacts::default());
}

/// Which status a state reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    X,
    Tail,
    Eff,
    Void,
}

impl State {
    pub fn new(kind: Kind) -> EvalResult {
        Rc::new(State {
            kind,
            lazy: RefCell::new(None),
            sets: Sets2::default(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn whole(
        facts: FullFacts,
        sets: [Set<Id>; 4],
        cut: Map<Id, Rank>,
        forks: Rc<RefCell<Forks>>,
        arrays: Arrays,
        fe: Rc<RefCell<FastEval>>,
        len: usize,
        src: bool,
    ) -> EvalResult {
        let [x, tail, eff, void] = sets;
        let (xa, void_a, eff_a, ms) = arrays;
        State::new(Kind::Whole(Box::new(WholeState {
            facts: Rc::new(facts),
            x,
            tail,
            cut,
            eff,
            void,
            forks,
            xa,
            void_a,
            eff_a,
            ms,
            fe,
            len,
            src,
        })))
    }

    fn lazy(&self) -> Rc<Lazy> {
        self.lazy
            .borrow_mut()
            .get_or_insert_with(Rc::default)
            .clone()
    }

    /// The facts of this state over `ix`, the index its events are numbered in.
    pub fn facts<'a>(&'a self, ix: &'a Ix) -> Rc<dyn Facts + 'a> {
        match &self.kind {
            Kind::Empty => Rc::new(Whole(EMPTY_FACTS.with(Rc::clone))),
            Kind::Whole(w) => Rc::new(Whole(w.facts.clone())),
            Kind::Snap(_) | Kind::Packed(_) if self.foreign(ix) => Rc::new(LazyFacts {
                v: View::new(ix, Foreign { ix, st: self }),
                l: Rc::default(),
            }),
            Kind::Snap(s) => {
                let l = self.lazy();
                Rc::new(LazyFacts {
                    v: View::with_memo(
                        ix,
                        StateSets::Snap {
                            fe: &s.fe,
                            len: s.len,
                        },
                        l.view.clone(),
                    ),
                    l,
                })
            }
            Kind::Packed(p) => {
                let l = self.lazy();
                Rc::new(LazyFacts {
                    v: View::with_memo(ix, StateSets::Packed(p), l.view.clone()),
                    l,
                })
            }
        }
    }

    /// The fork points the state was evaluated with.
    pub fn forks(&self) -> Rc<RefCell<Forks>> {
        thread_local! {
            static NONE: Rc<RefCell<Forks>> = Rc::default();
        }
        match &self.kind {
            Kind::Empty => NONE.with(Rc::clone),
            Kind::Whole(w) => w.forks.clone(),
            Kind::Snap(s) => s.fe.borrow().eq.forks.clone(),
            Kind::Packed(p) => p.forks.clone(),
        }
    }

    /// The index this state is numbered over, and its ids, for a state read by index.
    fn own(&self) -> Option<(u64, Rc<RefCell<Names>>)> {
        match &self.kind {
            Kind::Snap(s) => {
                let fe = s.fe.borrow();
                Some((fe.ix_token, fe.names.clone()))
            }
            Kind::Packed(p) => Some((p.ix_token, p.names.clone())),
            Kind::Empty | Kind::Whole(_) => None,
        }
    }

    /// Whether `ix` is another index than the one this state is numbered over: then the state
    /// is read by id.
    fn foreign(&self, ix: &Ix) -> bool {
        self.own().is_some_and(|(t, _)| t != ix.token)
    }

    /// The id of index `i` of this state's own index.
    fn name(&self, ix: &Ix, i: usize) -> Id {
        match self.own() {
            Some((t, names)) if t != ix.token => names.borrow().ids[i].clone(),
            _ => ix.ids[i].clone(),
        }
    }

    /// The index of `id` in this state, when it holds it.
    fn at(&self, ix: &Ix, id: &str) -> Option<usize> {
        let i = match self.own() {
            Some((t, names)) if t != ix.token => *names.borrow().at.get(id)?,
            _ => *ix.at.get(id)?,
        };
        let held = match &self.kind {
            Kind::Empty | Kind::Whole(_) => true,
            Kind::Snap(s) => i < s.len && s.fe.borrow().eq.in_s(i),
            Kind::Packed(p) => i < p.len && bit_of(&p.set, i),
        };
        held.then_some(i)
    }

    fn status(&self, i: usize, st: Status) -> bool {
        match &self.kind {
            Kind::Empty | Kind::Whole(_) => false,
            Kind::Snap(s) => {
                let fe = s.fe.borrow();
                match st {
                    Status::X => fe.eq.x.get(i) == Some(&1),
                    Status::Tail => fe.eq.tail.get(i) == Some(&1),
                    Status::Eff => fe.is_eff_i(i),
                    Status::Void => fe.is_void_i(i),
                }
            }
            Kind::Packed(p) => {
                let b = match st {
                    Status::X => &p.x,
                    Status::Tail => &p.t,
                    Status::Eff => &p.e,
                    Status::Void => &p.v,
                };
                bit_of(b, i)
            }
        }
    }

    /// Whether the state lists `id` under `st`.
    pub fn has(&self, ix: &Ix, st: Status, id: &str) -> bool {
        if let Kind::Whole(w) = &self.kind {
            let s = match st {
                Status::X => &w.x,
                Status::Tail => &w.tail,
                Status::Eff => &w.eff,
                Status::Void => &w.void,
            };
            return s.contains(id);
        }
        self.at(ix, id).is_some_and(|i| self.status(i, st))
    }

    /// Every id the state lists under `st`.
    pub fn all(&self, ix: &Ix, st: Status) -> Rc<Set<Id>> {
        let cell = match st {
            Status::X => &self.sets.x,
            Status::Tail => &self.sets.tail,
            Status::Eff => &self.sets.eff,
            Status::Void => &self.sets.void,
        };
        cell.get_or_init(|| {
            Rc::new(match &self.kind {
                Kind::Empty => Set::default(),
                Kind::Whole(w) => match st {
                    Status::X => w.x.clone(),
                    Status::Tail => w.tail.clone(),
                    Status::Eff => w.eff.clone(),
                    Status::Void => w.void.clone(),
                },
                Kind::Snap(s) => {
                    let order = s.fe.borrow().eq.order.clone();
                    order
                        .into_iter()
                        .take_while(|&i| i < s.len)
                        .filter(|&i| self.status(i, st))
                        .map(|i| self.name(ix, i))
                        .collect()
                }
                Kind::Packed(p) => {
                    let b = match st {
                        Status::X => &p.x,
                        Status::Tail => &p.t,
                        Status::Eff => &p.e,
                        Status::Void => &p.v,
                    };
                    bits_in(b)
                        .filter(|&i| i < p.len && bit_of(&p.set, i))
                        .map(|i| self.name(ix, i))
                        .collect()
                }
            })
        })
        .clone()
    }

    pub fn size(&self, ix: &Ix, st: Status) -> usize {
        self.all(ix, st).len()
    }

    /// The cuts of a packed state, worked out again when it did not keep them.
    pub fn cuts_of(ix: &Ix, p: &Packed) -> Ords {
        if let Some(c) = p.cut.borrow().as_ref() {
            return c.clone();
        }
        let c = crate::eval::recut(ix, p);
        *p.cut.borrow_mut() = Some(c.clone());
        c
    }

    /// The stratum `id` was cut at.
    pub fn cut_of(&self, ix: &Ix, id: &str) -> Option<Rank> {
        match &self.kind {
            Kind::Empty => None,
            Kind::Whole(w) => w.cut.get(id).cloned(),
            Kind::Snap(s) => {
                let i = self.at(ix, id)?;
                let fe = s.fe.borrow();
                (fe.cut_ord(i) >= 0).then(|| fe.cut_rank(i)).flatten()
            }
            Kind::Packed(p) => {
                let i = self.at(ix, id)?;
                match ord_of(&State::cuts_of(ix, p), i) {
                    0 => None,
                    o => Some(ord_rank(o)),
                }
            }
        }
    }

    /// Every cut of the state, with its stratum.
    pub fn cuts(&self, ix: &Ix) -> Rc<Map<Id, Rank>> {
        self.sets
            .cut
            .get_or_init(|| {
                Rc::new(match &self.kind {
                    Kind::Empty => Map::default(),
                    Kind::Whole(w) => w.cut.clone(),
                    Kind::Snap(s) => {
                        let fe = s.fe.borrow();
                        fe.eq
                            .order
                            .iter()
                            .copied()
                            .take_while(|&i| i < s.len)
                            .filter(|&i| fe.cut_ord(i) >= 0)
                            .map(|i| (self.name(ix, i), fe.cut_rank(i).expect("a cut's rank")))
                            .collect()
                    }
                    Kind::Packed(p) => ords_in(&State::cuts_of(ix, p))
                        .map(|(i, o)| (self.name(ix, i), ord_rank(o)))
                        .collect(),
                })
            })
            .clone()
    }

    /// The statuses by index, when the state's index is `ix`.
    pub fn idx(&self) -> Option<Idx<'_>> {
        match &self.kind {
            Kind::Empty => None,
            Kind::Whole(w) => Some(Idx::Whole(w)),
            Kind::Snap(s) => Some(Idx::Snap(s)),
            Kind::Packed(p) => Some(Idx::Packed(p)),
        }
    }

    pub fn packed(&self) -> Option<&Rc<Packed>> {
        match &self.kind {
            Kind::Packed(p) => Some(p),
            _ => None,
        }
    }

    /// The evaluation and length a head-path state reads.
    pub fn src(&self) -> Option<(&Rc<RefCell<FastEval>>, usize)> {
        match &self.kind {
            Kind::Snap(s) => Some((&s.fe, s.len)),
            Kind::Whole(w) if w.src => Some((&w.fe, w.len)),
            _ => None,
        }
    }
}

/// A recorded state's statuses by index.
pub enum Idx<'a> {
    Whole(&'a WholeState),
    Snap(&'a Snap),
    Packed(&'a Packed),
}

impl Idx<'_> {
    /// The index these statuses are numbered over.
    pub fn ix_token(&self) -> u64 {
        match self {
            Idx::Whole(w) => w.fe.borrow().ix_token,
            Idx::Snap(s) => s.fe.borrow().ix_token,
            Idx::Packed(p) => p.ix_token,
        }
    }
    fn snap_has(s: &Snap, fe: &FastEval, i: usize) -> bool {
        i < s.len && fe.eq.in_s(i)
    }
    pub fn x(&self, i: usize) -> bool {
        match self {
            Idx::Whole(w) => w.xa.get(i) == Some(&1),
            Idx::Snap(s) => {
                let fe = s.fe.borrow();
                Idx::snap_has(s, &fe, i) && fe.eq.x.get(i) == Some(&1)
            }
            Idx::Packed(p) => bit_of(&p.x, i),
        }
    }
    pub fn void(&self, i: usize) -> bool {
        match self {
            Idx::Whole(w) => w.void_a.get(i) == Some(&1),
            Idx::Snap(s) => {
                let fe = s.fe.borrow();
                Idx::snap_has(s, &fe, i) && fe.is_void_i(i)
            }
            Idx::Packed(p) => bit_of(&p.v, i),
        }
    }
    pub fn eff(&self, i: usize) -> bool {
        match self {
            Idx::Whole(w) => {
                w.eff_a.get(i) == Some(&1) && w.ms.as_ref().is_none_or(|m| m.get(i) == Some(&1))
            }
            Idx::Snap(s) => {
                let fe = s.fe.borrow();
                Idx::snap_has(s, &fe, i) && fe.is_eff_i(i)
            }
            Idx::Packed(p) => bit_of(&p.e, i),
        }
    }
    /// The epoch these statuses belong to: an evaluation, whose final state and head-path
    /// snapshots agree on eff over their common events, or a packed state of its own.
    pub fn ep_key(&self) -> u64 {
        match self {
            Idx::Whole(w) => w.fe.borrow().token,
            Idx::Snap(s) => s.fe.borrow().token,
            Idx::Packed(p) => p.token,
        }
    }
    pub fn ep_eff(&self, i: usize) -> bool {
        match self {
            Idx::Whole(w) => w.fe.borrow().ep_eff(i),
            Idx::Snap(s) => s.fe.borrow().ep_eff(i),
            Idx::Packed(p) => bit_of(&p.e, i),
        }
    }
}

/// The sets of a recorded state as a view reads them.
pub enum StateSets<'a> {
    Snap {
        fe: &'a RefCell<FastEval>,
        len: usize,
    },
    Packed(&'a Packed),
}

impl Sets for StateSets<'_> {
    fn in_e(&self, x: usize) -> bool {
        match self {
            StateSets::Snap { fe, len } => x < *len && fe.borrow().eq.in_s(x),
            StateSets::Packed(p) => x < p.len && bit_of(&p.set, x),
        }
    }
    fn is_void(&self, x: usize) -> bool {
        match self {
            StateSets::Snap { fe, .. } => fe.borrow().is_void_i(x),
            StateSets::Packed(p) => bit_of(&p.v, x),
        }
    }
    fn is_eff(&self, x: usize) -> bool {
        match self {
            StateSets::Snap { fe, .. } => fe.borrow().is_eff_i(x),
            StateSets::Packed(p) => bit_of(&p.e, x),
        }
    }
    fn is_xv(&self, x: usize) -> bool {
        match self {
            StateSets::Snap { fe, .. } => fe.borrow().eq.x.get(x) == Some(&1),
            StateSets::Packed(p) => bit_of(&p.x, x),
        }
    }
    fn hi_e(&self, _ix: &Ix) -> usize {
        match self {
            StateSets::Snap { len, .. } => *len,
            StateSets::Packed(p) => p.len,
        }
    }
}

/// The facts of a recorded state as keyed views over it, each member built on first read.
struct LazyFacts<'a, S: Sets> {
    v: View<'a, S>,
    l: Rc<Lazy>,
}

/// A recorded state read through another index than its own, by id.
struct Foreign<'a> {
    ix: &'a Ix,
    st: &'a State,
}

impl Sets for Foreign<'_> {
    fn in_e(&self, x: usize) -> bool {
        self.st.at(self.ix, &self.ix.ids[x]).is_some()
    }
    fn is_void(&self, x: usize) -> bool {
        self.st.has(self.ix, Status::Void, &self.ix.ids[x])
    }
    fn is_eff(&self, x: usize) -> bool {
        self.st.has(self.ix, Status::Eff, &self.ix.ids[x])
    }
    fn is_xv(&self, x: usize) -> bool {
        self.st.has(self.ix, Status::X, &self.ix.ids[x])
    }
}

impl<S: Sets> LazyFacts<'_, S> {
    fn ix(&self) -> &Ix {
        self.v.ix
    }
    fn code_live(&self, c: &str) -> bool {
        self.ix().code_ev.get(c).is_some_and(|&x| self.v.s.in_e(x))
    }
}

impl<S: Sets> FactsQ for LazyFacts<'_, S> {
    fn rules(&self) -> Option<i64> {
        self.v.rules()
    }
    fn owner(&self, p: &str) -> bool {
        self.ix().owners.contains(p)
    }
    fn mem(&self, t: &str) -> bool {
        self.v.mem(t)
    }
    fn ban(&self, t: &str) -> bool {
        self.v.ban(t)
    }
    fn eff_ban_k(&self, t: &str) -> Option<Rc<Vec<Rank>>> {
        self.v.eff_ban_k(t).map(Rc::new)
    }
    fn invited(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        let l = self.v.invited(t);
        (!l.is_empty()).then_some(l)
    }
    fn role(&self, r: &str) -> bool {
        self.v.role(r)
    }
    fn pos(&self, r: &str) -> Option<f64> {
        self.v.pos(r)
    }
    fn bits(&self, r: &str) -> Option<u32> {
        if r == EVERYONE {
            return Some(self.v.bits(EVERYONE).unwrap_or(0));
        }
        self.v.role(r).then(|| self.v.bits(r).unwrap_or(0))
    }
    fn holds(&self, t: &str) -> Held {
        self.v.holds(t)
    }
    fn dev_has(&self, a: &str, v: &str) -> bool {
        self.v.dev_has(a, v)
    }
    fn revoked(&self, v: &str) -> bool {
        self.v.revoked(v)
    }
    fn code_issuer(&self, c: &str) -> Option<Id> {
        self.v.code_issuer(c)
    }
    fn adds_to(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        let l = self.v.adds_to(t);
        (!l.is_empty()).then_some(l)
    }
    fn consumed(&self, g: &str) -> bool {
        let ix = self.ix();
        ix.at
            .get(g)
            .is_some_and(|&i| self.v.s.in_e(i) && &*ix.ev[i].t == "add" && self.v.consumed_idx(i))
    }
    fn code_ok(&self, c: &str) -> bool {
        self.code_live(c) && self.v.code_ok(c)
    }
    fn code_dead(&self, c: &str) -> bool {
        self.code_live(c) && self.v.code_dead(c)
    }
    fn timeout(&self, t: &str) -> Option<f64> {
        self.v.timeout_of(t)
    }
    fn admin(&self, t: &str) -> Option<AdminFact> {
        self.v.admin_of(t)
    }
    fn reader(&self) -> Option<&dyn ChanReader> {
        Some(self)
    }
}

impl<S: Sets> ChanReader for LazyFacts<'_, S> {
    fn channel(&self, ch: &str) -> Option<C> {
        self.v.channel(ch)
    }
    fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
        self.v.overwrite(ch, subj)
    }
    fn rows(&self, subj: &str) -> Vec<(Id, C)> {
        self.v.overwrites_of(subj)
    }
}

impl<S: Sets> ChanFacts for LazyFacts<'_, S> {
    fn channel_list(&self) -> Vec<(Id, C)> {
        self.full()
            .channels
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
    fn overwrites_in(&self, ch: &str) -> Option<Vec<(Id, C)>> {
        if let Some(v) = self.l.overwrites.borrow().get(ch) {
            return v.clone();
        }
        let ix = self.ix();
        let mut m: Vec<(Id, C)> = Vec::new();
        for subj in ix.chperm_of.get(ch).into_iter().flatten() {
            if let Some(o) = self.v.overwrite(ch, subj) {
                m.push((subj.clone(), o));
            }
        }
        let v = (!m.is_empty()).then_some(m);
        self.l
            .overwrites
            .borrow_mut()
            .insert(crate::js::id(ch), v.clone());
        v
    }
}

impl<S: Sets> Facts for LazyFacts<'_, S> {
    fn full(&self) -> Rc<FullFacts> {
        self.l
            .full
            .get_or_init(|| Rc::new(full_facts(&self.v)))
            .clone()
    }
    fn owners(&self) -> Vec<Id> {
        self.ix().owners.iter().cloned().collect()
    }
    fn upgraded(&self) -> Vec<Id> {
        let ix = self.ix();
        ix.upgrade_ev
            .iter()
            .filter(|&&x| self.v.s.in_e(x))
            .map(|&x| ix.ids[x].clone())
            .collect()
    }
    fn pending(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        let l = self.v.invited(t);
        (!l.is_empty() && !self.v.mem(t) && !self.v.ban(t)).then_some(l)
    }
    fn code(&self, c: &str) -> Option<CodeFact> {
        let ix = self.ix();
        let &x = ix.code_ev.get(c)?;
        if !self.v.s.in_e(x) || !self.v.code_ok(c) || self.v.code_dead(c) {
            return None;
        }
        Some(CodeFact {
            id: crate::js::id(c),
            a: ix.ev[x].a.clone(),
            dev: ix.ev[x].dev.clone(),
            k: ix.k(x).clone(),
        })
    }
    fn devs(&self, a: &str) -> Option<Held> {
        let ix = self.ix();
        let mut s: Set<Id> = Set::default();
        for &x in ix.intro_by.get(a).into_iter().flatten() {
            if self.v.live(x) {
                for v in introduces(&ix.ev[x]) {
                    if !self.v.revoked(&v) {
                        s.insert(v);
                    }
                }
            }
        }
        (!s.is_empty()).then(|| Rc::new(s))
    }
    fn profile(&self, t: &str) -> Option<C> {
        self.v.profile_of(t)
    }
    fn setting(&self) -> Option<C> {
        self.v.setting()
    }
    fn role_meta(&self, r: &str) -> Option<C> {
        self.v.role_meta_of(r)
    }
    fn profile_mode(&self) -> Option<C> {
        self.v.profile_mode_of()
    }
    fn profile_reset(&self, t: &str) -> Option<ResetFact> {
        self.v.profile_reset_of(t)
    }
    fn about(&self) -> Option<C> {
        self.v.about_of()
    }
    fn member_list(&self) -> Option<C> {
        self.v.member_list_of()
    }
    fn colors(&self) -> Option<C> {
        self.v.colors_of()
    }
    fn features(&self) -> Option<C> {
        self.v.features_of(None)
    }
    fn forum(&self, ch: &str) -> Option<C> {
        self.v.forum_of(ch)
    }
    fn channel_features(&self, ch: &str) -> Option<C> {
        self.v.features_of(Some(ch))
    }
    fn intake(&self, ch: &str) -> Option<C> {
        self.v.intake_of(ch)
    }
    fn annc(&self, ch: &str) -> Option<C> {
        self.v.annc_of(ch)
    }
    fn follow_writes(&self) -> Rc<Map<Id, FollowStamp>> {
        self.l
            .follow_writes
            .get_or_init(|| self.v.follow_stamps())
            .clone()
    }
    fn fol(&self) -> Rc<Map<Id, C>> {
        self.l.fol.get_or_init(|| self.v.follows(false)).clone()
    }
    fn fwr(&self) -> Rc<Map<Id, C>> {
        self.l.fwr.get_or_init(|| self.v.follows(true)).clone()
    }
    fn hooks(&self) -> Rc<Map<Id, C>> {
        self.l.hooks.get_or_init(|| self.v.hooks_of()).clone()
    }
    fn hooks_out(&self) -> Rc<Map<Id, C>> {
        self.l
            .hooks_out
            .get_or_init(|| self.v.out_hooks_of())
            .clone()
    }
    fn frames(&self) -> Rc<Map<Id, C>> {
        self.l.frames.get_or_init(|| self.v.frames_of()).clone()
    }
    fn guest_mods(&self) -> Rc<Map<Id, C>> {
        self.l
            .guest_mods
            .get_or_init(|| self.v.guest_mods_of())
            .clone()
    }
    fn join_mode(&self) -> Option<C> {
        self.v.join_mode_of()
    }
    fn joins(&self) -> Option<C> {
        self.v.joins_of()
    }
    fn files(&self) -> Option<C> {
        self.v.files_of()
    }
    fn auto_state(&self) -> Option<C> {
        self.v.auto_state_of()
    }
    fn visitors(&self) -> Option<C> {
        self.v.visitors_of()
    }
    fn category(&self, id: &str) -> Option<C> {
        self.v.category_of(id)
    }
    fn chcat(&self, ch: &str) -> Option<C> {
        self.v.chcat_of(ch)
    }
    fn chsep(&self, id: &str) -> Option<C> {
        self.v.chsep_of(id)
    }
    fn store(&self) -> Option<C> {
        self.v.store_of()
    }
    fn store_writes(&self) -> Rc<Set<Id>> {
        self.l
            .store_writes
            .get_or_init(|| self.v.store_writes())
            .clone()
    }
    fn from(&self) -> Option<Id> {
        from_of(self.ix())
    }
}

/// No roles: what a member who holds none holds.
pub fn none_held() -> Held {
    no_held()
}
