//! The session handshake against `assets/p2p/handshake.json`, which the TypeScript client wrote
//! with every random draw listed: each message of both versions, the keys each side derives and
//! what each side refuses.

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;

use common::{b64, list, text};
use rchat_p2p_proto::bytes::b64u;
use rchat_p2p_proto::handshake::{Established, Initiator, Me, Purpose, Responder};
use rchat_p2p_proto::keys::KeyPair;
use rchat_p2p_proto::rng::Rng;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/handshake.json");

/// Gives back the draws a run of the client made, in order.
struct Replay(RefCell<VecDeque<Vec<u8>>>);

impl Replay {
    fn of(draws: &Value) -> Replay {
        Replay(RefCell::new(list(draws).iter().map(b64).collect()))
    }
}

impl Rng for Replay {
    fn fill(&self, out: &mut [u8]) {
        let next = self
            .0
            .borrow_mut()
            .pop_front()
            .expect("a draw the client made");
        assert_eq!(next.len(), out.len(), "a draw of the client's size");
        out.copy_from_slice(&next);
    }
}

fn me(side: &Value) -> Me {
    let hybrid = match &side["hybrid"] {
        Value::Null => None,
        h => Some((b64(&h["up"]), h["hcert"].clone())),
    };
    Me {
        dk: KeyPair::from_seed(b64(&side["dk"]).try_into().expect("a seed")),
        cert: side["cert"].clone(),
        peer: text(&side["peer"]).to_string(),
        hybrid,
    }
}

fn purpose(v: &Value) -> Purpose {
    match text(v) {
        "rekey" => Purpose::Rekey,
        _ => Purpose::Peer,
    }
}

fn keys(e: &Established) -> Value {
    json!({
        "version": e.version,
        "remote": { "ik": e.remote.ik, "dk": e.remote.dk, "hk": e.remote.hk },
        "send": b64u(&e.keys.send), "recv": b64u(&e.keys.recv),
        "bulk_send": b64u(&e.keys.bulk_send), "bulk_recv": b64u(&e.keys.bulk_recv),
    })
}

fn refused(by: &str, at: &str, error: &str) -> Value {
    json!({ "by": by, "at": at, "error": error })
}

#[test]
fn every_handshake_runs_as_the_client_ran_it() {
    let v: Value = serde_json::from_str(VECTORS).expect("vectors");
    for case in list(&v["cases"]) {
        let name = text(&case["name"]);
        let takes: Vec<u8> = list(&case["takes"])
            .iter()
            .map(|t| t.as_u64().unwrap() as u8)
            .collect();
        let offer = case["offer"].as_u64().unwrap() as u8;
        let init_rng = Replay::of(&case["draws_initiator"]);
        let mut init = Initiator::new(
            me(&case["initiator"]),
            text(&case["dialed"]),
            purpose(&case["purpose"]),
            offer,
            &init_rng,
        );
        let resp_rng = Replay::of(&case["draws_responder"]);
        let mut resp = Responder::new(
            me(&case["responder"]),
            text(&case["from"]),
            purpose(&case["expects"]),
            &takes,
            &resp_rng,
        );
        let ours = init.h1();
        assert_eq!(json!(init.version), case["version"], "{name}");
        let h1 = b64(&case["h1"]);
        if ours != h1 && name.contains("does not know") {
            init.agree_h1(h1.clone());
        }
        let h2 = match resp.h1(&h1, &resp_rng) {
            Ok(h2) => h2,
            Err(e) => {
                assert_eq!(
                    refused("responder", "h1", e.text()),
                    case["refused"],
                    "{name}"
                );
                continue;
            }
        };
        let sent = b64(&case["h2"]);
        let changed = h2 != sent;
        let at_initiator = init.h2(&sent);
        let (est, h3) = match at_initiator {
            Ok(r) => r,
            Err(e) => {
                assert_eq!(
                    refused("initiator", "h2", e.text()),
                    case["refused"],
                    "{name}"
                );
                continue;
            }
        };
        assert!(
            !changed || name.contains("on its way"),
            "{name}: the second message"
        );
        assert_eq!(keys(&est), case["initiator_keys"], "{name}");
        let sent = b64(&case["h3"]);
        assert!(
            h3 == sent || case.get("refused").is_some(),
            "{name}: the third message"
        );
        match resp.h3(&sent) {
            Ok(est) => assert_eq!(keys(&est), case["responder_keys"], "{name}"),
            Err(e) => assert_eq!(
                refused("responder", "h3", e.text()),
                case["refused"],
                "{name}"
            ),
        }
    }
}
