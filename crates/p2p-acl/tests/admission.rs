//! The access traces (`assets/p2p/acl.json`) through admission: each trace's events received in
//! the order the client received them, by a replica whose devices belong to the identity their
//! name starts with. Every verdict at receipt and at the end, every admission record, the
//! admission order and the final state must be the client's.

use std::rc::Rc;

use rchat_crypto::hash::sha256;
use rchat_p2p_acl::admit::AclReplica;
use rchat_p2p_acl::js::{self, Id};
use rchat_p2p_acl::limits::Agreed;
use rchat_p2p_acl::rules::{AclEv, rkey};
use rchat_p2p_acl::state::{State, Status};
use rchat_p2p_acl::summary::{SummarySource, build_summary, canonical_summary};
use rchat_p2p_proto::bytes::b64u;
use serde_json::{Value, json};

const TRACES: &str = include_str!("../../../assets/p2p/acl.json");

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

/// A device belongs to the identity its name starts with; a relayed record to its relayer.
fn test_binds(e: &AclEv) -> bool {
    let owner = e.dev.trim_end_matches(|c: char| c.is_ascii_digit());
    owner == e.relay.as_deref().unwrap_or(&e.a)
}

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

fn json_of(v: Option<&Value>) -> String {
    match v {
        None => "null".into(),
        Some(v) => serde_json::to_string(v).expect("json"),
    }
}

/// `stateOf` of the client's trace writer, as `JSON.stringify` writes it.
fn state_text(ix: &rchat_p2p_acl::reach::Ix, r: &State) -> String {
    let f = r.facts(ix).full();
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
                .map(|(k, v)| (format!("{k},{}", js::num(*v)), k.to_string(), js::num(*v)))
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
                    (format!("{k},{shown}"), k.to_string(), json_of(name))
                })
                .collect()
        ),
        json_of(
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
fn every_trace_is_admitted_as_the_client_did() {
    let file: Value = serde_json::from_str(TRACES).expect("acl.json");
    let lim: Agreed = serde_json::from_value(file["limits"].clone()).expect("limits");
    let traces = file["traces"].as_array().expect("traces");
    let mut events_seen = 0;
    for t in traces {
        let name = t["name"].as_str().expect("name");
        let mut rep = AclReplica::new(
            Box::new(|e: &AclEv, _b: Option<&_>, _s: Option<&_>| test_binds(e)),
            Some(lim),
            None,
        );
        let events: Vec<Rc<AclEv>> = t["events"]
            .as_array()
            .expect("events")
            .iter()
            .map(|v| Rc::new(event(v)))
            .collect();
        let mut memo = None;
        let gone = std::collections::HashMap::new();
        let mut received: Vec<String> = Vec::new();
        for e in &events {
            received.push(rep.receive(e.clone()).key());
            // The summary after each receipt, reusing the memo of the one before.
            let st = rep.state();
            let fe = rep.acl.evaluation(&rep.store);
            let fe = fe.borrow();
            let src = SummarySource {
                ix: &rep.acl.ix,
                unknown_rules: rep.unknown_rules,
                unknown_count: 0,
                gone: &gone,
                state: &st,
                fe: &fe,
                heads: Vec::new(),
                vouch_walk: 4096,
            };
            memo = build_summary(&src, memo.as_ref()).1;
        }
        assert_eq!(
            json!(received),
            t["received"],
            "{name}: verdicts at receipt"
        );
        let verdicts: Vec<String> = events
            .iter()
            .map(|e| rep.status.get(&e.id).map_or("none".into(), |v| v.key()))
            .collect();
        assert_eq!(
            json!(verdicts),
            t["verdicts"],
            "{name}: verdicts at the end"
        );
        assert_eq!(
            json!(rep.order.iter().map(|s| &**s).collect::<Vec<_>>()),
            t["order"],
            "{name}: admission order"
        );
        let records: Vec<Value> = events
            .iter()
            .filter(|e| rep.admitted(&e.id) && &*e.t != "genesis")
            .map(|e| {
                let r = rep.rec(&e.id);
                let pool: Option<Vec<String>> = r.pool.as_ref().map(sorted);
                json!({
                    "id": &*e.id,
                    "k": rkey(&r.k),
                    "cls": r.cls.name(),
                    "self": r.self_d,
                    "exempt": r.exempt,
                    "depth": r.depth,
                    "epoch": &*r.epoch,
                    "pool": pool,
                    "state": digest(&state_text(&rep.acl.ix, &r.local)),
                })
            })
            .collect();
        assert_eq!(
            Value::from(records),
            t["records"],
            "{name}: admission records"
        );
        let fin = rep.state();
        let got: Value = serde_json::from_str(&state_text(&rep.acl.ix, &fin)).expect("state json");
        assert_eq!(got, t["state"], "{name}: the final state");
        // The last incremental summary equals one built from scratch.
        let st = rep.state();
        let fe = rep.acl.evaluation(&rep.store);
        let fe = fe.borrow();
        let src = SummarySource {
            ix: &rep.acl.ix,
            unknown_rules: rep.unknown_rules,
            unknown_count: 0,
            gone: &gone,
            state: &st,
            fe: &fe,
            heads: Vec::new(),
            vouch_walk: 4096,
        };
        let (fresh, _) = build_summary(&src, None);
        let (again, _) = build_summary(&src, memo.as_ref());
        assert_eq!(
            canonical_summary(&again),
            canonical_summary(&fresh),
            "{name}: summary memo"
        );
        let f = st.facts(&rep.acl.ix).full();
        for m in &f.mem {
            assert_eq!(fresh["members"][&**m]["m"], "join", "{name}: member {m}");
        }
        events_seen += events.len();
    }
    assert_eq!(events_seen, 9234);
}
