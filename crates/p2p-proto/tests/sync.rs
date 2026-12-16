//! The sync codecs against the vectors the TypeScript client wrote: blob roots
//! (`assets/p2p/hashing.json`), the filter of held ids (`filters.json`) and the order gossip
//! picks members in (`gossip.json`).

mod common;

use common::{flag, list, text};
use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::{b64u, from_b64u};
use rchat_p2p_proto::hashing::{self as h, Candidate, HaveFilter};
use serde_json::{Value, json};

fn vectors(name: &str) -> Value {
    let path = format!(
        "{}/../../assets/p2p/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("vectors")).expect("vectors")
}

/// The id the vectors name `name`.
fn digest_of(name: &str) -> String {
    b64u(&sha256(format!("rchat-p2p-vector id {name}").as_bytes()))
}

fn ids(label: &str, from: usize, to: usize) -> Vec<String> {
    (from..to)
        .map(|i| digest_of(&format!("{label} {i}")))
        .collect()
}

/// The pattern the vectors fill files with.
fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut x = (seed.wrapping_mul(2_654_435_761) & 0xffff_ffff) as u32;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn blob_roots_are_the_clients() {
    let v = vectors("hashing");
    assert_eq!(text(&v["tag"]), h::TAG_BLOB);
    assert_eq!(v["block"].as_u64(), Some(h::BLOCK));
    assert_eq!(v["hash_page"].as_u64(), Some(h::HASH_PAGE as u64));
    assert_eq!(text(&v["empty_root"]), h::EMPTY_ROOT);
    assert_eq!(h::blob_root_of(0, &[]), text(&v["empty"]));
    for f in list(&v["files"]) {
        let size = f["size"].as_u64().unwrap();
        let data = pattern(f["seed"].as_u64().unwrap(), size as usize);
        let hashes: Vec<[u8; 32]> = data.chunks(h::BLOCK as usize).map(sha256).collect();
        let listed: Vec<String> = hashes.iter().map(|x| b64u(x)).collect();
        assert_eq!(json!(listed), f["hashes"], "{size}");
        assert_eq!(
            h::block_count(size),
            f["blocks"].as_u64().unwrap(),
            "{size}"
        );
        assert_eq!(
            h::blob_root_of(size, &hashes.concat()),
            text(&f["root"]),
            "{size}"
        );
        assert_eq!(text(&f["root"]), text(&f["root_of_flat"]), "{size}");
    }
    let one = sha256(&pattern(1, 1));
    assert_eq!(h::blob_root_of(2, &one), text(&v["other_size"]));
    for c in list(&v["counts"]) {
        let size = c["size"].as_u64().unwrap();
        assert_eq!(
            h::block_count(size),
            c["blocks"].as_u64().unwrap(),
            "{size}"
        );
    }
}

#[test]
fn have_filters_are_the_clients() {
    let v = vectors("filters");
    for m in list(&v["made"]) {
        let n = m["n"].as_u64().unwrap() as usize;
        let held = ids(text(&m["label"]), 0, n);
        let filter = h::have_filter(&held);
        assert_eq!(filter, text(&m["filter"]), "{n}");
        let read = HaveFilter::read(&filter).expect("a filter");
        let probes: String = ids("probe", 0, 64)
            .iter()
            .map(|p| if read.may_have(p) { '1' } else { '0' })
            .collect();
        assert_eq!(probes, text(&m["probes"]), "{n}");
        let all = held.iter().take(256).all(|id| read.may_have(id));
        assert_eq!(all, flag(&m["all_held"]), "{n}");
    }
    for r in list(&v["read"]) {
        let ok = r["raw"].as_str().and_then(HaveFilter::read).is_some();
        assert_eq!(ok, flag(&r["ok"]), "{}", r["raw"]);
    }
    assert!(from_b64u("AAAAAAAAAAA").is_some());
}

#[test]
fn gossip_picks_members_in_the_clients_order() {
    let v = vectors("gossip");
    // Each value is a 32-bit hash over 2^32: the vector's number names the hash exactly.
    for s in list(&v["salted"]) {
        let got = h::salted(text(&s["salt"]), text(&s["ik"]));
        let theirs = (s["value"].as_f64().unwrap() * 4_294_967_296.0).round();
        assert_eq!(got * 4_294_967_296.0, theirs, "{}", s["salt"]);
    }
    let candidates: Vec<Candidate> = list(&v["weights"])
        .iter()
        .map(|w| {
            let c = &w["c"];
            let cand = Candidate {
                ik: text(&c["ik"]).to_string(),
                shared: c["shared"].as_f64().unwrap(),
                moderator: flag(&c["moderator"]),
                live: flag(&c["live"]),
                up: c["up"].as_f64().unwrap_or(0.0),
            };
            let theirs = w["weight"].as_f64().unwrap();
            assert!((h::weight_of(&cand) - theirs).abs() < 1e-12, "{}", w["c"]);
            cand
        })
        .collect();
    for r in list(&v["ranked"]) {
        let order: Vec<String> = h::rank_candidates(&candidates, text(&r["salt"]))
            .into_iter()
            .map(|c| c.ik)
            .collect();
        assert_eq!(json!(order), r["order"], "{}", r["salt"]);
    }
}

mod reconcile_vectors {
    use super::*;
    use rchat_p2p_proto::reconcile::{self as r, IdSet, Range, Reconciler};

    /// A range as the client's JSON.stringify writes it.
    fn js(range: &Range) -> String {
        let mut out = format!("{{\"lo\":{},\"hi\":{}", json!(range.lo), json!(range.hi));
        if let Some(fp) = &range.fp {
            out.push_str(&format!(",\"fp\":{}", json!(fp)));
        }
        if let Some(ids) = &range.ids {
            out.push_str(&format!(",\"ids\":{}", json!(ids)));
        }
        out.push('}');
        out
    }

    fn set_digest(list: &[String]) -> String {
        let mut sorted = list.to_vec();
        sorted.sort();
        b64u(&sha256(sorted.join("\n").as_bytes()))
    }

    fn with(mut a: Vec<String>, b: Vec<String>) -> Vec<String> {
        a.extend(b);
        a
    }

    fn runs() -> Vec<(&'static str, Vec<String>, Vec<String>)> {
        let small = ids("rec", 0, 5);
        vec![
            ("equal sets", small.clone(), small.clone()),
            ("an empty asker", vec![], small.clone()),
            ("an empty answerer", small.clone(), vec![]),
            ("both empty", vec![], vec![]),
            (
                "one id each way",
                with(ids("rec", 0, 40), vec![digest_of("only mine")]),
                with(ids("rec", 0, 40), vec![digest_of("only theirs")]),
            ),
            (
                "a leaf-sized difference",
                ids("rec", 0, 64),
                ids("rec", 32, 96),
            ),
            ("one more than a leaf", ids("rec", 0, 65), ids("rec", 0, 66)),
            (
                "2000 ids with 30 apart",
                with(ids("rec", 0, 2000), ids("mine", 0, 15)),
                with(ids("rec", 0, 2000), ids("theirs", 0, 15)),
            ),
            (
                "disjoint sets of 500",
                ids("left", 0, 500),
                ids("right", 0, 500),
            ),
            ("a subset", ids("rec", 0, 300), ids("rec", 0, 1500)),
        ]
    }

    #[test]
    fn reconciliation_runs_as_the_client_runs_it() {
        let v = vectors("reconcile");
        let sizes = &v["sizes"];
        assert_eq!(sizes["branch"].as_u64(), Some(r::BRANCH as u64));
        assert_eq!(sizes["leaf"].as_u64(), Some(r::LEAF as u64));
        assert_eq!(sizes["ids_max"].as_u64(), Some(r::IDS_MAX as u64));
        for f in list(&v["fingerprints"]) {
            let given: Vec<String> = list(&f["ids"])
                .iter()
                .map(|i| text(i).to_string())
                .collect();
            let set = IdSet::new(given);
            if f.get("sorted").is_some() {
                assert_eq!(json!(set.ids), f["sorted"]);
            }
            assert_eq!(set.fp(0, set.len()), text(&f["fp"]));
            if let Some(first2) = f.get("first2") {
                assert_eq!(set.fp(0, 2), text(first2));
            }
        }
        let set = IdSet::new(ids("rec", 0, 200));
        let opening: Vec<Value> = r::opening(&set).iter().map(Range::value).collect();
        let theirs: Vec<Value> = list(&v["opening"]["ranges"]).clone();
        assert_eq!(json!(opening), json!(theirs));
        for o in list(&v["openings"]) {
            let n = o["to"].as_u64().unwrap() as usize;
            let ranges = r::opening(&IdSet::new(ids("rec", 0, n)));
            let bounds: Vec<Value> = ranges.iter().map(|x| json!([x.lo, x.hi])).collect();
            assert_eq!(json!(bounds), o["bounds"], "{n}");
            let fps: Vec<&Option<String>> = ranges.iter().map(|x| &x.fp).collect();
            assert_eq!(json!(fps), o["fps"], "{n}");
        }
        let small = IdSet::new(ids("rec", 0, 5));
        for a in list(&v["at"]) {
            assert_eq!(
                json!(small.at(Some(text(&a["bound"])))),
                a["at"],
                "{}",
                a["bound"]
            );
        }
        for (run, (name, mine, theirs)) in list(&v["runs"]).iter().zip(runs()) {
            assert_eq!(text(&run["name"]), name);
            assert_eq!(set_digest(&mine), text(&run["mine_digest"]), "{name}");
            assert_eq!(set_digest(&theirs), text(&run["theirs_digest"]), "{name}");
            let other = IdSet::new(theirs);
            let mut rec = Reconciler::new(IdSet::new(mine));
            let mut frames: Vec<String> = Vec::new();
            while let Some(ask) = rec.question() {
                let got = r::answer(&other, &ask);
                let list = |rs: &[Range]| rs.iter().map(js).collect::<Vec<_>>().join(",");
                frames.push(format!(
                    "{{\"ask\":[{}],\"answer\":[{}]}}",
                    list(&ask),
                    list(&got)
                ));
                rec.take(&got);
            }
            let text_of = format!("[{}]", frames.join(","));
            assert_eq!(
                b64u(&sha256(text_of.as_bytes())),
                text(&run["frames_digest"]),
                "{name}"
            );
            assert_eq!(json!(rec.frames), run["rounds"], "{name}");
            assert_eq!(json!(rec.levels), run["levels"], "{name}");
            let mut need = rec.learned.need.clone();
            need.sort();
            let mut have = rec.learned.have.clone();
            have.sort();
            assert_eq!(json!(need), run["need"], "{name}");
            assert_eq!(json!(have), run["have"], "{name}");
        }
        for p in list(&v["parsed"]) {
            let max = p["max"].as_u64().map_or(r::RANGES_MAX, |m| m as usize);
            let read = r::parse_ranges(&p["x"], max)
                .map(|rs| rs.iter().map(Range::value).collect::<Vec<_>>());
            assert_eq!(json!(read), p["parsed"], "{}", p["name"]);
        }
    }
}

mod presence_vectors {
    use super::*;
    use rchat_p2p_proto::keys::{key_bytes, verify_tagged};
    use rchat_p2p_proto::presence::{self as p, Presence, Proof, Signed};

    fn id(name: &str) -> String {
        common::id(name)
    }

    fn proof(ik: &str, n: f64) -> Proof {
        Proof {
            n,
            dk: id(&format!("dk of {ik}")),
            sig: format!("sig {n}"),
        }
    }

    fn num(v: &Value) -> f64 {
        v.as_f64().expect("a number")
    }

    fn signed(v: &Value) -> Signed {
        (
            text(&v[0]).to_string(),
            num(&v[1]),
            num(&v[2]),
            num(&v[3]),
            text(&v[4]).to_string(),
            text(&v[5]).to_string(),
        )
    }

    #[test]
    fn presence_runs_as_the_client_runs_it() {
        let v = vectors("presence");
        assert_eq!(v["hops_max"].as_f64(), Some(p::HOPS_MAX));
        assert_eq!(v["frame_max"].as_u64(), Some(p::PRESENCE_MAX as u64));
        let claim = &v["claim"];
        assert_eq!(text(&claim["tag"]), p::PRESENCE_TAG);
        assert!(key_bytes(text(&claim["dk"])).is_some());
        assert!(verify_tagged(
            text(&claim["dk"]),
            p::PRESENCE_TAG,
            &claim["body"],
            &claim["sig"]
        ));
        for t in list(&v["traces"]) {
            let me = text(&t["me"]);
            let mut pr = Presence::new(
                me,
                num(&t["ttl"]),
                t["max"].as_u64().unwrap() as usize,
                num(&t["step"]),
            );
            let mut links: Vec<String> = Vec::new();
            let mut link = |name: &str| -> u32 {
                match links.iter().position(|l| l == name) {
                    Some(at) => at as u32,
                    None => {
                        links.push(name.to_string());
                        (links.len() - 1) as u32
                    }
                }
            };
            for step in list(&t["ops"]) {
                let op = list(&step["op"]);
                let out = match text(&op[0]) {
                    "seen" => {
                        pr.seen(text(&op[1]), num(&op[2]), num(&op[3]));
                        Value::Null
                    }
                    "proven" => json!(pr.proven(
                        text(&op[1]),
                        num(&op[2]),
                        num(&op[3]),
                        proof(text(&op[1]), num(&op[4]))
                    )),
                    "take" => {
                        let entries: Vec<p::Entry> = list(&op[1])
                            .iter()
                            .map(|e| (text(&e[0]).to_string(), num(&e[1]), num(&e[2])))
                            .collect();
                        json!(pr.take(&entries, num(&op[2]), None))
                    }
                    "take_signed" => {
                        let entries: Vec<Signed> = list(&op[1]).iter().map(signed).collect();
                        let refused: Vec<&str> = list(&op[3]).iter().map(text).collect();
                        let ok = |e: &Signed| !refused.contains(&e.0.as_str());
                        json!(pr.take_signed(&entries, num(&op[2]), &ok))
                    }
                    "frame" => {
                        let me_too = op.get(3).and_then(Value::as_bool).unwrap_or(true);
                        let l = link(text(&op[1]));
                        let frame = pr.frame(l, num(&op[2]), me_too, None);
                        json!(
                            frame
                                .iter()
                                .map(|(a, b, c)| json!([a, b, c]))
                                .collect::<Vec<_>>()
                        )
                    }
                    "signed_frame" => {
                        let mine = op[3].as_f64().map(|n| proof(me, n));
                        let l = link(text(&op[1]));
                        let frame = pr.signed_frame(l, num(&op[2]), mine.as_ref(), None);
                        let rows: Vec<Value> = frame
                            .iter()
                            .map(|(a, b, c, d, e, f)| json!([a, b, c, d, e, f]))
                            .collect();
                        json!(rows)
                    }
                    "online" => {
                        let mut on = pr.online(num(&op[1]));
                        on.sort();
                        json!(on)
                    }
                    "prune" => json!(pr.prune(num(&op[1]))),
                    "forget" => {
                        let l = link(text(&op[1]));
                        pr.forget(l);
                        Value::Null
                    }
                    "newer" => json!(pr.newer(text(&op[1]), num(&op[2]))),
                    other => panic!("an op this test does not know: {other}"),
                };
                // Numbers compare by value: the client writes 5000 where Rust has 5000.0.
                let same = serde_json::to_string(&out)
                    .unwrap()
                    .replace(".0,", ",")
                    .replace(".0]", "]")
                    == serde_json::to_string(&step["out"]).unwrap();
                assert!(
                    same || out == step["out"],
                    "{}: {:?} gave {out}, not {}",
                    t["name"],
                    op,
                    step["out"]
                );
            }
        }
    }
}

mod card_vectors {
    use super::*;
    use rchat_p2p_proto::card::{self as c, InflateError};
    use rchat_p2p_proto::chain::safety_half;

    fn hex_of(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn cards_and_codes_read_as_the_client_reads_them() {
        let v = vectors("cards");
        assert_eq!(text(&v["prefix"]), c::PREFIX);
        assert_eq!(v["card_max"].as_u64(), Some(c::CARD_MAX as u64));
        assert_eq!(v["certs_max"].as_u64(), Some(c::CERTS_MAX as u64));
        assert_eq!(text(&v["bad_card"]), c::BAD_CARD);
        for case in list(&v["inflate"]) {
            let input = from_b64u(text(&case["input"])).expect("base64url");
            let max = case["max"].as_u64().unwrap() as usize;
            match c::inflate_raw(&input, max) {
                Ok(out) => {
                    assert_eq!(case["error"], Value::Null, "{}", case["name"]);
                    assert_eq!(json!(out.len()), case["out_len"], "{}", case["name"]);
                    if let Some(listed) = case["out"].as_str() {
                        assert_eq!(b64u(&out), listed, "{}", case["name"]);
                    }
                }
                Err(e) => assert_eq!(
                    json!(InflateError::text(e)),
                    case["error"],
                    "{}",
                    case["name"]
                ),
            }
        }
        for s in list(&v["store"]) {
            let data = pattern(
                s["seed"].as_u64().unwrap(),
                s["len"].as_u64().unwrap() as usize,
            );
            let out = c::store_raw(&data);
            assert_eq!(out.len() as u64, s["out_len"].as_u64().unwrap());
            assert_eq!(hex_of(&out[..5]), text(&s["head"]));
            if let Some(all) = s["out"].as_str() {
                assert_eq!(hex_of(&out), all);
            }
            assert_eq!(c::inflate_raw(&out, out.len()).unwrap(), data);
        }
        for case in list(&v["cards"]) {
            let got = c::decode_card(text(&case["text"]));
            match &case["error"] {
                Value::Null => assert_eq!(got.as_ref(), Some(&case["card"]), "{}", case["name"]),
                _ => assert_eq!(got, None, "{}", case["name"]),
            }
        }
        for case in list(&v["checked"]) {
            let got = c::check_card(&case["x"]);
            match &case["error"] {
                Value::Null => assert_eq!(got.as_ref(), Some(&case["card"]), "{}", case["name"]),
                _ => assert_eq!(got, None, "{}", case["name"]),
            }
        }
        let s = &v["safety"];
        assert_eq!(text(&s["prefix"]), c::VERIFY_PREFIX);
        for pair in list(&s["pairs"]) {
            let (a, b) = (text(&pair["a"]), text(&pair["b"]));
            let (x, y) = if a < b { (a, b) } else { (b, a) };
            let digits = safety_half(x, None).unwrap() + &safety_half(y, None).unwrap();
            assert_eq!(digits, text(&pair["digits"]));
        }
        let code = &s["code"];
        let nonce = from_b64u(text(&code["nonce"])).unwrap();
        let made = c::verify_code(text(&code["a"]), text(&code["b"]), &nonce);
        assert_eq!(made.as_deref(), code["text"].as_str());
        for case in list(&s["codes"]) {
            let parsed = c::parse_verify_code(text(&case["text"]));
            assert_eq!(json!(parsed), case["parsed"], "{}", case["name"]);
        }
    }
}
