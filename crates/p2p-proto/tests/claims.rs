//! What a contact holds about an identity, against `assets/p2p/claims.json`: the TypeScript
//! client's traces of messages in seeded orders, with what the contact shows and the digest of
//! what it stores after every step.

mod common;

use common::{flag, list, text};
use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::b64u;
use rchat_p2p_proto::canonical::canonical;
use rchat_p2p_proto::chain::{self, record_id};
use rchat_p2p_proto::claims::{
    self, CLAIMS_MAX, ClaimLimits, ClaimMsg, ClaimRef, ContactClaims, HELD_MS, HELD_RECORDS,
    Restore, Src, Warning, token_ok,
};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/claims.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("vectors")
}

fn limits(v: &Value) -> ClaimLimits {
    let of = |name: &str| v[name].as_u64().expect("a limit") as usize;
    ClaimLimits {
        certs2_kept: of("certs2Kept"),
        revs2_kept: of("revs2Kept"),
        profiles2_kept: of("profiles2Kept"),
        badges_held: of("badgesHeld"),
        stored_records: of("storedRecords"),
        stored_v1: of("storedV1"),
    }
}

fn digest(c: &ContactClaims) -> String {
    b64u(&sha256(
        canonical(&c.to_value()).expect("canonical").as_bytes(),
    ))
}

fn ids<'a>(records: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    let mut out: Vec<String> = records.into_iter().filter_map(record_id).collect();
    out.sort();
    out
}

fn view(c: &ContactClaims) -> Value {
    let chain = c.chain();
    let held = c.held();
    let mut shown: Vec<Value> = c
        .pending()
        .iter()
        .map(|cr| json!({ "kind": "cr", "id": record_id(cr) }))
        .collect();
    shown.extend(c.moves().iter().map(|m| {
        json!({
            "kind": "succ", "new": m.new, "v": m.v, "direct": m.direct, "legacy": m.legacy,
            "accepted": m.accepted, "verified": m.verified, "dead": m.dead == Some(true),
            "head": m.head,
        })
    }));
    json!({
        "st": c.state().name(),
        "proof": c.proof(),
        "warning": c.warning().map(Warning::code),
        "warnings": c.warnings("Vera"),
        "heads": chain.as_ref().map(|c| c.heads()),
        "frozen": chain.as_ref().map(|c| c.frozen()),
        "recs": ids(c.records()),
        "trusted": c.trusted(),
        "name": c.name(Some("card name")),
        "half": c.half(),
        "claims": shown,
        "held": { "succ": held.succ.len(), "recs": ids(&held.recs), "badges": held.badges.len() },
        "badge": c.badge(),
        "digest": digest(c),
    })
}

fn claim_ref(r: &Value) -> ClaimRef {
    match text(&r["kind"]) {
        "cr" => ClaimRef::Cr(text(&r["id"]).to_string()),
        _ => ClaimRef::Succ(text(&r["new"]).to_string()),
    }
}

#[test]
fn every_trace_shows_and_stores_what_the_client_does() {
    let v = vectors();
    let ik = text(&v["ik"]);
    let pool = v["pool"].as_object().expect("the pool");
    let msg = |name: &Value| ClaimMsg::read(&pool[text(name)]).expect("a known kind");
    let refs: Vec<ClaimRef> = list(&v["refs"]).iter().map(claim_ref).collect();
    let (wide, small) = (
        limits(&v["limits"]["default"]),
        limits(&v["limits"]["small"]),
    );
    assert_eq!(wide, ClaimLimits::default());
    let traces = list(&v["traces"]);
    assert!(traces.len() >= 90);
    for trace in traces {
        let seed = &trace["seed"];
        let lim = match flag(&trace["small_limits"]) {
            true => small,
            false => wide,
        };
        let src = Src::read(text(&trace["src"])).expect("a source");
        let first: Vec<ClaimMsg> = list(&trace["first"]).iter().map(msg).collect();
        let mut c = ContactClaims::new(ik, src, &first, common::AT + 1000, lim);
        assert_eq!(view(&c), trace["start"], "seed {seed} at the start");
        for (n, entry) in list(&trace["steps"]).iter().enumerate() {
            let step = &entry["step"];
            let at = |name: &str| &refs[step[name].as_u64().expect("a claim") as usize];
            let did = if let Some(name) = step.get("receive") {
                let from = Src::read(text(&step["src"])).expect("a source");
                c.receive(&msg(name), from, step["now"].as_i64().expect("a time"));
                None
            } else if step.get("accept").is_some() {
                Some(c.accept(at("accept")))
            } else if step.get("verify").is_some() {
                Some(c.verify(at("verify")))
            } else if step.get("undo").is_some() {
                Some(c.undo(at("undo")))
            } else {
                let read = ContactClaims::parse(&c.to_value(), lim);
                let ok = read.is_some();
                c = read.unwrap_or(c);
                Some(ok)
            };
            assert_eq!(json!(did), entry["did"], "seed {seed} step {n} {step}");
            assert_eq!(view(&c), entry["view"], "seed {seed} step {n} {step}");
        }
        if !trace["stored"].is_null() {
            assert_eq!(c.to_value(), trace["stored"], "seed {seed}");
        }
        let reread = ContactClaims::parse(&c.to_value(), lim)
            .as_ref()
            .map(digest);
        assert_eq!(json!(reread), trace["reread"], "seed {seed}");
    }
}

#[test]
fn bounds_and_texts_are_the_clients() {
    let v = vectors();
    assert_eq!(json!(CLAIMS_MAX), v["limits"]["claims_max"]);
    assert_eq!(json!(HELD_MS), v["limits"]["held_ms"]);
    assert_eq!(json!(HELD_RECORDS), v["limits"]["held_records"]);
    assert_eq!(claims::MANY_RECORDS, text(&v["texts"]["many_records"]));
    assert_eq!(claims::MANY_MOVES, text(&v["texts"]["many_moves"]));
    assert_eq!(claims::SCAN, text(&v["texts"]["scan"]));
    let all = [
        Warning::Impersonation,
        Warning::IkHot,
        Warning::Phrase,
        Warning::MoveDead,
    ];
    for (warning, case) in all.into_iter().zip(list(&v["texts"]["warnings"])) {
        assert_eq!(warning.code(), text(&case["code"]));
        assert_eq!(warning.text("Vera"), text(&case["text"]));
    }
}

#[test]
fn badge_tokens_are_taken_held_or_ignored_as_the_client_does() {
    let v = vectors();
    let pool = &v["pool"];
    let cr = &pool["cr"]["cr"];
    let at_creation = chain::read(cr, []).unwrap();
    let two = [&pool["rec 1"]["rec"], &pool["rec 2, a reset"]["rec"]];
    let at_record_2 = chain::read(cr, two).unwrap();
    for case in list(&v["tokens"]) {
        let name = text(&case["name"]);
        let token = &pool[name]["token"];
        assert_eq!(token_ok(token, None).name(), text(&case["none"]), "{name}");
        assert_eq!(
            token_ok(token, Some(&at_creation)).name(),
            text(&case["at_creation"]),
            "{name}"
        );
        assert_eq!(
            token_ok(token, Some(&at_record_2)).name(),
            text(&case["at_record_2"]),
            "{name}"
        );
    }
    for case in list(&v["server_moves"]) {
        assert_eq!(
            json!(claims::server_succ_claims(list(&case["writes"]))),
            case["moves"]
        );
    }
}

#[test]
fn a_phrase_restores_what_the_client_says() {
    let v = vectors();
    let pool = &v["pool"];
    let named = |x: &Value, field: &str| match x.as_str() {
        Some(name) => pool[name][field].clone(),
        None => x.clone(),
    };
    for case in list(&v["restore"]) {
        let name = text(&case["name"]);
        let crs: Vec<Value> = list(&case["crs"]).iter().map(|x| named(x, "cr")).collect();
        let recs: Vec<Value> = list(&case["recs"])
            .iter()
            .map(|x| named(x, "rec"))
            .collect();
        let ids: Vec<&str> = list(&case["ids"]).iter().map(text).collect();
        let out = match claims::rank_restore(text(&case["rk"]), &ids, &crs, &recs) {
            Restore::Record {
                ik,
                cr: _,
                chain,
                head,
            } => {
                let chain: Vec<Option<String>> = chain.iter().map(record_id).collect();
                json!({ "kind": "record", "ik": ik, "head": head, "chain": chain })
            }
            Restore::MoveAtCap => json!({ "kind": "move", "why": "at-cap" }),
            Restore::MoveFrozen { ik, head } => {
                json!({ "kind": "move", "why": "frozen", "ik": ik, "head": head })
            }
            Restore::Fetch => json!({ "kind": "fetch" }),
            Restore::NoId => json!({ "kind": "none", "why": "no-id" }),
            Restore::NoRecord => json!({ "kind": "none", "why": "no-record" }),
        };
        assert_eq!(out, case["out"], "{name}");
    }
}
