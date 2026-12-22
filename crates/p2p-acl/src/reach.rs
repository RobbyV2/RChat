//! The index of a causally closed set of admitted ACL events: topological numbering,
//! strict-ancestor bitsets built from `ap`, and one event list per fact key.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use rustc_hash::FxBuildHasher;

use crate::evidence::Evidence;
use crate::js::{self, Fields, Id};
use crate::limits::{AGREED, Agreed, EvalLimits};
use crate::rules::{
    AclEv, Cls, Ctx, EVERYONE, INVITE, Rec, introduces, is_fixed_t, owners_of, perms_q, poster,
    rkey,
};

pub type Map<K, V> = IndexMap<K, V, FxBuildHasher>;
pub type Set<K> = IndexSet<K, FxBuildHasher>;

pub fn push_m<V>(m: &mut Map<Id, Vec<V>>, k: &str, v: V) {
    match m.get_mut(k) {
        Some(l) => l.push(v),
        None => {
            m.insert(js::id(k), vec![v]);
        }
    }
}

pub fn add_s(m: &mut Map<Id, Set<Id>>, k: &str, v: &str) {
    match m.get_mut(k) {
        Some(s) => {
            s.insert(js::id(v));
        }
        None => {
            let mut s = Set::default();
            s.insert(js::id(v));
            m.insert(js::id(k), s);
        }
    }
}

pub const EMPTY: &[usize] = &[];

/// An index's ids both ways, shared with the recorded states numbered over it, which read it when
/// another index asks them by id.
#[derive(Default)]
pub struct Names {
    pub ids: Vec<Id>,
    pub at: Map<Id, usize>,
}

/// Events as chains, each in index order.
pub type Runs = Rc<Vec<Vec<usize>>>;

/// A register's writes as causal chains: per (author, device), split by the chain cover; `of`
/// gives each write's chain. Extended as the writes grow.
#[derive(Default, Clone)]
pub struct WChains {
    pub k: usize,
    pub runs: Vec<Vec<usize>>,
    by_key: HashMap<Id, Vec<usize>>,
    pub of: HashMap<usize, usize>,
}

/// The writes of one bit of one role (setters and clears) in index order, with their chains.
#[derive(Default)]
pub struct BitW {
    pub w: Vec<usize>,
    cov: RefCell<Vec<bool>>,
    ch: RefCell<WChains>,
}

pub fn popcount(w: u32) -> u32 {
    w.count_ones()
}

/// Adds `x` (indexed after every event of `runs`) to a chain cover: the last of the latest 8
/// chains whose tip is in B(x), else a new chain. Answers the chain `x` joined.
pub fn chain_cover(ix: &Ix, x: usize, runs: &mut Vec<Vec<usize>>) -> usize {
    let n = runs.len();
    for q in (n.saturating_sub(8)..n).rev() {
        let run = &mut runs[q];
        if ix.has(x, *run.last().expect("runs are never empty")) {
            run.push(x);
            return q;
        }
    }
    runs.push(vec![x]);
    n
}

/// The first `j` in `lo..hi` with `p(j)`, for `p` false then true on `lo..hi`.
pub fn first_true(mut lo: usize, mut hi: usize, p: impl Fn(usize) -> bool) -> usize {
    while lo < hi {
        let m = (lo + hi) >> 1;
        if p(m) {
            hi = m;
        } else {
            lo = m + 1;
        }
    }
    lo
}

#[derive(Default)]
pub struct Ix {
    pub n: usize,
    pub ids: Vec<Id>,
    pub at: Map<Id, usize>,
    pub ev: Vec<Rc<AclEv>>,
    pub rec: Vec<Rc<Rec>>,
    pub local: Option<EvalLimits>,
    /// The limits the server agreed on.
    pub lim: Agreed,
    /// This index's identity: recorded states read by index only over the index they came from.
    pub token: u64,
    pub names: Rc<RefCell<Names>>,
    // Strict ancestors, by event: every index below word `anc_base[i]` is one, and the words
    // from there up to i are kept in `anc_words` from `anc_at[i]` (a window: what was concurrent
    // with i).
    anc_words: Vec<u32>,
    anc_used: usize,
    anc_at: Vec<usize>,
    anc_base: Vec<usize>,
    pub kids: Vec<Vec<usize>>,
    pub pa: Vec<Vec<usize>>,
    pub is_d: Vec<bool>,
    pub is_self_d: Vec<bool>,
    pub fixed: Vec<bool>,
    pub owners: Set<Id>,
    pub genesis: Option<usize>,
    pub by_author: Map<Id, Vec<usize>>,
    pub by_dev: Map<Id, Vec<usize>>,
    pub by_ad: Map<Id, Vec<usize>>,
    pub ad_of: Map<Id, Vec<Id>>,
    pub mem_ev: Map<Id, Vec<usize>>,
    pub join_ev: Map<Id, Vec<usize>>,
    pub rem_ev: Map<Id, Vec<usize>>,
    pub ban_ev: Map<Id, Vec<usize>>,
    pub unban_ev: Map<Id, Vec<usize>>,
    pub timeout_ev: Map<Id, Vec<usize>>,
    pub admin_ev: Map<Id, Vec<usize>>,
    pub role_create: Map<Id, usize>,
    pub role_del: Map<Id, Vec<usize>>,
    pub bit_w: Map<Id, Map<u32, BitW>>,
    pub pos_w: Map<Id, Vec<usize>>,
    pub assign_ev: Map<Id, Vec<usize>>,
    pub revoke_ev: Map<Id, Vec<usize>>,
    pub ever_held: Map<Id, Set<Id>>,
    pub held_by: Map<Id, Set<Id>>,
    pub code_ev: Map<Id, usize>,
    pub code_rev: Map<Id, Vec<usize>>,
    pub code_adds: Map<Id, Vec<usize>>,
    pub add_ev: Map<Id, Vec<usize>>,
    pub uninv_ev: Map<Id, Vec<usize>>,
    pub dev_rev_ev: Map<Id, Vec<usize>>,
    pub rot_by: Map<Id, Vec<usize>>,
    pub intro_ev: Map<Id, Vec<usize>>,
    pub intro_by: Map<Id, Vec<usize>>,
    pub role_named: Map<Id, Vec<usize>>,
    pub role_meta_ev: Map<Id, Vec<usize>>,
    pub profile_mode_ev: Vec<usize>,
    /// `profile_reset` writes by the member they name, and the members each author named.
    pub profile_reset_ev: Map<Id, Vec<usize>>,
    pub profile_reset_by: Map<Id, Set<Id>>,
    pub category_ev: Map<Id, Vec<usize>>,
    pub chcat_ev: Map<Id, Vec<usize>>,
    pub store_ev: Vec<usize>,
    pub chsep_ev: Map<Id, Vec<usize>>,
    pub profile_by: Map<Id, Vec<usize>>,
    pub settings_ev: Vec<usize>,
    pub about_ev: Vec<usize>,
    pub member_list_ev: Vec<usize>,
    pub colors_ev: Vec<usize>,
    pub features_ev: Vec<usize>,
    pub intake_ev: Map<Id, Vec<usize>>,
    pub annc_ev: Map<Id, Vec<usize>>,
    pub forum_config_ev: Map<Id, Vec<usize>>,
    pub fol_ev: Map<Id, Vec<usize>>,
    pub fwr_ev: Map<Id, Vec<usize>>,
    pub hook_ev: Map<Id, Vec<usize>>,
    pub hook_out_ev: Map<Id, Vec<usize>>,
    pub frame_ev: Map<Id, Vec<usize>>,
    pub guest_mod_ev: Map<Id, Vec<usize>>,
    pub channel_features_ev: Map<Id, Vec<usize>>,
    pub join_mode_ev: Vec<usize>,
    pub joins_ev: Vec<usize>,
    pub files_ev: Vec<usize>,
    pub auto_state_ev: Vec<usize>,
    pub visitors_ev: Vec<usize>,
    pub upgrade_ev: Vec<usize>,
    pub channel_ev: Map<Id, Vec<usize>>,
    pub chperm_ev: Map<Id, Vec<usize>>,
    /// The channels that have overwrite events for a subject, and the subjects of a channel's.
    pub chperm_subj: Map<Id, Vec<Id>>,
    pub chperm_of: Map<Id, Vec<Id>>,
    pub proof_ev: Vec<usize>,
    pub denies_at: Map<Id, Vec<usize>>,
    pub id_ops: Vec<usize>,
    death_memo: RefCell<HashMap<Id, Rc<Vec<usize>>>>,
    /// Events with a pool, by poster (owners left out), in index order, and whether each
    /// poster's are a chain (then so are the ones inside any causally closed set: a prefix).
    pub pool_by: Map<Id, Vec<usize>>,
    pub pool_chain: Map<Id, bool>,
    pub evidence: Evidence,
    cov: RefCell<HashMap<Id, Vec<bool>>>,
    pos_ch: RefCell<HashMap<Id, WChains>>,
    run_m: RefCell<HashMap<Id, (usize, Runs)>>,
    pool_ix: RefCell<Vec<Option<Rc<Vec<i64>>>>>,
}

impl Default for Agreed {
    fn default() -> Agreed {
        AGREED
    }
}

fn grow_anc(words: &mut Vec<u32>, need: usize) {
    if words.len() < need {
        words.resize(need.max(words.len() * 2).max(1024), 0);
    }
}

impl Ix {
    pub fn new(cx: &dyn Ctx) -> Ix {
        Ix {
            local: cx.local().copied(),
            lim: *cx.lim(),
            token: crate::packed::token(),
            ..Ix::default()
        }
    }

    /// The indices of event `y`'s pool (-1 for an id not indexed), kept until headers change.
    pub fn pool_ix(&self, y: usize) -> Rc<Vec<i64>> {
        if let Some(Some(p)) = self.pool_ix.borrow().get(y) {
            return p.clone();
        }
        let p: Rc<Vec<i64>> = Rc::new(
            self.rec[y]
                .pool
                .iter()
                .flatten()
                .map(|id| self.at.get(id).map_or(-1, |&i| i as i64))
                .collect(),
        );
        let mut all = self.pool_ix.borrow_mut();
        if all.len() <= y {
            all.resize(y + 1, None);
        }
        all[y] = Some(p.clone());
        p
    }

    /// Forgets the pool indices (the headers changed).
    pub fn reset_pool_ix(&self) {
        self.pool_ix.borrow_mut().clear();
    }

    /// The device limits the evaluator runs under.
    pub fn limits(&self) -> EvalLimits {
        self.local.unwrap_or_else(EvalLimits::defaults)
    }

    /// The rules version of the genesis.
    pub fn rules(&self) -> Option<i64> {
        self.genesis.and_then(|g| self.ev[g].c.i("rules"))
    }

    /// x ∈ B(i)
    pub fn has(&self, i: usize, x: usize) -> bool {
        if x >= i {
            return false;
        }
        let word = x >> 5;
        let base = self.anc_base[i];
        if word < base {
            return true;
        }
        (self.anc_words[self.anc_at[i] + word - base] >> (x & 31)) & 1 != 0
    }
    /// Words below this one of B(i) are whole.
    pub fn anc_floor(&self, i: usize) -> usize {
        self.anc_base[i]
    }
    /// Word `w` of B(i) as a bitset over the index.
    pub fn anc_word(&self, i: usize, w: usize) -> u32 {
        let base = self.anc_base[i];
        if w < base {
            return u32::MAX;
        }
        match w < (i + 31) >> 5 {
            true => self.anc_words[self.anc_at[i] + w - base],
            false => 0,
        }
    }
    /// ORs B(i) into `bits` (a bitset over the index).
    pub fn or_anc(&self, bits: &mut [u32], i: usize) {
        let base = self.anc_base[i];
        let end = (i + 31) >> 5;
        let whole = base.min(bits.len());
        bits[..whole].fill(u32::MAX);
        for (w, word) in bits.iter_mut().enumerate().take(end).skip(base) {
            *word |= self.anc_words[self.anc_at[i] + w - base];
        }
    }
    /// Whether B(i) holds an index set in `bits`.
    pub fn meets_anc(&self, i: usize, bits: &[u32]) -> bool {
        let base = self.anc_base[i];
        let end = (i + 31) >> 5;
        if bits[..base.min(bits.len())].iter().any(|w| *w != 0) {
            return true;
        }
        (base..end).any(|w| {
            self.anc_words[self.anc_at[i] + w - base] & bits.get(w).copied().unwrap_or(0) != 0
        })
    }
    /// Bytes the ancestor sets take.
    pub fn anc_bytes(&self) -> usize {
        self.anc_used * 4 + self.n * 8
    }
    /// B(i) of a new event i from its parents: the prefix every parent has in full, then the
    /// words above it, trimmed of whole words of ancestors at the bottom.
    fn put_anc(&mut self, i: usize, pa: &[usize]) {
        let end = (i + 31) >> 5;
        let mut base = 0;
        for &p in pa {
            base = base.max(self.anc_base[p]);
        }
        let mut tmp = vec![0u32; end - base];
        for &p in pa {
            let pb = self.anc_base[p];
            let pend = (p + 31) >> 5;
            let at = self.anc_at[p];
            for w in base..pend {
                tmp[w - base] |= self.anc_words[at + w - pb];
            }
            if p >> 5 >= base {
                tmp[(p >> 5) - base] |= 1 << (p & 31);
            }
        }
        let mut k = 0;
        while k < tmp.len() && tmp[k] == u32::MAX && (base + k + 1) * 32 <= i {
            k += 1;
        }
        let used = self.anc_used;
        let len = tmp.len() - k;
        grow_anc(&mut self.anc_words, used + len);
        self.anc_words[used..used + len].copy_from_slice(&tmp[k..]);
        self.anc_at.push(used);
        self.anc_base.push(base + k);
        self.anc_used += len;
    }
    /// x ∈ B(y)
    pub fn before(&self, x: usize, y: usize) -> bool {
        self.has(y, x)
    }
    pub fn k(&self, i: usize) -> &crate::rules::Rank {
        &self.rec[i].k
    }

    /// Appends one event whose ACL parents are already indexed.
    pub fn add(&mut self, id: &str, cx: &dyn Ctx) -> usize {
        let i = self.n;
        self.n += 1;
        let e = cx.ev(id);
        let r = cx.rec(id);
        let idv = e.id.clone();
        self.ids.push(idv.clone());
        self.at.insert(idv.clone(), i);
        {
            let mut names = self.names.borrow_mut();
            names.ids.push(idv.clone());
            names.at.insert(idv.clone(), i);
        }
        self.ev.push(e.clone());
        self.rec.push(r.clone());
        self.kids.push(Vec::new());
        let mut pa: Vec<usize> = Vec::new();
        for pid in &e.ap {
            let p = *self
                .at
                .get(pid)
                .unwrap_or_else(|| panic!("acl: parent {pid} of {id} not indexed"));
            if pa.contains(&p) {
                continue;
            }
            pa.push(p);
            self.kids[p].push(i);
        }
        self.put_anc(i, &pa);
        self.pa.push(pa);
        let d = r.cls == Cls::D;
        self.is_d.push(d);
        self.is_self_d.push(d && r.self_d);
        self.fixed.push(is_fixed_t(&e.t));
        push_m(&mut self.by_author, &e.a, i);
        push_m(&mut self.by_dev, &e.dev, i);
        self.evidence.add(
            i,
            &e,
            self.by_dev.get(&*e.dev).expect("pushed above"),
            &self.ev,
            &self.ids,
        );
        let adk = format!("{}\u{1}{}", e.a, e.dev);
        if !self.by_ad.contains_key(adk.as_str()) {
            match self.ad_of.get_mut(&*e.a) {
                Some(l) => l.push(js::id(&adk)),
                None => {
                    self.ad_of.insert(e.a.clone(), vec![js::id(&adk)]);
                }
            }
        }
        push_m(&mut self.by_ad, &adk, i);
        if r.depth >= 0 {
            self.id_ops.push(i);
        }
        let c = &*e.c;
        let s = |k: &str| c.s(k).unwrap_or("");
        match &*e.t {
            "genesis" => {
                self.genesis = Some(i);
                for o in owners_of(c) {
                    self.owners.insert(o);
                }
                push_m(&mut self.mem_ev, &e.a, i);
                self.add_bits(EVERYONE, js::wire(c.get("everyone_bits")), i);
            }
            "join" => {
                push_m(&mut self.mem_ev, &e.a, i);
                push_m(&mut self.join_ev, &e.a, i);
            }
            "kick" => push_m(&mut self.rem_ev, s("to"), i),
            "ban" => {
                push_m(&mut self.rem_ev, s("to"), i);
                push_m(&mut self.ban_ev, s("to"), i);
            }
            "leave" => push_m(&mut self.rem_ev, &e.a, i),
            "unban" => push_m(&mut self.unban_ev, s("to"), i),
            "timeout" => {
                if let Some(to) = c.s("to") {
                    push_m(&mut self.timeout_ev, to, i);
                }
            }
            "admin" => {
                if let Some(to) = c.s("to") {
                    push_m(&mut self.admin_ev, to, i);
                }
            }
            "role_create" => {
                self.role_create.insert(idv.clone(), i);
                self.add_bits(&idv, js::wire(c.get("bits")), i);
                push_m(&mut self.pos_w, &idv, i);
            }
            "role_move" => {
                push_m(&mut self.pos_w, s("role"), i);
                push_m(&mut self.role_named, s("role"), i);
            }
            "role_bits" => {
                self.add_bits(s("role"), js::wire(c.get("bit")), i);
                push_m(&mut self.role_named, s("role"), i);
            }
            "role_del" => {
                push_m(&mut self.role_del, s("role"), i);
                push_m(&mut self.role_named, s("role"), i);
            }
            "role_meta" => {
                if let Some(role) = c.s("role") {
                    push_m(&mut self.role_meta_ev, role, i);
                }
            }
            "profile_mode" => self.profile_mode_ev.push(i),
            "profile_reset" => {
                if let Some(to) = c.s("to") {
                    push_m(&mut self.profile_reset_ev, to, i);
                    add_s(&mut self.profile_reset_by, &e.a, to);
                }
            }
            "about" => self.about_ev.push(i),
            "member_list" => self.member_list_ev.push(i),
            "colors" => self.colors_ev.push(i),
            "intake" => {
                if let Some(ch) = c.s("ch") {
                    push_m(&mut self.intake_ev, ch, i);
                }
            }
            "fol" | "fwr" => {
                if let Some(x) = c.s("id") {
                    match &*e.t {
                        "fol" => push_m(&mut self.fol_ev, x, i),
                        _ => push_m(&mut self.fwr_ev, x, i),
                    }
                }
            }
            "hook" => {
                if let Some(x) = c.s("id") {
                    push_m(&mut self.hook_ev, x, i);
                }
            }
            "hook_out" => {
                if let Some(x) = c.s("id") {
                    push_m(&mut self.hook_out_ev, x, i);
                }
            }
            "frame" => {
                if let Some(x) = c.s("id") {
                    push_m(&mut self.frame_ev, x, i);
                }
            }
            "guest_mod" => {
                if let Some(g) = c.s("g") {
                    push_m(&mut self.guest_mod_ev, g, i);
                }
            }
            "annc" => {
                if let Some(ch) = c.s("ch") {
                    push_m(&mut self.annc_ev, ch, i);
                }
            }
            "chcfg" => {
                if let Some(ch) = c.s("ch").filter(|ch| ch.encode_utf16().count() == 11) {
                    push_m(&mut self.forum_config_ev, ch, i);
                }
            }
            "chfeatures" => {
                if let Some(ch) = c.s("ch") {
                    push_m(&mut self.channel_features_ev, ch, i);
                }
            }
            "features" => self.features_ev.push(i),
            "join_mode" => self.join_mode_ev.push(i),
            "joins" => self.joins_ev.push(i),
            "files" => self.files_ev.push(i),
            "auto_state" => self.auto_state_ev.push(i),
            "visitors" => self.visitors_ev.push(i),
            "category" => {
                if let Some(x) = c.s("id") {
                    push_m(&mut self.category_ev, x, i);
                }
            }
            "chcat" => {
                if let Some(ch) = c.s("ch") {
                    push_m(&mut self.chcat_ev, ch, i);
                }
            }
            "store" => self.store_ev.push(i),
            "chsep" => {
                if let Some(x) = c.s("id") {
                    push_m(&mut self.chsep_ev, x, i);
                }
            }
            "assign" => {
                push_m(
                    &mut self.assign_ev,
                    &format!("{}|{}", s("to"), s("role")),
                    i,
                );
                add_s(&mut self.ever_held, s("to"), s("role"));
                add_s(&mut self.held_by, s("role"), s("to"));
                push_m(&mut self.role_named, s("role"), i);
            }
            "revoke" => push_m(
                &mut self.revoke_ev,
                &format!("{}|{}", s("to"), s("role")),
                i,
            ),
            "code" => {
                self.code_ev.insert(idv.clone(), i);
            }
            "code_revoke" => push_m(&mut self.code_rev, s("code"), i),
            "add" => {
                push_m(&mut self.add_ev, s("to"), i);
                if let Some(code) = c.s("code") {
                    push_m(&mut self.code_adds, code, i);
                }
            }
            "uninvite" => push_m(&mut self.uninv_ev, s("to"), i),
            "device_revoke" => push_m(&mut self.dev_rev_ev, s("dk"), i),
            "primary_rotate" => push_m(&mut self.rot_by, &e.a, i),
            "profile" => push_m(&mut self.profile_by, &e.a, i),
            "settings" => self.settings_ev.push(i),
            "upgrade" => self.upgrade_ev.push(i),
            "channel" => push_m(&mut self.channel_ev, s("id"), i),
            "chperm" => {
                let (ch, subj) = (s("ch"), s("subj"));
                let key = format!("{ch}|{subj}");
                if !self.chperm_ev.contains_key(key.as_str()) {
                    push_m(&mut self.chperm_subj, subj, js::id(ch));
                    push_m(&mut self.chperm_of, ch, js::id(subj));
                }
                push_m(&mut self.chperm_ev, &key, i);
            }
            "proof" => self.proof_ev.push(i),
            _ => {}
        }
        if r.pool.is_some() {
            let p = poster(&e).clone();
            if self.owners.contains(&p) {
                // An owner's pool is never counted.
            } else if let Some(l) = self.pool_by.get(&p) {
                let last = *l.last().expect("pool lists are never empty");
                if self.pool_chain.get(&p) == Some(&true) && !self.has(i, last) {
                    self.pool_chain.insert(p.clone(), false);
                }
                self.pool_by.get_mut(&p).expect("found above").push(i);
            } else {
                self.pool_by.insert(p.clone(), vec![i]);
                self.pool_chain.insert(p, true);
            }
        }
        let intro = introduces(&e);
        if !intro.is_empty() {
            push_m(&mut self.intro_by, &e.a, i);
            for v in intro {
                push_m(&mut self.intro_ev, &v, i);
            }
        }
        if d {
            push_m(&mut self.denies_at, &rkey(&r.k), i);
        }
        self.death_memo.borrow_mut().clear();
        i
    }

    /// Indexes a whole set in a topological order of its `ap` links (Kahn), whatever order
    /// `ids` is given in.
    pub fn of<'a>(ids: impl IntoIterator<Item = &'a str>, cx: &dyn Ctx) -> Ix {
        let mut ix = Ix::new(cx);
        let list: Vec<Id> = ids.into_iter().map(js::id).collect();
        let in_set: HashSet<&str> = list.iter().map(|s| &**s).collect();
        let mut indeg: HashMap<&str, usize> = HashMap::new();
        let mut kids_of: Map<Id, Vec<Id>> = Map::default();
        let evs: Vec<Rc<AclEv>> = list.iter().map(|id| cx.ev(id)).collect();
        for (id, e) in list.iter().zip(&evs) {
            let mut d = 0;
            let mut seen: HashSet<&str> = HashSet::new();
            for p in &e.ap {
                if !seen.insert(p) {
                    continue;
                }
                if in_set.contains(&**p) {
                    d += 1;
                    push_m(&mut kids_of, p, id.clone());
                }
            }
            indeg.insert(id, d);
        }
        let mut q: Vec<Id> = list
            .iter()
            .filter(|id| indeg.get(&***id) == Some(&0))
            .cloned()
            .collect();
        let mut h = 0;
        while h < q.len() {
            let id = q[h].clone();
            h += 1;
            ix.add(&id, cx);
            for k in kids_of.get(&id).cloned().unwrap_or_default() {
                let d = indeg.get_mut(&*k).expect("every kid has a degree");
                *d -= 1;
                if *d == 0 {
                    q.push(k);
                }
            }
        }
        assert_eq!(ix.n, list.len(), "acl: set is not causally closed");
        ix
    }

    fn add_bits(&mut self, r: &str, mask: u32, i: usize) {
        if !self.bit_w.contains_key(r) {
            self.bit_w.insert(js::id(r), Map::default());
        }
        let m = self.bit_w.get_mut(r).expect("inserted above");
        let mut b: u32 = 1;
        while b > 0 && b <= mask {
            if mask & b != 0 {
                m.entry(b).or_default().w.push(i);
            }
            // The client's 32-bit shift turns 2^31 negative and stops there.
            if b == 1 << 30 {
                break;
            }
            b <<= 1;
        }
    }

    /// C(ap) as a word bitset over the index, and its size.
    pub fn closure(&self, ap: &[Id]) -> (Vec<u32>, usize) {
        let mut bits = vec![0u32; (self.n + 31) >> 5];
        for pid in ap {
            let p = *self
                .at
                .get(pid)
                .unwrap_or_else(|| panic!("acl: {pid} not indexed"));
            self.or_anc(&mut bits, p);
            bits[p >> 5] |= 1 << (p & 31);
        }
        let size = bits.iter().map(|w| w.count_ones() as usize).sum();
        (bits, size)
    }

    /// pos_cov(R)[k]: every position write of R indexed before pos_w(R)[k] is in its past
    /// (extended lazily). A register read from the top stops at the first maximal write with
    /// this flag.
    pub fn pos_cov(&self, r: &str) -> Vec<bool> {
        let ws = self.pos_w.get(r).map_or(EMPTY, Vec::as_slice);
        let mut cov = self.cov.borrow_mut();
        let c = cov.entry(js::id(r)).or_default();
        self.extend_cov(ws, c);
        c.clone()
    }
    /// The same flags over the writes of one bit of a role.
    pub fn bit_cov(&self, l: &BitW) -> Vec<bool> {
        let mut c = l.cov.borrow_mut();
        self.extend_cov(&l.w, &mut c);
        c.clone()
    }
    /// The chains of a register's writes `ws`, extended lazily.
    fn chains_of(&self, ws: &[usize], c: &mut WChains) {
        let WChains {
            k,
            runs,
            by_key,
            of,
        } = c;
        while *k < ws.len() {
            let x = ws[*k];
            let key = js::id(&format!("{}\u{1}{}", self.ev[x].a, self.ev[x].dev));
            let mine = by_key.entry(key).or_default();
            let n = mine.len();
            let mut joined = None;
            for q in (n.saturating_sub(8)..n).rev() {
                let r = mine[q];
                if self.has(x, *runs[r].last().expect("runs are never empty")) {
                    runs[r].push(x);
                    joined = Some(r);
                    break;
                }
            }
            let run = joined.unwrap_or_else(|| {
                runs.push(vec![x]);
                mine.push(runs.len() - 1);
                runs.len() - 1
            });
            of.insert(x, run);
            *k += 1;
        }
    }
    pub fn bit_chains(&self, l: &BitW) -> WChains {
        let mut c = l.ch.borrow_mut();
        self.chains_of(&l.w, &mut c);
        c.clone()
    }
    pub fn pos_chains(&self, r: &str) -> WChains {
        let ws = self.pos_w.get(r).map_or(EMPTY, Vec::as_slice);
        let mut all = self.pos_ch.borrow_mut();
        let c = all.entry(js::id(r)).or_default();
        self.chains_of(ws, c);
        c.clone()
    }
    fn extend_cov(&self, ws: &[usize], c: &mut Vec<bool>) {
        for k in c.len()..ws.len() {
            if k == 0 {
                c.push(true);
                continue;
            }
            let mut v = self.has(ws[k], ws[k - 1]) && c[k - 1];
            if !v {
                v = (0..k).all(|j| self.has(ws[k], ws[j]));
            }
            c.push(v);
        }
    }

    /// The events of one (author, device) as chains, extended lazily: on a chain the events in
    /// B(d) are a prefix and those with d in their past a suffix.
    pub fn runs_of(&self, key: &str) -> Runs {
        let l = self.by_ad.get(key).map_or(EMPTY, Vec::as_slice);
        let mut all = self.run_m.borrow_mut();
        let r = all.entry(js::id(key)).or_default();
        if r.0 < l.len() {
            let runs = Rc::make_mut(&mut r.1);
            while r.0 < l.len() {
                chain_cover(self, l[r.0], runs);
                r.0 += 1;
            }
        }
        r.1.clone()
    }

    /// Events x with the code in B(x) whose admission state lacks the issuer's Mem or Invite
    /// (sticky code death).
    pub fn death_list(&self, code: &str) -> Rc<Vec<usize>> {
        if let Some(l) = self.death_memo.borrow().get(code) {
            return l.clone();
        }
        let mut l = Vec::new();
        if let Some(&c) = self.code_ev.get(code) {
            let iss = self.ev[c].a.clone();
            let mut seen = vec![false; self.n];
            let mut st = vec![c];
            while let Some(y) = st.pop() {
                for &z in &self.kids[y] {
                    if seen[z] {
                        continue;
                    }
                    seen[z] = true;
                    st.push(z);
                    let lf = self.rec[z].local.get(self).facts(self);
                    if !lf.mem(&iss) || perms_q(&*lf, &iss) & INVITE == 0 {
                        l.push(z);
                    }
                }
            }
            l.sort_unstable();
        }
        let l = Rc::new(l);
        self.death_memo.borrow_mut().insert(js::id(code), l.clone());
        l
    }
}
