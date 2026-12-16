//! The registers of a P2P server's content layer against `assets/p2p/registers.json`, which the
//! TypeScript client wrote.

mod common;

use common::{flag, list, text};
use rchat_p2p_proto::registers::{self as r, Write};
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/registers.json");

fn fields(v: &Value) -> &Map<String, Value> {
    v.as_object().expect("an object")
}

fn read(x: Option<Value>) -> Value {
    x.unwrap_or(Value::Null)
}

fn writes(v: &Value) -> Vec<Write> {
    list(v)
        .iter()
        .map(|w| Write {
            id: text(&w["id"]).to_string(),
            ts: w["ts"].as_i64().expect("a time"),
            c: fields(&w["c"]).clone(),
        })
        .collect()
}

fn kept(k: r::Kept, values: &[Write]) -> Value {
    json!(
        k.into_iter()
            .map(|(id, at)| json!([id, values[at].c]))
            .collect::<Vec<_>>()
    )
}

#[test]
fn every_register_reads_as_the_client_reads_it() {
    let v: Value = serde_json::from_str(VECTORS).expect("vectors");
    for (area, valid, of) in [
        (
            "hooks",
            r::valid_hook as fn(&Map<String, Value>) -> bool,
            r::hook_of as fn(&Map<String, Value>) -> Option<Value>,
        ),
        ("out_hooks", r::valid_out_hook, r::out_hook_of),
        ("frames", r::valid_frame, r::frame_of),
        ("follows", r::valid_follow, r::follow_of),
        ("followers", r::valid_follower, r::follower_of),
    ] {
        for case in list(&v[area]) {
            let c = fields(&case["c"]);
            let name = format!("{area}: {}", case["name"]);
            assert_eq!(valid(c), flag(&case["valid"]), "{name}");
            assert_eq!(read(of(c)), case["read"], "{name}");
        }
    }
    for o in list(&v["origins"]) {
        assert_eq!(
            json!(r::frame_origin(text(&o["text"]))),
            o["origin"],
            "{}",
            o["text"]
        );
    }
    for l in list(&v["links"]) {
        assert_eq!(json!(r::frame_links_of(&l["raw"])), l["links"]);
    }
    for m in list(&v["post_marks"]) {
        assert_eq!(read(r::post_mark(&m["c"])), m["mark"], "{}", m["c"]);
    }
    let old_intake = json!({ "max": 3, "gone": true, "members": false });
    let ch = list(&v["intakes"])
        .iter()
        .map(|i| i["content"]["ch"].clone())
        .next()
        .expect("a channel");
    for i in list(&v["intakes"]) {
        let c = fields(&i["c"]);
        assert_eq!(r::valid_intake(c), flag(&i["valid"]), "{}", i["c"]);
        let content = r::intake_content(Some(fields(&old_intake)), text(&ch), c);
        assert_eq!(Value::Object(content), i["content"], "{}", i["c"]);
    }
    for g in list(&v["guests"]) {
        let c = fields(&g["c"]);
        assert_eq!(r::valid_guest_mod(c), flag(&g["valid"]), "{}", g["c"]);
        assert_eq!(read(r::guest_mod_of(c)), g["read"], "{}", g["c"]);
    }
    let old_announcement = json!({ "auto": true, "gone": false });
    for a in list(&v["announcements"]) {
        let c = fields(&a["c"]);
        assert_eq!(r::valid_announcement(c), flag(&a["valid"]), "{}", a["c"]);
        let content = r::announcement_content(Some(fields(&old_announcement)), text(&ch), c);
        assert_eq!(Value::Object(content), a["content"], "{}", a["c"]);
    }
    for x in list(&v["visitors"]) {
        assert_eq!(r::parse_visitors(&x["raw"]), x["read"], "{}", x["raw"]);
    }
    let bridges = |n: &[usize]| -> Vec<Value> {
        let all = list(&v["visitors"][3]["raw"]["bridges"]);
        let five = list(&v["visitors"][5]["raw"]["bridges"]);
        n.iter()
            .map(|i| match i {
                1 => all[0].clone(),
                2 => all[2].clone(),
                4 => five[3].clone(),
                _ => five[4].clone(),
            })
            .collect()
    };
    let full = json!({ "bridges": bridges(&[1, 2, 4, 5]), "x": 1 });
    let some = json!({ "bridges": bridges(&[1]), "read": false, "x": 1 });
    for c in list(&v["visitor_changes"]) {
        let change = fields(&c["change"]);
        let made = |current: Option<&Value>| {
            json!(r::visitors_content(current.map(fields), change).map(Value::Object))
        };
        assert_eq!(made(Some(&full)), c["full"], "{}", c["change"]);
        assert_eq!(made(Some(&some)), c["some"], "{}", c["change"]);
        assert_eq!(made(None), c["none"], "{}", c["change"]);
    }
    let k = &v["kept"];
    let hooks = writes(&k["writes"]["hooks"]);
    let follows = writes(&k["writes"]["follows"]);
    let guests = writes(&k["writes"]["guests"]);
    assert_eq!(kept(r::kept_hooks(&hooks), &hooks), k["hooks"]);
    assert_eq!(kept(r::kept_out_hooks(&hooks), &hooks), k["out_hooks"]);
    assert_eq!(kept(r::kept_frames(&hooks), &hooks), k["frames"]);
    assert_eq!(
        kept(r::kept_follows(&follows, true, &|_| None), &follows),
        k["sources"]
    );
    let a = text(&ch).to_string();
    let intake = move |c: &str| (c == a).then_some(2.5);
    assert_eq!(
        kept(r::kept_follows(&follows, false, &intake), &follows),
        k["destinations"]
    );
    assert_eq!(kept(r::kept_guest_mods(&guests), &guests), k["guests"]);
}
