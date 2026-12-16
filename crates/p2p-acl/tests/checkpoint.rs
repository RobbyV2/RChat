//! Checkpoints over the access traces (`assets/p2p/checkpoint.json`, made by the client from
//! `assets/p2p/acl.json`): the signer's pass once every event is received, the summary it signs,
//! a joiner's restore from the form, a signed transfer, and what a joiner's checks make of it
//! when parts of it change.

mod replay;

use std::collections::HashMap;
use std::rc::Rc;

use rchat_p2p_acl::checkpoint::{
    CpRefusal, FormParts, check_transfer, conflicting, form_of, hdrs_digest, parse_transfer,
    restore_form, sign_checkpoint, sum_digest,
};
use rchat_p2p_acl::js::Id;
use rchat_p2p_acl::rules::AclEv;
use rchat_p2p_acl::summary::{SummarySource, build_summary, canonical_summary};
use rchat_p2p_proto::acl_content::RULES_VERSION;
use rchat_p2p_proto::bytes::from_b64u;
use rchat_p2p_proto::event2::identity_texts;
use rchat_p2p_proto::keys::KeyPair;
use replay::{digest, events, replica, state_text, traces};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/checkpoint.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("checkpoint.json")
}

fn sig_of(id: &str) -> String {
    format!("s.{id}")
}

fn ids(l: &[Id]) -> Value {
    l.iter().map(|s| &**s).collect::<Vec<_>>().into()
}

#[test]
fn every_trace_signs_and_restores_as_the_client_does() {
    let file = vectors();
    let (lim, traces) = traces();
    let forms = file["forms"].as_array().expect("forms");
    assert_eq!(forms.len(), traces.len());
    for (t, want) in traces.iter().zip(forms) {
        let name = t["name"].as_str().expect("name");
        assert_eq!(want["name"], t["name"]);
        let evs = events(t);
        let mut rep = replica(lim);
        for e in &evs {
            rep.receive(e.clone());
        }
        let form = form_of(&mut rep.acl, &rep.store, &sig_of);
        assert_eq!(ids(&form.frontier), want["frontier"], "{name}: frontier");
        assert_eq!(json!(form.count), want["count"], "{name}: count");
        assert_eq!(
            json!({
                "recs": form.digests.recs,
                "front": form.digests.front,
                "hdrs": form.digests.hdrs,
            }),
            want["digests"],
            "{name}: digests"
        );
        assert_eq!(json!(digest(&form.json())), want["form"], "{name}: form");

        let st = rep.state();
        let fe = rep.acl.evaluation(&rep.store);
        let gone = HashMap::new();
        let (sum, _) = build_summary(
            &SummarySource {
                ix: &rep.acl.ix,
                unknown_rules: rep.unknown_rules,
                unknown_count: 0,
                gone: &gone,
                state: &st,
                fe: &fe.borrow(),
                heads: Vec::new(),
                vouch_walk: 4096,
            },
            None,
        );
        assert_eq!(
            json!(sum_digest(&canonical_summary(&sum))),
            want["sum"],
            "{name}: summary"
        );

        let by_id: HashMap<Id, Rc<AclEv>> = evs.iter().map(|e| (e.id.clone(), e.clone())).collect();
        let order: Vec<Rc<AclEv>> = form.order.iter().map(|id| by_id[id].clone()).collect();
        let parts = FormParts {
            ids: &form.ids,
            recs: &form.recs,
            packed: &form.packed,
            front: &form.front,
        };
        let mut joiner = replica(lim);
        assert!(
            restore_form(&mut joiner, &order, &parts),
            "{name}: restores"
        );
        let states: Vec<String> = form
            .order
            .iter()
            .map(|id| {
                let r = joiner.rec(id);
                state_text(&joiner.acl.ix, r.local.get(&joiner.acl.ix))
            })
            .collect();
        assert_eq!(
            json!(digest(&format!("[{}]", states.join(",")))),
            want["restored"],
            "{name}: restored states"
        );
        let fin = joiner.state();
        assert_eq!(
            json!(digest(&state_text(&joiner.acl.ix, &fin))),
            want["adopted"],
            "{name}: adopted state"
        );
        let again = form_of(&mut joiner.acl, &joiner.store, &sig_of);
        assert_eq!(again, form, "{name}: the joiner's own pass");

        let mut short = replica(lim);
        assert!(
            !restore_form(&mut short, &order[1..], &parts),
            "{name}: an event missing"
        );
        assert!(short.order.is_empty(), "{name}: nothing restored");
        let mut late = order.clone();
        late.swap(0, order.len() - 1);
        assert!(
            order.len() < 2 || !restore_form(&mut replica(lim), &late, &parts),
            "{name}: an event before its parents"
        );
    }
}

/// The transfer with each change applied: the value at a path set, or removed without `to`.
fn apply(x: &Value, ops: &Value) -> Value {
    let mut out = x.clone();
    for op in ops.as_array().expect("ops") {
        let at = op["at"].as_array().expect("path");
        let (last, path) = at.split_last().expect("a path");
        let mut o = &mut out;
        for k in path {
            o = match k {
                Value::String(k) => &mut o[k.as_str()],
                k => &mut o[k.as_u64().expect("an index") as usize],
            };
        }
        match (op.get("to"), last) {
            (Some(to), Value::String(k)) => o[k.as_str()] = to.clone(),
            (Some(to), k) => o[k.as_u64().expect("an index") as usize] = to.clone(),
            (None, Value::String(k)) => {
                o.as_object_mut().expect("an object").remove(k);
            }
            (None, k) => {
                o.as_array_mut()
                    .expect("an array")
                    .remove(k.as_u64().expect("an index") as usize);
            }
        }
    }
    out
}

#[test]
fn a_joiner_checks_a_transfer_as_the_client_does() {
    let file = vectors();
    let v = &file["transfer"];
    let value = &v["value"];
    let t = parse_transfer(value).expect("the transfer parses");
    let back: Value = serde_json::from_str(&t.json()).expect("transfer json");
    assert_eq!(&back, value);

    let seed: [u8; 32] = from_b64u(v["seed"].as_str().expect("seed"))
        .expect("seed bytes")
        .try_into()
        .expect("32 bytes");
    let dk = KeyPair::from_seed(seed);
    assert_eq!(sign_checkpoint(t.cp.body.clone(), &dk, &dk, Some(2)), t.cp);

    let genesis = &value["events"][0];
    let owners = genesis["c"]["owners"].as_array().expect("owners");
    let srv = genesis["id"].as_str().expect("srv");
    let imp = v["impl"].as_i64().expect("impl");
    let rules = genesis["c"]["rules"].as_i64();
    for case in v["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let changed = apply(value, &case["ops"]);
        let parsed = parse_transfer(&changed);
        assert_eq!(json!(parsed.is_some()), case["parsed"], "{name}: parsed");
        let refused = parsed.and_then(|p| check_transfer(&p, owners, srv, imp, rules));
        assert_eq!(
            json!(refused.map(CpRefusal::as_str)),
            case["refused"],
            "{name}: refused"
        );
    }
}

#[test]
fn from_rules_6_the_owner_signs_with_the_hybrid_key_its_genesis_entry_names() {
    let file = vectors();
    let v = &file["transfer"];
    let t = parse_transfer(&v["value"]).expect("the transfer parses");
    let srv = &*t.cp.body.srv;
    let imp = t.cp.body.imp;
    let ik = KeyPair::from_seed([7; 32]);
    let dk = KeyPair::from_seed([8; 32]);
    let owners = [json!({ "ik": ik.id(), "ikd": identity_texts(&ik).1 })];
    let mut body = t.cp.body.clone();
    body.signer = ik.id().into();
    body.dev = dk.id().into();
    let rules = Some(RULES_VERSION);
    let signed = |body| {
        let mut x = t.clone();
        x.cp = sign_checkpoint(body, &ik, &dk, rules);
        x
    };
    let ok = signed(body.clone());
    assert!(ok.cp.isig.is_some() && ok.cp.ikh.is_some());
    assert_eq!(check_transfer(&ok, &owners, srv, imp, rules), None);
    assert_eq!(check_transfer(&ok, &owners, srv, imp, Some(2)), None);

    let mut bare = ok.clone();
    bare.cp.isig = None;
    assert_eq!(
        check_transfer(&bare, &owners, srv, imp, rules),
        Some(CpRefusal::Sig)
    );
    let other = KeyPair::from_seed([9; 32]);
    let pinned_other = json!({ "ik": ik.id(), "ikd": identity_texts(&other).1 });
    assert_eq!(
        check_transfer(&ok, &[pinned_other], srv, imp, rules),
        Some(CpRefusal::Sig)
    );
    let mut forged = ok.clone();
    forged.cp.ikh = Some(identity_texts(&other).0);
    assert_eq!(
        check_transfer(&forged, &owners, srv, imp, rules),
        Some(CpRefusal::Sig)
    );

    let mut held = body.clone();
    held.hdrs = hdrs_digest(&["x".into()]);
    assert_eq!(
        check_transfer(&signed(held), &owners, srv, imp, rules),
        Some(CpRefusal::Headers)
    );

    let mut more = body.clone();
    more.sum = "another".into();
    let more = sign_checkpoint(more, &ik, &dk, rules);
    assert!(conflicting(&ok.cp, &more));
    assert!(!conflicting(&ok.cp, &ok.cp));
    let mut elsewhere = more.clone();
    elsewhere.body.srv = "g1".into();
    assert!(!conflicting(&ok.cp, &elsewhere));
}
