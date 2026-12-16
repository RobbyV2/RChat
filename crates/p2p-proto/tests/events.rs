//! Signed events of both formats against `assets/p2p/events.json`, and their content against
//! `assets/p2p/content.json`, which the TypeScript client wrote.

mod common;

use common::{b64, flag, list, text, unhex};
use rchat_p2p_proto::acl_content::RULES_VERSION;
use rchat_p2p_proto::bytes::{b64u, hex};
use rchat_p2p_proto::content::{self, is_attachment, is_call_id, is_event_id, is_type_name};
use rchat_p2p_proto::event1::{self, RoomAuth};
use rchat_p2p_proto::event2::{self, Job};
use rchat_p2p_proto::keys::{key_bytes, verify};
use serde_json::{Value, json};

const EVENTS: &str = include_str!("../../../assets/p2p/events.json");
const CONTENT: &str = include_str!("../../../assets/p2p/content.json");

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).expect("vectors")
}

fn strings(v: &Value) -> Vec<String> {
    list(v).iter().map(|s| text(s).to_string()).collect()
}

fn refused(why: &str, raw: &Value, claimed: fn(&Value) -> Option<String>) -> Value {
    event1::refused_for(why, claimed(raw).as_deref())
}

#[test]
fn format_1_events_check_as_the_client_checks_them() {
    let v = parsed(EVENTS);
    let v1 = &v["v1"];
    let members = strings(&v1["members"]);
    let empty: Vec<Value> = Vec::new();
    let auth_for = |raw: &Value, members: Option<&[String]>| {
        let devices = event1::sender_of(raw).map(|s| &v1["devices"][s]);
        let known = devices.is_some_and(Value::is_object);
        let pick = |k: &str| {
            devices
                .and_then(|d| d[k].as_array())
                .unwrap_or(&empty)
                .clone()
        };
        (
            known,
            pick("certs"),
            pick("revocations"),
            members.map(<[String]>::to_vec),
        )
    };
    let check = |raw: &Value, members: Option<&[String]>| {
        let (known, certs, revocations, members) = auth_for(raw, members);
        let auth = RoomAuth {
            room: text(&v1["room"]),
            members: members.as_deref(),
            certs: &certs,
            revocations: &revocations,
            known,
        };
        match event1::validate(raw, &auth) {
            Ok(c) => json!({ "ok": true, "id": c.id, "revoked": c.revoked }),
            Err(why) => json!({
                "ok": false, "why": why.name(),
                "refused": refused(why.name(), raw, event1::claimed_id),
            }),
        }
    };
    for b in list(&v1["built"]) {
        let ev = &b["wire"]["ev"];
        assert_eq!(event1::event_id(ev).as_deref(), b["id"].as_str());
        let input = [
            event1::TAG_EVENT.as_bytes(),
            rchat_p2p_proto::canonical::canonical(ev)
                .unwrap()
                .as_bytes(),
        ]
        .concat();
        assert_eq!(hex(&input), text(&b["id_input"]));
        let kind = text(&ev["type"]);
        assert_eq!(json!(event1::target_of(kind, &b["wire"]["c"])), b["target"]);
    }
    for case in list(&v1["cases"]) {
        let (name, raw) = (text(&case["name"]), &case["raw"]);
        assert_eq!(json!(event1::claimed_id(raw)), case["claimed"], "{name}");
        assert_eq!(
            raw.get("ev").is_some_and(event1::newer_event),
            flag(&case["newer"]),
            "{name}"
        );
        assert_eq!(check(raw, Some(&members)), case["result"], "{name}");
        assert_eq!(check(raw, None), case["open"], "{name}");
    }
    let wires: Vec<(&str, &Value)> = list(&v1["built"])
        .iter()
        .map(|b| (text(&b["id"]), &b["wire"]))
        .collect();
    let wire = |id: &str| wires.iter().find(|(x, _)| *x == id).unwrap().1;
    for t in list(&v1["targets"]) {
        let ok =
            event1::authorize_target(&wire(text(&t["ev"]))["ev"], Some(wire(text(&t["target"]))));
        assert_eq!(ok, flag(&t["ok"]));
    }
    for o in list(&v1["order"]) {
        let prev: Vec<i64> = list(&o["prev"])
            .iter()
            .map(|p| p.as_i64().unwrap())
            .collect();
        let eff = event1::eff_ts_of(
            o["ts"].as_i64().unwrap(),
            o["received"].as_i64().unwrap(),
            &prev,
        );
        assert_eq!(json!(eff), o["eff"]);
        assert_eq!(
            event1::is_late(eff, o["received"].as_i64().unwrap()),
            flag(&o["late"])
        );
        let first = text(&v1["built"][0]["id"]);
        assert_eq!(event1::sort_key_of(eff, 3, first), text(&o["sort"]));
    }
    for r in list(&v["refusals"]) {
        let why = text(&r["why"]);
        let id = r["refused"]["id"].as_str();
        assert_eq!(event1::refused_for(why, id), r["refused"], "{why}");
    }
    for n in list(&v["newer"]) {
        assert_eq!(
            event1::newer_event(&n["ev"]),
            flag(&n["newer"]),
            "{}",
            n["ev"]
        );
    }
}

fn result2(raw: &Value, srv: Option<&str>, rules: Option<&Value>) -> Value {
    let unsigned = match event2::wire_checks(raw, srv, rules, false) {
        Ok(_) => json!(true),
        Err(why) => json!(why.name()),
    };
    let mut out = match event2::wire_checks(raw, srv, rules, true) {
        Ok(c) => json!({ "ok": true, "id": c.id, "isig": c.quantum }),
        Err(why) => json!({
            "ok": false, "why": why.name(),
            "refused": refused(why.name(), raw, event2::claimed_id2),
        }),
    };
    out["unsigned"] = unsigned;
    out
}

fn job(j: &Job) -> Value {
    let (kind, key, msg, sig) = match j {
        Job::Ed25519 { key, msg, sig } => ("ed25519", key, msg, sig),
        Job::H1 { key, msg, sig } => ("h1", key, msg, sig),
    };
    json!({ "kind": kind, "key": b64u(key), "msg": b64u(msg), "sig": b64u(sig) })
}

#[test]
fn format_2_events_check_and_read_as_the_client_reads_them() {
    let v = parsed(EVENTS);
    for world in list(&v["v2"]) {
        let rules = &world["rules"];
        let srv = text(&world["srv"]);
        for e in list(&world["events"]) {
            let (name, id, w) = (text(&e["name"]), text(&e["id"]), &e["wire"]);
            let ev = &w["ev"];
            let genesis = ev["t"] == json!("genesis");
            let at = (!genesis).then_some(srv);
            assert_eq!(event2::event_id2(ev).as_deref(), Some(id), "{name}");
            let (l, t) = (text(&ev["L"]), text(&ev["t"]));
            assert_eq!(
                event2::identity_signed(Some(rules), l, t),
                flag(&e["identity_signed"]),
                "{name}"
            );
            assert_eq!(result2(w, at, Some(rules)), e["room"], "{rules} {name}");
            assert_eq!(result2(w, at, None), e["unknown"], "{rules} {name}");
            let jobs: Vec<Value> = event2::sig_jobs(id, w).iter().map(job).collect();
            assert_eq!(json!(jobs), e["jobs"], "{name}");
            if !genesis {
                let mut header = json!({ "ev": ev, "sig": w["sig"] });
                for k in ["isig", "ikh"] {
                    if let Some(x) = w.get(k) {
                        header[k] = x.clone();
                    }
                }
                let ok = event2::header_ok(id, &header, srv, Some(rules));
                assert_eq!(json!(ok), e["header"], "{name}");
                let ok = event2::header_ok(id, &header, srv, None);
                assert_eq!(json!(ok), e["header_unknown"], "{name}");
            }
            let read = match l {
                "a" => event2::acl_ev_of(id, w),
                _ => event2::content_ev_of(id, w),
            };
            assert_eq!(read, e["read"], "{name}");
        }
        for r in list(&world["refused"]) {
            let (name, raw) = (text(&r["name"]), &r["raw"]);
            let at = r["srv"].as_str();
            assert_eq!(json!(event2::claimed_id2(raw)), r["claimed"], "{name}");
            assert_eq!(
                raw.get("ev").is_some_and(event1::newer_event),
                flag(&r["newer"]),
                "{name}"
            );
            assert_eq!(result2(raw, at, Some(rules)), r["room"], "{rules} {name}");
            assert_eq!(result2(raw, at, None), r["unknown"], "{rules} {name}");
        }
        let rec = &world["records"];
        let people = &world["people"];
        let member = text(&people["member"]["ik"]);
        let input = unhex(text(&rec["revoke_input"]));
        let revoke = json!({ "ik": member, "dk": rec_dk(world), "seen": 7 });
        assert_eq!(event2::revoke_input(srv, &revoke), Some(input.clone()));
        assert!(verify(
            &key_bytes(member).unwrap(),
            &input,
            &b64(&rec["revoke_sig"])
        ));
        let g = &rec["upgrade"]["g"];
        assert_eq!(
            event2::upgrade_input(srv, g).map(|b| hex(&b)).as_deref(),
            rec["upgrade_input"].as_str()
        );
        let (by, sig) = (text(&rec["upgrade"]["by"]), &rec["upgrade"]["sig"]);
        let owner = text(&people["owner"]["ik"]);
        let other = match rules.as_i64() {
            Some(r) if r >= 6 => json!(5),
            _ => json!(RULES_VERSION),
        };
        let oks = &rec["upgrade_ok"];
        assert_eq!(
            event2::upgrade_sig_ok(by, srv, g, sig, Some(rules)),
            flag(&oks["room"])
        );
        assert_eq!(
            event2::upgrade_sig_ok(by, srv, g, sig, None),
            flag(&oks["unknown"])
        );
        assert_eq!(
            event2::upgrade_sig_ok(by, srv, g, sig, Some(&other)),
            flag(&oks["other_rules"])
        );
        assert_eq!(
            event2::upgrade_sig_ok(owner, srv, g, sig, Some(rules)),
            flag(&oks["other_owner"])
        );
        let another = json!({ "note": "another" });
        assert_eq!(
            event2::upgrade_sig_ok(by, srv, &another, sig, Some(rules)),
            flag(&oks["other_genesis"])
        );
    }
}

/// The second device of the member, which the vectors revoke.
fn rec_dk(world: &Value) -> String {
    let second = list(&world["events"])
        .iter()
        .find(|e| text(&e["name"]) == "a message from the second device")
        .expect("the second device's message");
    text(&second["wire"]["ev"]["dev"]).to_string()
}

#[test]
fn content_checks_as_the_client_checks_it() {
    let v = parsed(CONTENT);
    assert_eq!(json!(content::TARGETED), v["targeted"]);
    let limits = &v["limits"];
    for (name, ours) in [
        ("core", content::CORE as i64),
        ("content", content::CONTENT as i64),
        ("body", content::BODY as i64),
        ("prev", content::PREV as i64),
        ("mentions", content::MENTIONS as i64),
        ("att", content::ATT as i64),
        ("attContent", content::ATT_CONTENT as i64),
        ("thumb", content::THUMB as i64),
        ("lateMs", content::LATE_MS),
        ("futureMs", content::FUTURE_MS),
        ("depth", content::DEPTH),
        ("callDur", content::CALL_DUR),
    ] {
        assert_eq!(limits[name].as_i64(), Some(ours), "{name}");
    }
    for a in list(&v["attachments"]) {
        assert_eq!(is_attachment(&a["att"]), flag(&a["ok"]), "{}", a["name"]);
    }
    for c in list(&v["contents"]) {
        let (name, kind, body) = (text(&c["name"]), text(&c["type"]), &c["c"]);
        assert_eq!(content::check_content(kind, body), flag(&c["ok"]), "{name}");
        assert_eq!(json!(content::size_of(body)), c["size"], "{name}");
        assert_eq!(json!(content::content_max(body)), c["max"], "{name}");
        assert_eq!(json!(content::content_hash(body)), c["hash"], "{name}");
        if body.is_object() {
            assert_eq!(json!(content::atts_of(body)), c["atts"], "{name}");
            assert_eq!(json!(content::files_of(kind, body)), c["files"], "{name}");
        }
        let copies: Vec<Value> = content::copy_files(body)
            .iter()
            .map(|a| a["h"].clone())
            .collect();
        assert_eq!(json!(copies), c["copy_files"], "{name}");
        assert_eq!(
            content::reply_pings(body),
            flag(&c["reply_pings"]),
            "{name}"
        );
        assert_eq!(
            json!(content::removed_card_key(body)),
            c["removed_card"],
            "{name}"
        );
        assert_eq!(
            json!(content::preview_hidden(body)),
            c["preview_hidden"],
            "{name}"
        );
    }
    for t in list(&v["type_names"]) {
        assert_eq!(is_type_name(&t["x"]), flag(&t["ok"]), "{}", t["x"]);
    }
    for i in list(&v["ids"]) {
        assert_eq!(is_event_id(&i["x"]), flag(&i["event"]), "{}", i["x"]);
        assert_eq!(is_call_id(&i["x"]), flag(&i["call"]), "{}", i["x"]);
    }
    for f in list(&v["forward_places"]) {
        assert_eq!(content::read_fwd_src(&f["fwd"]), f["place"], "{}", f["fwd"]);
    }
    for f in list(&v["forward_fits"]) {
        let fit = content::fit_forward(f["c"].clone());
        let mut kept: Vec<&String> = fit["fwd"].as_object().unwrap().keys().collect();
        kept.sort();
        assert_eq!(json!(kept), f["kept"]);
        assert_eq!(json!(content::size_of(&fit)), f["size"]);
    }
}
