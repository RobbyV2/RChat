//! The access traces (`assets/p2p/acl.json`) through admission: each trace's events received in
//! the order the client received them, by a replica whose devices belong to the identity their
//! name starts with. Every verdict at receipt and at the end, every admission record, the
//! admission order and the final state must be the client's.

mod replay;

use rchat_p2p_acl::rules::rkey;
use rchat_p2p_acl::summary::{SummarySource, build_summary, canonical_summary};
use replay::{digest, events, replica, sorted, state_text, traces};
use serde_json::{Value, json};

#[test]
fn every_trace_is_admitted_as_the_client_did() {
    let (lim, traces) = traces();
    let mut events_seen = 0;
    for t in &traces {
        let name = t["name"].as_str().expect("name");
        let mut rep = replica(lim);
        let events = events(t);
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
                    "state": digest(&state_text(&rep.acl.ix, r.local.get(&rep.acl.ix))),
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
