//! Content visibility over the universes of `assets/p2p/visibility.json` (made by the client):
//! random content on the access traces of `assets/p2p/acl.json`, and a server with channels,
//! roles, slow mode, timeouts and feature switches. Every answer of the view about each event,
//! device and identity must be the client's, and a view kept up to date as content comes and
//! goes must answer as one built afresh.

mod replay;

use std::rc::Rc;

use rchat_p2p_acl::admit::AclReplica;
use rchat_p2p_acl::js::{self, Id};
use rchat_p2p_acl::limits::Agreed;
use rchat_p2p_acl::rules::AclEv;
use rchat_p2p_acl::visibility::{ContentEv, ContentView, Vis};
use replay::{event, events, replica, traces};
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/visibility.json");

fn content(v: &Value) -> ContentEv {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(js::id);
    ContentEv {
        id: s("id").expect("id"),
        t: s("t").expect("t"),
        a: s("a").expect("a"),
        dev: s("dev").expect("dev"),
        seq: v["seq"].as_i64().expect("seq"),
        ap: v["ap"]
            .as_array()
            .expect("ap")
            .iter()
            .map(|p| js::id(p.as_str().expect("a parent")))
            .collect(),
        cprev: s("cprev"),
        prev: None,
        copy: None,
        follow_edit: None,
        ts: v["ts"].as_i64().expect("ts"),
        c: v.get("c").and_then(Value::as_object).cloned(),
        ikh: s("ikh"),
        parts: None,
    }
}

/// Fields that are null, false or empty lists are left out, as the client writes them.
fn compact(v: Value) -> Value {
    let Value::Object(o) = v else {
        return v;
    };
    Value::Object(
        o.into_iter()
            .filter(|(_, x)| {
                !matches!(x, Value::Null | Value::Bool(false))
                    && !x.as_array().is_some_and(Vec::is_empty)
            })
            .collect::<Map<String, Value>>(),
    )
}

fn id_of(m: Option<Rc<ContentEv>>) -> Value {
    m.map_or(Value::Null, |m| json!(&*m.id))
}

fn ids(l: &[Rc<ContentEv>]) -> Value {
    l.iter().map(|m| &*m.id).collect::<Vec<_>>().into()
}

fn answers(v: &Vis, held: &[Rc<ContentEv>], who: &[String]) -> Value {
    let events: Vec<Value> = held
        .iter()
        .map(|m| {
            let [body, alts, cards] = v.edits_of(m);
            let hist: String = who
                .iter()
                .map(|x| if v.in_history(m, x) { '1' } else { '0' })
                .collect();
            compact(json!({
                "id": &*m.id,
                "hidden": v.hidden(m).map(|h| h.json()),
                "drop": v.drop_kind(m),
                "may": v.may_hide(m),
                "self": v.self_redacted(m),
                "red": id_of(v.redacted_by(m)),
                "pin": id_of(v.pin_of(m)),
                "reacts": ids(&v.reactions(m)),
                "edits": [id_of(body), id_of(alts), id_of(cards)],
                "hist": hist,
                "everyone": v.mentions_everyone(m),
                "preview": v.preview_choice(m).map(|p| p.json()),
                "cards": v.removed_cards(m),
                "polls": v.poll_effects(m).iter().map(|p| &**p).collect::<Vec<_>>(),
                "purged": ids(&v.purged_by(m)),
                "publication": v.publication(m).map(|p| p.json()),
                "groups": v.group_rights(m).map(|g| g.json()),
                "guest": v.guest_of(m),
            }))
        })
        .collect();
    let mut devs: Vec<&str> = held.iter().map(|m| &*m.dev).collect();
    devs.sort_by(|a, b| js::cmp(a, b));
    devs.dedup();
    let devices: Vec<Value> = devs
        .iter()
        .map(|d| {
            let fork = v.fork_point(d);
            let mut pair: Vec<String> = v.fc_pair(d).iter().map(|x| x.to_string()).collect();
            pair.sort_by(|a, b| js::cmp(a, b));
            compact(json!({
                "dev": d,
                "fork": if fork.is_finite() { json!(fork as i64) } else { Value::Null },
                "evidence": v.evidence(d, false).map(|e| e.json()),
                "signed": v.evidence(d, true).map(|e| e.json()),
                "pair": pair,
            }))
        })
        .collect();
    let identities: Vec<Value> = who
        .iter()
        .map(|x| {
            compact(json!({
                "id": x,
                "wiped": v.wiped_by(x, None),
                "last": v.last_in(x, "c0"),
            }))
        })
        .collect();
    json!({ "events": events, "devices": devices, "identities": identities })
}

fn first_difference(got: &Value, want: &Value) -> String {
    for part in ["events", "devices", "identities"] {
        let (g, w) = (got[part].as_array(), want[part].as_array());
        let (Some(g), Some(w)) = (g, w) else {
            continue;
        };
        if g.len() != w.len() {
            return format!("{part}: {} answers, the client has {}", g.len(), w.len());
        }
        for (a, b) in g.iter().zip(w) {
            if a != b {
                return format!("{part}: got {a}\n  want {b}");
            }
        }
    }
    String::new()
}

fn replica_of(lim: Agreed, acl: &[Rc<AclEv>]) -> AclReplica {
    let mut rep = replica(lim);
    for e in acl {
        rep.receive(e.clone());
    }
    rep
}

#[test]
fn every_universe_shows_as_the_client_shows_it() {
    let file: Value = serde_json::from_str(VECTORS).expect("visibility.json");
    let (lim, traces) = traces();
    let universes = file["universes"].as_array().expect("universes");
    assert!(universes.len() > 100);
    let mut held_total = 0;
    for u in universes {
        let name = u["name"].as_str().expect("name");
        let acl: Vec<Rc<AclEv>> = match u.get("acl") {
            Some(l) => l
                .as_array()
                .expect("acl")
                .iter()
                .map(|e| Rc::new(event(e)))
                .collect(),
            None => {
                let t = traces
                    .iter()
                    .find(|t| t["name"] == u["name"])
                    .expect("the trace");
                events(t)
            }
        };
        let rep = replica_of(lim, &acl);
        let held: Vec<Rc<ContentEv>> = u["content"]
            .as_array()
            .expect("content")
            .iter()
            .map(|m| Rc::new(content(m)))
            .collect();
        let who: Vec<String> = u["ids"]
            .as_array()
            .expect("ids")
            .iter()
            .map(|x| x.as_str().expect("an id").to_string())
            .collect();
        let view = ContentView::new(&rep.acl, &rep.store, held.iter().cloned());
        let got = answers(&view.at(&rep.acl, &rep.store), &held, &who);
        let want = json!({
            "events": u["events"],
            "devices": u["devices"],
            "identities": u["identities"],
        });
        assert!(got == want, "{name}: {}", first_difference(&got, &want));

        // Built from 70%, given the rest, every tenth taken out: as a fresh view of what is kept.
        let cut = held.len() * 7 / 10;
        let mut inc = ContentView::new(&rep.acl, &rep.store, held[..cut].iter().cloned());
        for m in &held[cut..] {
            inc.add(&rep.acl, &rep.store, m.clone());
        }
        let gone: Vec<Id> = held
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 10 == 3)
            .map(|(_, m)| m.id.clone())
            .collect();
        inc.remove(gone.iter().map(|x| &**x));
        let kept: Vec<Rc<ContentEv>> = held
            .iter()
            .filter(|m| !gone.contains(&m.id))
            .cloned()
            .collect();
        let fresh = ContentView::new(&rep.acl, &rep.store, kept.iter().cloned());
        let a = answers(&inc.at(&rep.acl, &rep.store), &kept, &who);
        let b = answers(&fresh.at(&rep.acl, &rep.store), &kept, &who);
        assert!(
            a == b,
            "{name} kept up to date: {}",
            first_difference(&a, &b)
        );
        held_total += held.len();
    }
    assert_eq!(held_total, 3132);
}
