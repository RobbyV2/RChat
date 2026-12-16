//! The protection state of a server's identities: for every identity whose creation record a
//! set of admitted access events holds, whether the record is void or the identity frozen, the
//! keys of its chain heads, the head each of its records was made under, and the records that
//! are inert. A function of the set alone: the causal order, the records' signers and the chain
//! records they carry.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::chain::{self, Chain, Head, is_chain_record, is_creation, record_id};

/// What the protection state reads of an event: its type, acting identity, signing device and
/// content.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyEv {
    pub id: String,
    pub t: String,
    pub a: String,
    pub dev: String,
    pub c: Map<String, Value>,
}

/// What the protection state reads of the set it is computed over.
pub trait KeysCtx {
    fn ev(&self, id: &str) -> &KeyEv;
    /// Whether `x` is in the strict causal past of `y`.
    fn in_past(&self, x: &str, y: &str) -> bool;
    /// An identity op at admission: the genesis, a device added, a rotation, a join that
    /// introduces its device.
    fn intro(&self, id: &str) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Protected,
    Void,
    Frozen,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Protected => "protected",
            State::Void => "void",
            State::Frozen => "frozen",
        }
    }
}

/// Why a creation record is void: another creation record, or a record signed by the identity
/// key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Cr,
    Ik,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IdentityKeys {
    pub st: State,
    pub why: Option<Why>,
    /// The keys a record positioned on the whole set may be signed by: recovery keys, primaries.
    pub rec: Vec<String>,
    pub prim: Vec<String>,
    /// The identities of the creation records the set carries (one, or several when void).
    pub crs: Vec<String>,
    pub cr: Option<Value>,
    /// Every chain record the set carries for the identity.
    pub chain: Vec<Value>,
    pub heads: Vec<Head>,
}

/// A rotation's single chain head with the devices it keeps (the sibling rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head1 {
    pub d: String,
    pub keep: Vec<String>,
}

/// A record's admitted signer and the head of its own position it was made under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordAt {
    pub by: String,
    pub head: Option<Head>,
    /// Signed by the head's recovery key (else by its primary).
    pub rk: bool,
    /// A rotation not signed by the identity key: the single chain head of its position, when
    /// it is a chain record.
    pub head1: Option<Head1>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Protection {
    pub ids: BTreeMap<String, IdentityKeys>,
    /// Per record (a rotation, a device certificate, a revocation) and per `<upgrade> <ik>`.
    pub records: BTreeMap<String, RecordAt>,
    pub inert: BTreeSet<String>,
    /// The valid rotations of protected identities.
    pub lineage: BTreeSet<String>,
    /// The frozen identities, each with the carriers of its rival records.
    pub frozen: BTreeMap<String, Vec<String>>,
    pub rival_carriers: BTreeSet<String>,
    pub inert_upgrades: BTreeSet<String>,
}

impl Protection {
    /// The state of an identity; none for one whose creation record the set does not hold.
    pub fn state_of(&self, ik: &str) -> Option<State> {
        self.ids.get(ik).map(|keys| keys.st)
    }
}

fn is_record_type(t: &str) -> bool {
    matches!(
        t,
        "primary_rotate" | "device_add" | "device_revoke" | "join"
    )
}

fn strings(x: Option<&Value>) -> Vec<String> {
    x.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// The devices an event introduces.
pub fn introduced(e: &KeyEv) -> Vec<String> {
    match e.t.as_str() {
        "genesis" | "join" | "device_add" => vec![e.dev.clone()],
        "primary_rotate" => {
            let mut out = vec![e.dev.clone()];
            out.extend(strings(e.c.get("keep")));
            out
        }
        _ => Vec::new(),
    }
}

fn bundle_of<'a>(e: &'a KeyEv, a: &str) -> Option<&'a Map<String, Value>> {
    match e.t.as_str() {
        "join" => (e.a == a).then(|| e.c.get("idb")?.as_object()).flatten(),
        "genesis" => {
            e.c.get("owners")?
                .as_array()?
                .iter()
                .filter_map(Value::as_object)
                .find(|o| o.get("ik").and_then(Value::as_str) == Some(a))
        }
        _ => None,
    }
}

/// The creation record an introduction carries for identity `a`.
pub fn creation_of<'a>(e: &'a KeyEv, a: &str) -> Option<&'a Value> {
    let cr = bundle_of(e, a)?.get("cr")?;
    (is_creation(cr) && cr["ik"].as_str() == Some(a)).then_some(cr)
}

fn chain_ok(x: Option<&Value>, a: &str) -> Vec<Value> {
    x.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| is_chain_record(r) && r["ik"].as_str() == Some(a))
        .cloned()
        .collect()
}

/// The chain records an event carries for identity `a`: an introduction's, or a rotation's.
pub fn carried_of(e: &KeyEv, a: &str) -> Vec<Value> {
    if e.t == "primary_rotate" {
        return match e.a == a {
            true => chain_ok(e.c.get("chain"), a),
            false => Vec::new(),
        };
    }
    match creation_of(e, a) {
        Some(_) => chain_ok(bundle_of(e, a).and_then(|b| b.get("chain")), a),
        None => Vec::new(),
    }
}

/// The key a record names as its signer: an absent `by` means the identity key.
pub fn signer_of(e: &KeyEv) -> String {
    let by = match e.t.as_str() {
        "join" => e.c.get("idb").and_then(|idb| idb.get("by")),
        _ => e.c.get("by"),
    };
    by.and_then(Value::as_str).unwrap_or(&e.a).to_string()
}

struct SigRec<'a> {
    u: &'a KeyEv,
    by: String,
    chain: Vec<Value>,
}

fn sig_entry<'a>(u: &'a KeyEv, a: &str) -> Option<SigRec<'a>> {
    if u.t != "upgrade" {
        return None;
    }
    let s = u.c.get("sigs")?.as_object()?.get(a)?;
    match s {
        Value::String(_) => Some(SigRec {
            u,
            by: a.to_string(),
            chain: Vec::new(),
        }),
        Value::Object(entry) => Some(SigRec {
            u,
            by: entry
                .get("by")
                .and_then(Value::as_str)
                .unwrap_or(a)
                .to_string(),
            chain: chain_ok(entry.get("chain"), a),
        }),
        _ => None,
    }
}

fn owners_of(g: Option<&KeyEv>) -> Vec<String> {
    g.and_then(|g| g.c.get("owners")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|o| o.get("ik")?.as_str().map(str::to_string))
        .collect()
}

struct Carrier {
    id: String,
    recs: Vec<Value>,
}

fn id_of(r: &Value) -> String {
    record_id(r).unwrap_or_default()
}

fn seq_of(x: &Value) -> u64 {
    crate::canonical::int_of(x)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

fn head_of(r: &Value) -> Head {
    Head {
        n: seq_of(&r["n"]),
        d: id_of(r),
    }
}

fn read(cr: &Value, recs: &[Value]) -> Chain {
    chain::read(cr, recs).expect("a creation record the set carries verifies")
}

/// A chain read at a position: when the records the position brings make rival resets, they are
/// read on their own branch (what they carry and its ancestors), as admission checks them.
fn branch_of(cr: &Value, before: &[Value], own: &[Value]) -> Chain {
    let all: Vec<Value> = before.iter().chain(own).cloned().collect();
    let whole = read(cr, &all);
    if own.is_empty() || !whole.frozen() {
        return whole;
    }
    let mut keep: BTreeSet<String> = BTreeSet::new();
    for r in own {
        let mut d = Some(id_of(r));
        while let Some(at) = d {
            let Some(rec) = whole.record(&at) else { break };
            d = rec["prev"].as_str().map(str::to_string);
            keep.insert(at);
        }
    }
    let branch: Vec<Value> = all
        .into_iter()
        .filter(|r| keep.contains(&id_of(r)))
        .collect();
    read(cr, &branch)
}

fn head_by(view: &Chain, by: &str, key: bool) -> Option<Head> {
    view.heads().into_iter().find(|h| {
        let named = match key {
            true => view.in_force(h),
            false => view.primary_id(h),
        };
        named == Some(by)
    })
}

/// The protection state of the events `ids` (with `ghosts`, dropped events whose headers stay).
pub fn protection(ids: &[String], cx: &impl KeysCtx, ghosts: &[String]) -> Protection {
    let mut out = Protection::default();
    let evs: Vec<&KeyEv> = ids.iter().chain(ghosts).map(|id| cx.ev(id)).collect();
    let g = evs.iter().copied().find(|e| e.t == "genesis");
    let rules = g
        .and_then(|g| g.c.get("rules"))
        .and_then(Value::as_i64)
        .unwrap_or(2);
    if rules != 3 {
        return out;
    }
    let owners = owners_of(g);
    // Each identity's creation records by their identities, in the order the set brings them.
    let mut crs: Vec<(String, Vec<(String, Value)>)> = Vec::new();
    let mut add_cr = |a: &str, c: Option<&Value>| {
        let Some(c) = c else { return };
        let d = id_of(c);
        let at = match crs.iter().position(|(ik, _)| ik == a) {
            Some(at) => at,
            None => {
                crs.push((a.to_string(), Vec::new()));
                crs.len() - 1
            }
        };
        match crs[at].1.iter_mut().find(|(have, _)| *have == d) {
            Some(slot) => slot.1 = c.clone(),
            None => crs[at].1.push((d, c.clone())),
        }
    };
    if let Some(g) = g {
        let mut seen: Vec<&String> = Vec::new();
        for o in &owners {
            if !seen.contains(&o) {
                seen.push(o);
                add_cr(o, creation_of(g, o));
            }
        }
    }
    for e in evs.iter().filter(|e| e.t == "join") {
        add_cr(&e.a, creation_of(e, &e.a));
    }
    if crs.is_empty() {
        return out;
    }
    let conc = |x: &str, y: &str| x != y && !cx.in_past(x, y) && !cx.in_past(y, x);
    let upgrades: Vec<&KeyEv> = evs
        .iter()
        .copied()
        .filter(|e| e.t == "upgrade" && e.c.get("sigs").is_some_and(Value::is_object))
        .collect();

    for (a, vals) in &crs {
        let mine: Vec<&KeyEv> = evs.iter().copied().filter(|e| e.a == *a).collect();
        let records: Vec<&KeyEv> = mine
            .iter()
            .copied()
            .filter(|e| is_record_type(&e.t) && (e.t != "join" || cx.intro(&e.id)))
            .collect();
        let sig_recs: Vec<SigRec> = upgrades.iter().filter_map(|u| sig_entry(u, a)).collect();
        let mut carriers: Vec<Carrier> = Vec::new();
        for e in &evs {
            let ours = match e.t == "genesis" {
                true => owners.contains(a),
                false => e.a == *a,
            };
            if !ours {
                continue;
            }
            let recs = carried_of(e, a);
            if !recs.is_empty() {
                carriers.push(Carrier {
                    id: e.id.clone(),
                    recs,
                });
            }
        }
        for s in sig_recs.iter().filter(|s| !s.chain.is_empty()) {
            carriers.push(Carrier {
                id: s.u.id.clone(),
                recs: s.chain.clone(),
            });
        }
        let cr = &vals[0].1;
        let chain_all: Vec<Value> = carriers.iter().flat_map(|c| c.recs.clone()).collect();
        let whole = read(cr, &chain_all);
        let ik_rec =
            records.iter().any(|e| signer_of(e) == *a) || sig_recs.iter().any(|s| s.by == *a);
        let why = match (vals.len() > 1, ik_rec) {
            (true, _) => Some(Why::Cr),
            (false, true) => Some(Why::Ik),
            (false, false) => None,
        };
        let mut cr_ids: Vec<String> = vals.iter().map(|(d, _)| d.clone()).collect();
        cr_ids.sort();
        if why.is_some() {
            for e in &records {
                let by = signer_of(e);
                if by != *a {
                    out.inert.insert(e.id.clone());
                }
                out.records.insert(
                    e.id.clone(),
                    RecordAt {
                        by,
                        head: None,
                        rk: false,
                        head1: None,
                    },
                );
            }
            for s in &sig_recs {
                out.records.insert(
                    format!("{} {a}", s.u.id),
                    RecordAt {
                        by: s.by.clone(),
                        head: None,
                        rk: false,
                        head1: None,
                    },
                );
                if s.by != *a {
                    out.inert.insert(s.u.id.clone());
                    out.inert_upgrades.insert(s.u.id.clone());
                }
            }
            out.ids.insert(
                a.clone(),
                IdentityKeys {
                    st: State::Void,
                    why,
                    rec: vec![a.clone()],
                    prim: vec![a.clone()],
                    crs: cr_ids,
                    cr: None,
                    chain: Vec::new(),
                    heads: Vec::new(),
                },
            );
            continue;
        }
        let is_frozen = whole.frozen();
        let mut carriers_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for c in &carriers {
            for r in c.recs.iter().filter(|r| whole.verifies(r)) {
                carriers_of.entry(id_of(r)).or_default().push(c.id.clone());
            }
        }
        let known_at = |x: &str| -> Vec<Value> {
            carriers
                .iter()
                .filter(|c| cx.in_past(&c.id, x))
                .flat_map(|c| c.recs.clone())
                .collect()
        };
        let nodes: Vec<&Value> = whole.records();
        let changes: Vec<&Value> = nodes
            .iter()
            .copied()
            .filter(|r| r.get("rk").is_some())
            .collect();
        let mut rivals: Vec<String> = Vec::new();
        if is_frozen {
            for m in &changes {
                let d = id_of(m);
                let by = whole.signer(&d);
                let rival = changes.iter().any(|m2| {
                    let d2 = id_of(m2);
                    d2 != d
                        && whole.signer(&d2) == by
                        && !whole.under(&d, &d2)
                        && !whole.under(&d2, &d)
                });
                if rival {
                    rivals.push(d);
                }
            }
            let mut carrying: BTreeSet<String> = BTreeSet::new();
            for d in &rivals {
                carrying.extend(carriers_of.get(d).into_iter().flatten().cloned());
            }
            out.rival_carriers.extend(carrying.iter().cloned());
            out.frozen.insert(a.clone(), carrying.into_iter().collect());
        }
        let under_rival = |d: &str| rivals.iter().any(|m| whole.under(m, d));
        let death_valid = |d: &str| whole.counts(d) || (is_frozen && under_rival(d));
        let mut rk_keys: BTreeSet<String> = BTreeSet::new();
        rk_keys.extend(cr["rk"].as_str().map(str::to_string));
        for r in &nodes {
            rk_keys.extend(whole.in_force(&head_of(r)).map(str::to_string));
        }
        let rk_carrier = |c: &str| {
            let ce = cx.ev(c);
            ce.t == "primary_rotate" && rk_keys.contains(&signer_of(ce))
        };
        // Does a record made under `node` (signed by its recovery key, else by its primary) and
        // positioned at `pos` die in the set? `view` holds the node. For an upgrade (`upg`), key
        // death and epoch death read only carriers that are rotations signed by a recovery key.
        let dies = |node: &Head, view: &Chain, rk_signed: bool, by: &str, pos: &str, upg: bool| {
            if !view.counts(&node.d) {
                return true;
            }
            let killer = |c: &String| conc(c, pos) && (!upg || rk_carrier(c));
            nodes.iter().any(|m| {
                let d = id_of(m);
                if !death_valid(&d) {
                    return false;
                }
                let hit = match rk_signed {
                    true => {
                        m.get("rk").is_some()
                            && whole.signer(&d) == Some(by)
                            && whole.under(&node.d, &d)
                    }
                    false => seq_of(&m["n"]) > node.n,
                };
                hit && carriers_of.get(&d).is_some_and(|cs| cs.iter().any(killer))
            })
        };

        let mut inert_rk: BTreeSet<String> = BTreeSet::new();
        for e in &records {
            let id = e.id.as_str();
            let by = signer_of(e);
            let carries = match e.t.as_str() {
                "primary_rotate" | "join" => carried_of(e, a),
                _ => Vec::new(),
            };
            let before = known_at(id);
            let t0 = read(cr, &before);
            let t1 = branch_of(cr, &before, &carries);
            let fresh = carries.iter().any(|r| !t0.verifies(r));
            let (node, rk) = match e.t.as_str() {
                "primary_rotate" => match head_by(&t1, &by, true) {
                    Some(node) => (Some(node), true),
                    None => (fresh.then(|| head_by(&t1, &by, false)).flatten(), false),
                },
                "device_revoke" => match head_by(&t0, &by, true) {
                    Some(node) => (Some(node), true),
                    None => (head_by(&t0, &by, false), false),
                },
                _ => (head_by(&t1, &by, false), false),
            };
            let heads1 = t1.heads();
            let head1 = match (e.t == "primary_rotate", &heads1[..]) {
                (true, [only]) if only.n > 0 => Some(Head1 {
                    d: only.d.clone(),
                    keep: t1.trusted(only),
                }),
                _ => None,
            };
            out.records.insert(
                id.to_string(),
                RecordAt {
                    by: by.clone(),
                    head: node.clone(),
                    rk,
                    head1,
                },
            );
            if is_frozen && e.t == "device_revoke" {
                continue;
            }
            let Some(node) = node else {
                out.inert.insert(id.to_string());
                inert_rk.insert(id.to_string());
                continue;
            };
            if dies(&node, &whole, rk, &by, id, true) {
                inert_rk.insert(id.to_string());
            }
            if dies(&node, &whole, rk, &by, id, false) {
                out.inert.insert(id.to_string());
            } else if e.t == "primary_rotate" {
                out.lineage.insert(id.to_string());
            }
        }

        for s in &sig_recs {
            let u = s.u.id.as_str();
            let before = known_at(u);
            let t1 = branch_of(cr, &before, &s.chain);
            let (node, rk) = match head_by(&t1, &s.by, false) {
                Some(node) => (Some(node), false),
                None => match head_by(&t1, &s.by, true) {
                    Some(node) => (Some(node), true),
                    None => (None, false),
                },
            };
            out.records.insert(
                format!("{u} {a}"),
                RecordAt {
                    by: s.by.clone(),
                    head: node.clone(),
                    rk,
                    head1: None,
                },
            );
            let Some(node) = node else {
                out.inert.insert(u.to_string());
                continue;
            };
            let extended;
            let view = match s.chain.is_empty() {
                true => &whole,
                false => {
                    let all: Vec<Value> = chain_all.iter().chain(&s.chain).cloned().collect();
                    extended = read(cr, &all);
                    &extended
                }
            };
            if dies(&node, view, rk, &s.by, u, true) {
                out.inert.insert(u.to_string());
            }
        }

        // An event whose device's every introduction (in its past, or itself) is inert is
        // inert. An upgrade reads its author device's introductions with the recovery-key-only
        // deaths.
        let upg_set: BTreeSet<&str> = sig_recs.iter().map(|s| s.u.id.as_str()).collect();
        let mut intros_of: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for e in mine.iter().filter(|e| cx.intro(&e.id)) {
            for dev in introduced(e) {
                intros_of.entry(dev).or_default().push(&e.id);
            }
        }
        for e in &mine {
            let id = e.id.as_str();
            let is_upg = upg_set.contains(id);
            let need_rk = !inert_rk.contains(id) && (is_upg || cx.intro(id));
            if out.inert.contains(id) && !need_rk {
                continue;
            }
            let intros: Vec<&str> = intros_of
                .get(&e.dev)
                .into_iter()
                .flatten()
                .copied()
                .filter(|x| *x == id || cx.in_past(x, id))
                .collect();
            let all_inert_rk = !intros.is_empty() && intros.iter().all(|x| inert_rk.contains(*x));
            if need_rk && ((is_upg && out.inert.contains(id)) || all_inert_rk) {
                inert_rk.insert(id.to_string());
            }
            if out.inert.contains(id) {
                continue;
            }
            if is_upg {
                if inert_rk.contains(id) {
                    out.inert.insert(id.to_string());
                }
                continue;
            }
            if !intros.is_empty() && intros.iter().all(|x| out.inert.contains(*x)) {
                out.inert.insert(id.to_string());
            }
        }
        for u in &upg_set {
            if out.inert.contains(*u) {
                out.inert_upgrades.insert(u.to_string());
            }
        }

        let heads = whole.heads();
        let sorted = |ids: BTreeSet<String>| -> Vec<String> { ids.into_iter().collect() };
        let rec = heads
            .iter()
            .filter_map(|h| whole.in_force(h).map(str::to_string));
        let prim = heads
            .iter()
            .filter_map(|h| whole.primary_id(h).map(str::to_string));
        let (rec, prim) = (sorted(rec.collect()), sorted(prim.collect()));
        let state = match is_frozen {
            true => IdentityKeys {
                st: State::Frozen,
                why: None,
                rec: Vec::new(),
                prim: Vec::new(),
                crs: cr_ids,
                cr: Some(cr.clone()),
                chain: chain_all.clone(),
                heads: Vec::new(),
            },
            false => IdentityKeys {
                st: State::Protected,
                why: None,
                rec,
                prim,
                crs: cr_ids,
                cr: Some(cr.clone()),
                chain: chain_all.clone(),
                heads: heads.clone(),
            },
        };
        out.ids.insert(a.clone(), state);
    }
    out
}

/// A rotation is in keep when its posting device and every device it keeps are in the keep of
/// its position's single head, and that keep names at most `dev_cap` devices.
pub fn in_keep(e: &KeyEv, at: Option<&RecordAt>, dev_cap: usize) -> bool {
    let Some(h) = at.and_then(|at| at.head1.as_ref()) else {
        return false;
    };
    if e.t != "primary_rotate" || h.keep.len() > dev_cap {
        return false;
    }
    h.keep.contains(&e.dev) && strings(e.c.get("keep")).iter().all(|v| h.keep.contains(v))
}

/// Two concurrent rotations of one identity, in keep for one chain head: sibling carriers.
pub fn same_head(x: &KeyEv, y: &KeyEv, cx: &impl KeysCtx, p: &Protection, dev_cap: usize) -> bool {
    if x.id == y.id || x.a != y.a || x.t != "primary_rotate" || y.t != "primary_rotate" {
        return false;
    }
    let (hx, hy) = (p.records.get(&x.id), p.records.get(&y.id));
    let heads = (
        hx.and_then(|h| h.head1.as_ref()),
        hy.and_then(|h| h.head1.as_ref()),
    );
    let (Some(a), Some(b)) = heads else {
        return false;
    };
    a.d == b.d
        && !cx.in_past(&y.id, &x.id)
        && !cx.in_past(&x.id, &y.id)
        && in_keep(x, hx, dev_cap)
        && in_keep(y, hy, dev_cap)
}

/// The devices an in-force rotation `r` drops: every device of its identity that an event of
/// `set` introduces, that `r` neither keeps nor is posted by, and whose introduction is not
/// after `r`. A rotation in keep doesn't drop what a sibling carrier in `set` introduces or
/// keeps.
pub fn dropped_by(
    r: &KeyEv,
    set: &[String],
    cx: &impl KeysCtx,
    p: &Protection,
    dev_cap: usize,
) -> Vec<String> {
    let mut keep: BTreeSet<String> = introduced(r).into_iter().collect();
    if p.records.get(&r.id).is_some_and(|at| at.head1.is_some()) {
        for id in set {
            let y = cx.ev(id);
            if same_head(r, y, cx, p, dev_cap) {
                keep.extend(introduced(y));
            }
        }
    }
    let mut out: BTreeSet<String> = BTreeSet::new();
    for id in set.iter().filter(|id| **id != r.id) {
        let x = cx.ev(id);
        if x.a != r.a || cx.in_past(&r.id, id) {
            continue;
        }
        out.extend(introduced(x).into_iter().filter(|v| !keep.contains(v)));
    }
    out.into_iter().collect()
}

/// A void device of identity `a`: some event of the set introduces it, and every one of its
/// introductions is in `cut`.
pub fn void_device(
    cut: &BTreeSet<String>,
    cx: &impl KeysCtx,
    ids: &[String],
    a: &str,
    dev: &str,
) -> bool {
    let mut intros = ids.iter().filter(|id| {
        let e = cx.ev(id);
        e.a == a && cx.intro(id) && introduced(e).iter().any(|d| d == dev)
    });
    let mut any = false;
    let all = intros.all(|id| {
        any = true;
        cut.contains(id)
    });
    any && all
}
