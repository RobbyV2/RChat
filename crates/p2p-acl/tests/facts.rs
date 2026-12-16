//! Bit(R, b) and Pos(R) read per chain against their definitions: the bit is set iff a live
//! setter has every effective clear of it in its past; the position is the best of the maximal
//! counted writes. Random DAGs of concurrent toggles and moves, read through views like the
//! evaluator's: a downset of the index plus extra writes anywhere, half of them with the downset
//! part's bound just above it. And the ancestor windows of the index against the ancestor sets.

mod common;

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use common::{Rng, Store, ev, plain, rec};
use rchat_p2p_acl::facts::{Sets, View};
use rchat_p2p_acl::js::{self, Fields};
use rchat_p2p_acl::reach::Ix;
use rchat_p2p_acl::rules::{Cls, EVERYONE, Rank, bot, cmp};
use serde_json::{Value, json};

struct TestView {
    d: HashSet<usize>,
    v: HashSet<usize>,
    ef: HashSet<usize>,
    ex: BTreeSet<usize>,
    hi: usize,
}

impl Sets for TestView {
    fn in_e(&self, x: usize) -> bool {
        self.d.contains(&x) || self.ex.contains(&x)
    }
    fn in_d(&self, x: usize) -> bool {
        self.d.contains(&x)
    }
    fn is_void(&self, x: usize) -> bool {
        self.v.contains(&x)
    }
    fn is_eff(&self, x: usize) -> bool {
        self.ef.contains(&x)
    }
    fn is_xv(&self, _x: usize) -> bool {
        false
    }
    fn hi_e(&self, _ix: &Ix) -> usize {
        self.hi
    }
    fn extra_e(&self) -> Vec<usize> {
        self.ex.iter().copied().collect()
    }
}

const BITS: [u32; 3] = [1, 2, 4];

#[derive(Clone, Copy, Debug)]
enum Mode {
    Chain,
    Dag,
    Lanes,
    Meet,
}

struct Universe {
    store: Store,
    ids: Vec<String>,
    tip: HashMap<String, String>,
    ranks: [Rank; 3],
}

impl Universe {
    fn push(
        &mut self,
        rng: &mut Rng,
        t: &str,
        dev: &str,
        c: Value,
        cls: Cls,
        ap: Vec<String>,
    ) -> String {
        let id = format!("{t}.{}", self.ids.len());
        let a = dev.trim_end_matches(|c: char| c.is_ascii_digit());
        let ap: Vec<&str> = ap.iter().map(String::as_str).collect();
        let k = self.ranks[rng.int(self.ranks.len())].clone();
        let e = ev(&id, t, a, dev, self.ids.len() as i64, &ap, c);
        self.store.put(e, rec(k, cls));
        self.tip.insert(dev.to_string(), id.clone());
        self.ids.push(id.clone());
        id
    }
}

fn universe(rng: &mut Rng, mode: Mode) -> (Ix, String) {
    let mut u = Universe {
        store: Store::default(),
        ids: Vec::new(),
        tip: HashMap::new(),
        ranks: [bot(), Rank(1.0, js::id("r1")), Rank(2.0, js::id("r2"))],
    };
    let mask = |rng: &mut Rng| {
        BITS.iter()
            .fold(0, |m, b| if rng.chance(0.5) { m | b } else { m })
    };
    let everyone = mask(rng);
    let g = u.push(
        rng,
        "genesis",
        "O1",
        json!({ "rules": 2, "nonce": "n", "owners": [{ "ik": "O" }], "everyone_bits": everyone }),
        Cls::G,
        vec![],
    );
    let bits = mask(rng);
    let r = u.push(
        rng,
        "role_create",
        "O1",
        json!({ "pos": 1, "bits": bits }),
        Cls::G,
        vec![g],
    );
    let devs: &[&str] = match mode {
        Mode::Chain => &["O1"],
        Mode::Dag => &["O1", "P1", "Q1"],
        Mode::Lanes | Mode::Meet => &["A1", "B1"],
    };
    let n = 10 + rng.int(40);
    for _ in 0..n {
        let dev = devs[rng.int(devs.len())];
        let mut ap = vec![u.tip.get(dev).cloned().unwrap_or_else(|| r.clone())];
        if matches!(mode, Mode::Dag) && u.ids.len() > 2 {
            let mut k = rng.int(3);
            while k > 0 {
                ap.push(u.ids[rng.int(u.ids.len())].clone());
                k -= 1;
            }
        }
        if matches!(mode, Mode::Meet) && rng.chance(0.1) {
            let other = if dev == "A1" { "B1" } else { "A1" };
            ap.push(u.tip.get(other).cloned().unwrap_or_else(|| r.clone()));
        }
        let mut seen = HashSet::new();
        ap.retain(|x| seen.insert(x.clone()));
        if rng.chance(0.3) {
            let pos = 1 + rng.int(5);
            let cls = if rng.chance(0.5) { Cls::G } else { Cls::D };
            u.push(
                rng,
                "role_move",
                dev,
                json!({ "role": r, "pos": pos }),
                cls,
                ap,
            );
            continue;
        }
        let on = rng.chance(0.5);
        let role = if rng.chance(0.8) {
            r.clone()
        } else {
            EVERYONE.to_string()
        };
        let bit = BITS[rng.int(BITS.len())];
        let cls = if on { Cls::G } else { Cls::D };
        u.push(
            rng,
            "role_bits",
            dev,
            json!({ "role": role, "bit": bit, "on": on }),
            cls,
            ap,
        );
    }
    let order = u.store.order.clone();
    let ix = Ix::of(order.iter().map(|s| &**s), &u.store);
    (ix, r)
}

fn bit_def(v: &View<TestView>, ix: &Ix, r: &str, b: u32) -> bool {
    let mut sets = Vec::new();
    let mut clrs = Vec::new();
    for (i, e) in ix.ev.iter().enumerate() {
        let c = &e.c;
        if &*e.t == "genesis" && r == EVERYONE && js::wire(c.get("everyone_bits")) & b != 0 {
            sets.push(i);
        }
        if &*e.t == "role_create" && &*e.id == r && js::wire(c.get("bits")) & b != 0 && v.live(i) {
            sets.push(i);
        }
        if &*e.t != "role_bits" || c.s("role") != Some(r) || js::wire(c.get("bit")) != b {
            continue;
        }
        let on = c.yes("on");
        if on && v.live(i) {
            sets.push(i);
        } else if !on && v.eff_in(i) {
            clrs.push(i);
        }
    }
    sets.iter().any(|&s| clrs.iter().all(|&c| ix.has(s, c)))
}

fn pos_def(v: &View<TestView>, ix: &Ix, r: &str) -> Option<f64> {
    let ws: Vec<usize> = ix
        .pos_w
        .get(r)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .copied()
        .filter(|&x| v.is_pos_write(x, r))
        .collect();
    let max: Vec<usize> = ws
        .iter()
        .copied()
        .filter(|&x| !ws.iter().any(|&y| y != x && ix.has(y, x)))
        .collect();
    let pos = |x: usize| ix.ev[x].c.n("pos").unwrap();
    let mut best: Option<usize> = None;
    for w in max {
        let Some(b) = best else {
            best = Some(w);
            continue;
        };
        let c = cmp(ix.k(w), ix.k(b));
        let (p, pb) = (pos(w), pos(b));
        if c == Ordering::Greater
            || (c == Ordering::Equal && (p < pb || (p == pb && js::lt(&ix.ids[w], &ix.ids[b]))))
        {
            best = Some(w);
        }
    }
    best.map(pos)
}

#[test]
fn bits_and_positions_read_per_chain_equal_their_definitions() {
    let mut rng = Rng(20_261_103);
    let (mut set, mut checked, mut pos) = (0, 0, 0);
    let modes = [Mode::Chain, Mode::Dag, Mode::Lanes, Mode::Meet];
    for u in 0..400 {
        let mode = modes[u % 4];
        let (ix, r) = universe(&mut rng, mode);
        for k in 0..25 {
            let hi = if rng.chance(0.3) {
                ix.n
            } else {
                rng.int(ix.n + 1)
            };
            let mut d: HashSet<usize> = HashSet::new();
            if rng.chance(0.3) {
                d.extend(0..hi);
            } else {
                let mut t = rng.int(4) as i64;
                while t >= 0 && hi > 0 {
                    let x = rng.int(hi);
                    d.insert(x);
                    for y in 0..x {
                        if ix.has(x, y) {
                            d.insert(y);
                        }
                    }
                    t -= 1;
                }
            }
            let pick = |rng: &mut Rng, p: f64, not: Option<&HashSet<usize>>| {
                (0..ix.n)
                    .filter(|i| !not.is_some_and(|n| n.contains(i)) && rng.chance(p))
                    .collect::<Vec<usize>>()
            };
            let bound = if rng.chance(0.5) {
                d.iter().map(|&x| x as i64).max().unwrap_or(-1).max(-1) + 1
            } else {
                ix.n as i64
            };
            let v_set = pick(&mut rng, 0.15, None).into_iter().collect();
            let ef = pick(&mut rng, 0.7, None).into_iter().collect();
            let ex = pick(&mut rng, 0.1, Some(&d)).into_iter().collect();
            let v = View::new(
                &ix,
                TestView {
                    d,
                    v: v_set,
                    ef,
                    ex,
                    hi: bound as usize,
                },
            );
            for role in [r.as_str(), EVERYONE] {
                let defined = role == EVERYONE || v.live(ix.at[r.as_str()]);
                let want = defined.then(|| {
                    BITS.iter()
                        .filter(|b| bit_def(&v, &ix, role, **b))
                        .fold(0, |m, b| m | b)
                });
                if want.is_some_and(|w| w != 0) {
                    set += 1;
                }
                assert_eq!(
                    v.bits(role),
                    want,
                    "universe {u} {mode:?} view {k} role {role}"
                );
                checked += 1;
            }
            let p = pos_def(&v, &ix, &r);
            if p.is_some() {
                pos += 1;
            }
            assert_eq!(v.pos(&r), p, "universe {u} {mode:?} view {k}");
        }
    }
    assert_eq!(checked, 20_000);
    assert!(set > 2000, "{set}");
    assert!(pos > 5000, "{pos}");
}

fn marks(n: usize, mut ap_of: impl FnMut(usize, &[String]) -> Vec<String>) -> (Ix, Store) {
    let mut store = Store::default();
    let mut ids: Vec<String> = Vec::new();
    for i in 0..n {
        let id = format!("e{i}");
        let mut ap = ap_of(i, &ids);
        let mut seen = HashSet::new();
        ap.retain(|x| seen.insert(x.clone()));
        let ap: Vec<&str> = ap.iter().map(String::as_str).collect();
        let mut e = ev(&id, "mark", "A", "A1", i as i64, &ap, json!({}));
        e.ts = i as i64;
        store.put(e, plain());
        ids.push(id);
    }
    let order = store.order.clone();
    let ix = Ix::of(order.iter().map(|s| &**s), &store);
    (ix, store)
}

#[test]
fn ancestor_windows_equal_the_ancestor_sets() {
    for (mode, seeds) in [("chain", 20u32), ("lanes", 20), ("old", 10)] {
        for s in 1..=seeds {
            let mut rng = Rng(s * 104_729 + mode.len() as u32);
            let n = 200 + rng.int(800);
            let lanes = if mode == "lanes" { 2 + rng.int(12) } else { 1 };
            let mut tips: Vec<Option<String>> = vec![None; lanes];
            let (ix, _) = marks(n, |i, ids| {
                let id = format!("e{i}");
                let mut ap = Vec::new();
                if i > 0 {
                    let lane = rng.int(lanes);
                    let first = match &tips[lane] {
                        Some(t) => t.clone(),
                        None => ids[rng.int(i)].clone(),
                    };
                    ap.push(first);
                    if mode == "chain" && rng.chance(0.3) {
                        let back = rng.int(40);
                        ap.push(ids[(i as i64 - 1 - back as i64).max(0) as usize].clone());
                    }
                    if mode == "lanes" && rng.chance(0.05) {
                        let l = rng.int(lanes);
                        ap.push(tips[l].clone().unwrap_or_else(|| ids[0].clone()));
                    }
                    if mode == "old" && rng.chance(0.2) {
                        ap.push(ids[rng.int(i)].clone());
                    }
                    tips[lane] = Some(id);
                }
                ap
            });
            let mut anc: Vec<HashSet<usize>> = Vec::new();
            for pa in &ix.pa {
                let mut a = HashSet::new();
                for &p in pa {
                    a.insert(p);
                    a.extend(anc[p].iter().copied());
                }
                anc.push(a);
            }
            for (i, a) in anc.iter().enumerate() {
                for x in 0..ix.n {
                    assert_eq!(ix.has(i, x), a.contains(&x), "{mode} {s}: has({i}, {x})");
                }
            }
            let words = (ix.n + 31) >> 5;
            for (i, a) in anc.iter().enumerate() {
                for w in 0..words {
                    let want = (0..32).fold(0u32, |m, b| match a.contains(&(w * 32 + b)) {
                        true => m | 1 << b,
                        false => m,
                    });
                    assert_eq!(ix.anc_word(i, w), want, "{mode} {s}: word {w} of {i}");
                }
            }
            for _ in 0..50 {
                let len = 1 + rng.int(4);
                let ap: Vec<js::Id> = (0..len).map(|_| ix.ids[rng.int(ix.n)].clone()).collect();
                let mut want = HashSet::new();
                for id in &ap {
                    let p = ix.at[&**id];
                    want.insert(p);
                    want.extend(anc[p].iter().copied());
                }
                let (bits, size) = ix.closure(&ap);
                assert_eq!(size, want.len());
                for x in 0..ix.n {
                    assert_eq!((bits[x >> 5] >> (x & 31)) & 1 == 1, want.contains(&x));
                }
            }
        }
    }
}

#[test]
fn ancestor_windows_of_lanes_that_meet_take_a_fraction_of_full_bitsets() {
    let n = 6000;
    let mut rng = Rng(7);
    let mut tips: Vec<Option<String>> = vec![None; 8];
    let (ix, _) = marks(n, |i, ids| {
        let id = format!("e{i}");
        let lane = i % 8;
        let mut ap = Vec::new();
        if i > 0 {
            ap.push(tips[lane].clone().unwrap_or_else(|| ids[0].clone()));
            if rng.chance(0.3) {
                ap.push(tips[rng.int(8)].clone().unwrap_or_else(|| ids[0].clone()));
            }
        }
        tips[lane] = Some(id);
        ap
    });
    assert!(ix.anc_bytes() < n * n / 16 / 10, "{}", ix.anc_bytes());
}
