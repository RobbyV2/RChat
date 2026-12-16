//! The protection state of server identities against `assets/p2p/protection.json`: worlds of
//! the reference model with real keys and records, and what the TypeScript client read from
//! each.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{list, text};
use rchat_p2p_proto::chain::record_id;
use rchat_p2p_proto::protection::{
    KeyEv, KeysCtx, Protection, Why, dropped_by, protection, void_device,
};
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/protection.json");

struct World {
    events: BTreeMap<String, KeyEv>,
    past: BTreeMap<String, BTreeSet<String>>,
    intro: BTreeSet<String>,
}

impl KeysCtx for World {
    fn ev(&self, id: &str) -> &KeyEv {
        &self.events[id]
    }

    fn in_past(&self, x: &str, y: &str) -> bool {
        self.past.get(y).is_some_and(|past| past.contains(x))
    }

    fn intro(&self, id: &str) -> bool {
        self.intro.contains(id)
    }
}

/// An event's content with every `{"$": n}` replaced by record `n` of the pool.
fn unpooled(x: &Value, pool: &[Value]) -> Value {
    match x {
        Value::Array(items) => items.iter().map(|item| unpooled(item, pool)).collect(),
        Value::Object(fields) => match (fields.len(), fields.get("$").and_then(Value::as_u64)) {
            (1, Some(n)) => pool[n as usize].clone(),
            _ => Value::Object(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), unpooled(v, pool)))
                    .collect(),
            ),
        },
        other => other.clone(),
    }
}

fn strings(x: &Value) -> Vec<String> {
    list(x).iter().map(|s| text(s).to_string()).collect()
}

fn shown(p: &Protection) -> Value {
    let ids: Map<String, Value> = p
        .ids
        .iter()
        .map(|(ik, k)| {
            let why = k.why.map(|w| match w {
                Why::Cr => "cr",
                Why::Ik => "ik",
            });
            let chain: Vec<Option<String>> = k.chain.iter().map(record_id).collect();
            let state = json!({
                "st": k.st.name(), "why": why, "rec": k.rec, "prim": k.prim, "crs": k.crs,
                "cr": k.cr.as_ref().and_then(record_id), "chain": chain, "heads": k.heads,
            });
            (ik.clone(), state)
        })
        .collect();
    let records: Map<String, Value> = p
        .records
        .iter()
        .map(|(key, r)| {
            let head1 = r
                .head1
                .as_ref()
                .map(|h| json!({ "d": h.d, "keep": h.keep }));
            (
                key.clone(),
                json!({ "by": r.by, "head": r.head, "rk": r.rk, "head1": head1 }),
            )
        })
        .collect();
    json!({
        "ids": ids, "records": records, "inert": p.inert, "lineage": p.lineage,
        "frozen": p.frozen, "rival_carriers": p.rival_carriers,
        "inert_upgrades": p.inert_upgrades,
    })
}

#[test]
fn every_world_reads_as_the_client_reads_it() {
    let v: Value = serde_json::from_str(VECTORS).expect("vectors");
    let pool = list(&v["pool"]);
    let dev_cap = v["dev_cap"].as_u64().expect("a cap") as usize;
    let worlds = list(&v["worlds"]);
    assert!(worlds.len() >= 60);
    let mut states: BTreeSet<&str> = BTreeSet::new();
    for w in worlds {
        let name = text(&w["name"]);
        let mut ids: Vec<String> = Vec::new();
        let mut events = BTreeMap::new();
        for e in list(&w["events"]) {
            let id = text(&e["id"]).to_string();
            let Value::Object(c) = unpooled(&e["c"], pool) else {
                panic!("{name}: content of {id}")
            };
            ids.push(id.clone());
            events.insert(
                id.clone(),
                KeyEv {
                    id,
                    t: text(&e["t"]).to_string(),
                    a: text(&e["a"]).to_string(),
                    dev: text(&e["dev"]).to_string(),
                    c,
                },
            );
        }
        let past = w["past"]
            .as_object()
            .expect("pasts")
            .iter()
            .map(|(id, past)| (id.clone(), strings(past).into_iter().collect()))
            .collect();
        let world = World {
            events,
            past,
            intro: strings(&w["intro"]).into_iter().collect(),
        };
        let p = protection(&ids, &world, &[]);
        assert_eq!(shown(&p), w["protection"], "{name}");
        states.extend(p.ids.values().map(|k| k.st.name()));

        let cut: BTreeSet<String> = strings(&w["cut"]).into_iter().collect();
        let rest: Vec<String> = ids
            .iter()
            .filter(|id| !cut.contains(*id))
            .cloned()
            .collect();
        for (rotation, want) in w["dropped"].as_object().expect("dropped") {
            let got = dropped_by(world.ev(rotation), &rest, &world, &p, dev_cap);
            assert_eq!(json!(got), *want, "{name}: {rotation}");
        }
        for case in list(&w["void"]) {
            let got = void_device(&cut, &world, &ids, text(&case["a"]), text(&case["dev"]));
            assert_eq!(json!(got), case["void"], "{name}: {case}");
        }
    }
    assert_eq!(
        states.into_iter().collect::<Vec<_>>(),
        ["frozen", "protected", "void"]
    );
}

#[test]
fn a_server_of_other_rules_has_no_protection_state() {
    let genesis = KeyEv {
        id: "g".into(),
        t: "genesis".into(),
        a: "a".into(),
        dev: "d".into(),
        c: json!({ "rules": 6, "owners": [{ "ik": "a" }] })
            .as_object()
            .cloned()
            .expect("an object"),
    };
    let world = World {
        events: BTreeMap::from([("g".to_string(), genesis)]),
        past: BTreeMap::new(),
        intro: BTreeSet::new(),
    };
    assert_eq!(
        protection(&["g".to_string()], &world, &[]),
        Protection::default()
    );
}
