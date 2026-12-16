//! The access traces (`assets/p2p/acl.json`) at the evaluator: each trace's admitted events with
//! the admission records the client made, indexed in admission order. Every admission state
//! St(e) = Eval(C(ap)) is worked out again and must give the state the client recorded; then the
//! final state, the same state from the events in reverse order, and the orphan rule's drops.

mod common;

use std::collections::HashMap;
use std::rc::Rc;

use rchat_crypto::hash::sha256;
use rchat_p2p_acl::cache::AclState;
use rchat_p2p_acl::equivocation::orphan_drops;
use rchat_p2p_acl::eval::evaluate;
use rchat_p2p_acl::eval_store::{StoredEval, digest_of, parse_stored_eval};
use rchat_p2p_acl::js::{self, Id};
use rchat_p2p_acl::limits::Agreed;
use rchat_p2p_acl::reach::{Ix, Set};
use rchat_p2p_acl::rules::{AclEv, Cls, Ctx, Rank, Rec, rkey, top};
use rchat_p2p_acl::state::{EvalResult, State, Status, empty_result};
use rchat_p2p_acl::storage::{self, Gone};
use rchat_p2p_proto::bytes::b64u;
use serde_json::Value;

const TRACES: &str = include_str!("../../../assets/p2p/acl.json");

struct Replica {
    lim: Agreed,
    evs: HashMap<Id, Rc<AclEv>>,
    recs: HashMap<Id, Rc<Rec>>,
}

impl Ctx for Replica {
    fn ev(&self, id: &str) -> Rc<AclEv> {
        self.evs[id].clone()
    }
    fn rec(&self, id: &str) -> Rc<Rec> {
        self.recs[id].clone()
    }
    fn lim(&self) -> &Agreed {
        &self.lim
    }
}

fn id_of(v: &Value) -> Id {
    js::id(v.as_str().expect("an id"))
}

fn event(v: &Value) -> AclEv {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(js::id);
    AclEv {
        id: s("id").expect("id"),
        t: s("t").expect("t"),
        a: s("a").expect("a"),
        relay: s("relay"),
        dev: s("dev").expect("dev"),
        seq: v["seq"].as_i64().expect("seq"),
        ap: v["ap"].as_array().expect("ap").iter().map(id_of).collect(),
        aprev: s("aprev"),
        iprev: s("iprev"),
        ts: v["ts"].as_i64().expect("ts"),
        c: Rc::new(v["c"].as_object().expect("content").clone()),
        ikh: s("ikh"),
    }
}

fn rank(k: &str) -> Rank {
    let (p, t) = k.split_once('/').expect("a rank key");
    let p = match p {
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        p => p.parse().expect("a rank position"),
    };
    Rank(p, js::id(t))
}

fn rec(v: &Value, local: EvalResult) -> Rec {
    Rec {
        k: rank(v["k"].as_str().expect("k")),
        cls: match v["cls"].as_str().expect("cls") {
            "G" => Cls::G,
            "D" => Cls::D,
            "R" => Cls::R,
            _ => Cls::A,
        },
        self_d: v["self"].as_bool().expect("self"),
        exempt: v["exempt"].as_bool().expect("exempt"),
        depth: v["depth"].as_i64().expect("depth"),
        epoch: id_of(&v["epoch"]),
        local: local.into(),
        pool: v["pool"].as_array().map(|l| l.iter().map(id_of).collect()),
    }
}

/// JavaScript's default sort of strings.
fn sorted<'a>(it: impl IntoIterator<Item = &'a Id>) -> Vec<String> {
    let mut l: Vec<String> = it.into_iter().map(|s| s.to_string()).collect();
    l.sort_by(|a, b| js::cmp(a, b));
    l
}

fn text(s: &str) -> String {
    serde_json::to_string(s).expect("a string")
}

fn strs(l: &[String]) -> String {
    format!(
        "[{}]",
        l.iter().map(|s| text(s)).collect::<Vec<_>>().join(",")
    )
}

/// Pairs sorted as JavaScript's default sort does: by their text `a,b`.
fn pairs(mut l: Vec<(String, String, String)>) -> String {
    l.sort_by(|a, b| js::cmp(&a.0, &b.0));
    format!(
        "[{}]",
        l.iter()
            .map(|(_, k, v)| format!("[{},{}]", text(k), v))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn sets(m: Vec<(Id, Vec<Id>)>) -> String {
    let mut l: Vec<(Id, Vec<String>)> = m
        .into_iter()
        .map(|(k, v)| (k, sorted(&v)))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    l.sort_by(|a, b| js::cmp(&a.0, &b.0));
    format!(
        "[{}]",
        l.iter()
            .map(|(k, v)| format!("[{},{}]", text(k), strs(v)))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn json(v: Option<&Value>) -> String {
    match v {
        None => "null".into(),
        Some(v) => serde_json::to_string(v).expect("json"),
    }
}

/// `stateOf` of the client's trace writer, as `JSON.stringify` writes it.
fn state_text(ix: &Ix, r: &State) -> String {
    let f = r.facts(ix).full();
    let num = |n: f64| js::num(n);
    let facts = format!(
        concat!(
            "{{\"mem\":{},\"ban\":{},\"invited\":{},\"pending\":{},\"roles\":{},\"pos\":{},",
            "\"bits\":{},\"holds\":{},\"devs\":{},\"revoked\":{},\"codes\":{},\"profile\":{},",
            "\"setting\":{},\"upgraded\":{}}}"
        ),
        strs(&sorted(&f.mem)),
        strs(&sorted(&f.ban)),
        strs(&sorted(f.invited.keys())),
        strs(&sorted(f.pending.keys())),
        strs(&sorted(&f.roles)),
        pairs(
            f.pos
                .iter()
                .map(|(k, v)| (format!("{k},{}", num(*v)), k.to_string(), num(*v)))
                .collect()
        ),
        pairs(
            f.bits
                .iter()
                .map(|(k, v)| (format!("{k},{v}"), k.to_string(), v.to_string()))
                .collect()
        ),
        sets(
            f.holds
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect()
        ),
        sets(
            f.devs
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect()
        ),
        strs(&sorted(&f.revoked)),
        strs(&sorted(f.codes.keys())),
        pairs(
            f.profile
                .iter()
                .map(|(k, c)| {
                    let name = c.get("name");
                    let shown = match name {
                        None | Some(Value::Null) => String::new(),
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => v.to_string(),
                    };
                    (format!("{k},{shown}"), k.to_string(), json(name))
                })
                .collect()
        ),
        json(
            f.setting
                .as_ref()
                .and_then(|s| s.get("name"))
                .filter(|v| !v.is_null())
        ),
        strs(&sorted(&f.upgraded)),
    );
    let cut = r.cuts(ix);
    format!(
        "{{\"facts\":{facts},\"x\":{},\"tail\":{},\"cut\":{},\"eff\":{}}}",
        strs(&sorted(r.all(ix, Status::X).iter())),
        strs(&sorted(r.all(ix, Status::Tail).iter())),
        pairs(
            cut.iter()
                .map(|(k, v)| (format!("{k},{}", rkey(v)), k.to_string(), text(&rkey(v))))
                .collect()
        ),
        strs(&sorted(r.all(ix, Status::Eff).iter())),
    )
}

fn digest(s: &str) -> String {
    b64u(&sha256(s.as_bytes()))
}

#[test]
fn every_trace_evaluates_as_the_client_did() {
    let file: Value = serde_json::from_str(TRACES).expect("acl.json");
    let lim: Agreed = serde_json::from_value(file["limits"].clone()).expect("limits");
    let traces = file["traces"].as_array().expect("traces");
    let mut checked = 0;
    for t in traces {
        let name = t["name"].as_str().expect("name");
        let mut rep = Replica {
            lim,
            evs: HashMap::new(),
            recs: HashMap::new(),
        };
        for v in t["events"].as_array().expect("events") {
            let e = event(v);
            rep.evs.insert(e.id.clone(), Rc::new(e));
        }
        let records: HashMap<String, &Value> = t["records"]
            .as_array()
            .expect("records")
            .iter()
            .map(|r| (r["id"].as_str().expect("id").to_string(), r))
            .collect();
        let order: Vec<Id> = t["order"]
            .as_array()
            .expect("order")
            .iter()
            .map(id_of)
            .collect();
        let mut st = AclState::new(&rep);
        for id in &order {
            let e = rep.ev(id);
            let r = match &*e.t {
                "genesis" => Rec {
                    k: top(),
                    cls: Cls::G,
                    self_d: false,
                    exempt: true,
                    depth: 0,
                    epoch: js::blank(),
                    local: empty_result().into(),
                    pool: None,
                },
                _ => {
                    let local = st.state_of(&e.ap, &rep);
                    let want = records[&**id];
                    let got = state_text(&st.ix, &local);
                    assert_eq!(
                        digest(&got),
                        want["state"].as_str().expect("state"),
                        "{name}: the admission state of {id}: {got}"
                    );
                    checked += 1;
                    rec(want, local)
                }
            };
            rep.recs.insert(id.clone(), Rc::new(r));
            st.append(id, &rep);
        }
        let fin = st.state(&rep);
        let got: Value = serde_json::from_str(&state_text(&st.ix, &fin)).expect("state json");
        assert_eq!(got, t["state"], "{name}: the final state");
        let rev: Vec<&str> = order.iter().rev().map(|s| &**s).collect();
        let (bix, batch) = evaluate(rev, &rep, &[]);
        let same = digest(&state_text(&bix, &batch)) == digest(&state_text(&st.ix, &fin));
        assert_eq!(
            same,
            t["batch_equal"].as_bool().expect("batch_equal"),
            "{name}: batch"
        );
        let mut bare: Set<Id> = Set::default();
        let forks = fin.forks().borrow().clone();
        let drops = orphan_drops(
            &order,
            &fin.all(&st.ix, Status::X),
            &forks,
            &rep,
            &[],
            Some(&mut bare),
        );
        let o = &t["orphans"];
        assert_eq!(
            Value::from(sorted(&drops)),
            o["drops"],
            "{name}: orphan drops"
        );
        assert_eq!(Value::from(sorted(&bare)), o["bare"], "{name}: bare drops");
        // Storage decides the same drops over the live evaluation, keeping the same headers.
        let fe = st.evaluation(&rep);
        let kept =
            storage::orphan_drops(&fe.borrow(), &st.ix, &|_| false, &|_| false, &Gone::new());
        let ids: Vec<Id> = kept.iter().map(|d| d.id.clone()).collect();
        let bare_ids: Vec<Id> = kept
            .iter()
            .filter(|d| !d.header)
            .map(|d| d.id.clone())
            .collect();
        assert_eq!(
            Value::from(sorted(&ids)),
            o["drops"],
            "{name}: storage drops"
        );
        assert_eq!(
            Value::from(sorted(&bare_ids)),
            o["bare"],
            "{name}: storage headers"
        );
        // The current state as stored, read back and adopted by a replica of the same events.
        let stored = StoredEval {
            room: "r".into(),
            imp: 1,
            digest: digest_of(&order, &[]),
            n: order.len(),
            ev: st.saved(&rep),
        };
        let back = parse_stored_eval(&stored.to_json(), "r", 1, order.len()).expect("stored");
        assert_eq!(back, stored, "{name}: the stored evaluation reads back");
        assert!(parse_stored_eval(&stored.to_json(), "r", 2, order.len()).is_none());
        let mut again = AclState::new(&rep);
        for id in &order {
            again.ix.add(id, &rep);
        }
        again.adopt(&back.ev, &rep);
        let adopted = again.state(&rep);
        assert_eq!(
            state_text(&again.ix, &adopted),
            state_text(&st.ix, &fin),
            "{name}: the adopted evaluation"
        );
        if !drops.is_empty() {
            let kept: Vec<&str> = order
                .iter()
                .filter(|x| !drops.contains(*x))
                .map(|s| &**s)
                .collect();
            let hdrs: Vec<Id> = drops
                .iter()
                .filter(|x| !bare.contains(*x))
                .cloned()
                .collect();
            let (kix, kst) = evaluate(kept, &rep, &hdrs);
            assert_eq!(
                Value::from(digest(&state_text(&kix, &kst))),
                o["state"],
                "{name}: the state without the drops"
            );
        }
    }
    assert!(checked > 3000, "{checked}");
}
