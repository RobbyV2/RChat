//! Keys, signatures and identity records against `assets/p2p/keys.json`, which the TypeScript
//! client wrote.

mod common;

use common::{AT, b64, flag, id, key, list, text, unhex};
use rchat_p2p_proto::bytes::{b64u, hex};
use rchat_p2p_proto::chain::{self, ChainKey};
use rchat_p2p_proto::keys::{self, SigJob};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/keys.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("vectors")
}

#[test]
fn seeds_make_the_keys_ids_and_peer_ids_of_the_vectors() {
    let v = vectors();
    for seed in list(&v["seeds"]) {
        let name = text(&seed["name"]);
        let pair = key(name);
        assert_eq!(b64u(&pair.sk), text(&seed["sk"]), "{name}");
        assert_eq!(b64u(&pair.pk), text(&seed["pk"]), "{name}");
        assert_eq!(pair.id(), text(&seed["id"]), "{name}");
        let hybrid = keys::hybrid_public_of(&pair.sk);
        assert_eq!(b64u(&hybrid), text(&seed["hybrid"]), "{name}");
        assert_eq!(keys::hybrid_text(&pair.sk), text(&seed["hybrid"]), "{name}");
        assert_eq!(keys::pin_digest(&hybrid), text(&seed["pin"]), "{name}");
        assert_eq!(
            keys::key_digest(text(&seed["hybrid"])).as_deref(),
            seed["digest"].as_str(),
            "{name}"
        );
        assert_eq!(
            keys::fingerprint(&pair.id()),
            text(&seed["fingerprint"]),
            "{name}"
        );
        assert_eq!(keys::peer_id(&pair.pk), text(&seed["peer"]), "{name}");
        let peers: Vec<&str> = list(&seed["peers"]).iter().map(text).collect();
        assert_eq!(keys::peer_ids(&pair.pk), peers, "{name}");
    }
    assert_eq!(keys::fingerprint("not a key"), "");
}

#[test]
fn only_strong_keys_in_their_one_spelling_are_ids() {
    let v = vectors();
    let ids = list(&v["ids"]);
    assert!(ids.len() >= 15);
    for case in ids {
        assert_eq!(keys::is_key_id(&case["id"]), flag(&case["ok"]), "{case}");
    }
}

#[test]
fn signatures_pass_each_check_as_the_vectors_say() {
    let v = vectors();
    for case in list(&v["signatures"]) {
        let name = text(&case["name"]);
        let (pk, msg, sig) = (b64(&case["pk"]), b64(&case["msg"]), b64(&case["sig"]));
        assert_eq!(
            keys::verify(&pk, &msg, &sig),
            flag(&case["cofactored"]),
            "{name}"
        );
        assert_eq!(
            keys::verify_strict(&pk, &msg, &sig),
            flag(&case["strict"]),
            "{name}"
        );
        let job = SigJob::Ed25519 { key: pk, msg, sig };
        assert_eq!(keys::run_sig_job(&job), flag(&case["job"]), "{name}");
    }
    let only_cofactored = list(&v["signatures"])
        .iter()
        .filter(|c| flag(&c["cofactored"]) && !flag(&c["strict"]))
        .count();
    assert_eq!(only_cofactored, 1);
}

#[test]
fn tagged_signatures_cover_the_tag_and_the_canonical_body() {
    let v = vectors();
    let seeds = list(&v["seeds"]);
    for case in list(&v["tagged"]) {
        let name = text(&case["name"]);
        let by = text(&case["by"]);
        let seed = seeds
            .iter()
            .find(|s| text(&s["id"]) == by)
            .expect("its seed");
        let pair = key(text(&seed["name"]));
        let (tag, body) = (text(&case["tag"]), &case["body"]);
        assert_eq!(
            hex(&keys::tagged(tag, body).unwrap()),
            text(&case["signed"]),
            "{name}"
        );
        assert_eq!(
            keys::sign_tagged(&pair.sk, tag, body).as_deref(),
            case["sig"].as_str(),
            "{name}"
        );
        assert_eq!(
            keys::verify_tagged(by, tag, body, &case["sig"]),
            flag(&case["ok"]),
            "{name}"
        );
        assert_eq!(
            keys::verify_tagged_strict(by, tag, body, &case["sig"]),
            flag(&case["strict"]),
            "{name}"
        );
        assert_eq!(
            keys::verify_tagged(by, keys::tag::PEER, body, &case["sig"]),
            flag(&case["other_tag"]),
            "{name}"
        );
        assert_eq!(
            keys::verify_tagged(by, tag, body, &case["torsioned"]),
            flag(&case["torsioned_ok"]),
            "{name}"
        );
        assert_eq!(
            keys::verify_tagged_strict(by, tag, body, &case["torsioned"]),
            flag(&case["torsioned_strict"]),
            "{name}"
        );
        assert_eq!(keys::hybrid_text(&pair.sk), text(&case["byh"]), "{name}");
        assert_eq!(
            keys::hybrid_sign_tagged(&pair.sk, tag, body).as_deref(),
            case["hybrid"].as_str(),
            "{name}"
        );
        let byh = text(&case["byh"]);
        assert_eq!(
            keys::verify_hybrid_tagged(byh, tag, body, &case["hybrid"]),
            flag(&case["hybrid_ok"]),
            "{name}"
        );
        assert_eq!(
            keys::is_hybrid_sig(&case["hybrid"]),
            flag(&case["hybrid_is"]),
            "{name}"
        );
        let cut = json!(&text(&case["hybrid"])[..text(&case["hybrid"]).len() - 4]);
        assert_eq!(
            keys::is_hybrid_sig(&cut),
            flag(&case["hybrid_cut"]),
            "{name}"
        );
        let other = keys::hybrid_text(&key("ik mallory").sk);
        assert_eq!(
            keys::verify_hybrid_tagged(&other, tag, body, &case["hybrid"]),
            flag(&case["hybrid_other_key"]),
            "{name}"
        );
    }
    assert_eq!(keys::sign_tagged(&key("x").sk, "t", &json!(1.5)), None);
}

fn ik_of(case: &Value) -> Option<&str> {
    case["ik"].as_str()
}

#[test]
fn v1_records_verify_as_the_vectors_say() {
    let v = vectors();
    for case in list(&v["certs"]) {
        assert_eq!(
            keys::verify_cert(&case["cert"], ik_of(case)),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    for case in list(&v["revocations"]) {
        assert_eq!(
            keys::verify_revocation(&case["rev"], ik_of(case)),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    for case in list(&v["profiles"]) {
        assert_eq!(
            keys::verify_profile(&case["profile"], ik_of(case)),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    for case in list(&v["successions"]) {
        assert_eq!(
            keys::verify_succession(&case["succ"]),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    let live = &v["live"];
    let left: Vec<&Value> = keys::live_certs(list(&live["certs"]), list(&live["revocations"]))
        .into_iter()
        .map(|c| &c["dk"])
        .collect();
    assert_eq!(json!(left), live["left"]);
}

#[test]
fn this_build_signs_the_records_the_vectors_hold() {
    let v = vectors();
    let ik = key("ik vera");
    let dk = key("dk vera 1");
    let case = |list_name: &str, name: &str, field: &str| -> Value {
        let found = list(&v[list_name])
            .iter()
            .find(|c| text(&c["name"]) == name);
        found.unwrap_or_else(|| panic!("{name}"))[field].clone()
    };
    assert_eq!(
        keys::sign_cert(&ik, &dk.pk, AT, "Browser").unwrap(),
        case("certs", "a certificate", "cert")
    );
    assert_eq!(
        keys::sign_cert(&ik, &dk.pk, AT, &"x".repeat(100)).unwrap(),
        case("certs", "a label cut at its limit", "cert")
    );
    assert_eq!(
        keys::sign_revocation(&ik, &id("dk vera 1"), AT + 5, None).unwrap(),
        case("revocations", "a revocation", "rev")
    );
    assert_eq!(
        keys::sign_revocation(&ik, &id("dk vera 1"), AT + 5, Some(&id("dk vera 2"))).unwrap(),
        case("revocations", "a revocation with a successor", "rev")
    );
    assert_eq!(
        keys::sign_profile(&ik, "  Vera  ", AT, Some("#a1b2c3")).unwrap(),
        case("profiles", "a profile with a color", "profile")
    );
    assert_eq!(
        keys::sign_profile(&ik, "Vera", AT, Some("#A1B2C3")).unwrap(),
        case("profiles", "a color the signer left out", "profile")
    );
    assert_eq!(
        keys::sign_succession(&ik, &key("ik vera next"), AT + 9).unwrap(),
        case("successions", "a succession", "succ")
    );
}

#[test]
fn names_are_cleaned_as_the_vectors_say() {
    let v = vectors();
    let names = list(&v["names"]);
    assert!(names.len() >= 10);
    for case in names {
        assert_eq!(
            keys::clean_name(text(&case["raw"])),
            text(&case["clean"]),
            "{case}"
        );
    }
}

#[test]
fn binding_peer_ids_and_join_tokens_match_the_vectors() {
    let v = vectors();
    let ik = key("ik vera");
    let dk = key("dk vera 1");
    for case in list(&v["binding"]) {
        let (sub, ts) = (text(&case["sub"]), case["ts"].as_i64().unwrap());
        assert_eq!(hex(&keys::binding_message(sub, ts)), text(&case["message"]));
        assert_eq!(keys::binding_proof(&ik, sub, ts), text(&case["proof"]));
    }
    for case in list(&v["base32"]) {
        assert_eq!(
            keys::base32(&unhex(text(&case["bytes"]))),
            text(&case["text"])
        );
    }
    for case in list(&v["suffix"]) {
        let with = keys::with_suffix(&keys::peer_id(&dk.pk), case["n"].as_u64().unwrap() as u32);
        assert_eq!(with, text(&case["id"]));
        assert_eq!(keys::base_id(&with), text(&case["base"]));
    }
    for case in list(&v["base_ids"]) {
        assert_eq!(
            keys::base_id(text(&case["id"])),
            text(&case["base"]),
            "{case}"
        );
    }
    for case in list(&v["join"]) {
        let (id, challenge) = (text(&case["id"]), text(&case["challenge"]));
        let token = keys::join_token(&dk, id, challenge);
        assert_eq!(token, text(&case["token"]));
        let read = keys::read_join_token(&token).expect("a token");
        assert_eq!((read.challenge, read.dk), (challenge, dk.pk));
        assert!(read.claims(id) && !read.claims(&keys::with_suffix(id, 2)));
        assert!(!read.claims(&keys::peer_id(&key("dk vera 2").pk)));
    }
    let retry = keys::with_suffix(&keys::peer_id(&dk.pk), 2);
    let token = keys::join_token(&dk, &retry, "t.mac");
    assert!(keys::read_join_token(&token).is_some_and(|t| t.claims(&retry)));
    for bad in ["", "p1.c.k.s", "p2.c.k.s", "p1.only.two"] {
        assert!(keys::read_join_token(bad).is_none(), "{bad}");
    }
}

#[test]
fn hybrid_keys_and_proofs_match_the_vectors() {
    let v = vectors();
    let h = &v["hybrid"];
    assert_eq!(keys::UPGRADE_CONTEXT, text(&h["context"]));
    let ik = key("ik vera");
    let dk = key("dk vera 1");
    let first = &list(&h["proofs"])[0];
    assert_eq!(b64u(&keys::upgrade_statement(&ik.sk)), text(&first["up"]));
    assert_eq!(keys::sign_hcert(&ik, &dk), first["hcert"]);
    for case in list(&h["proofs"]) {
        let name = text(&case["name"]);
        let proof = keys::verify_hybrid(
            text(&case["ik"]),
            text(&case["dk"]),
            &b64(&case["up"]),
            &case["hcert"],
        );
        assert_eq!(proof.is_some(), !case["pin"].is_null(), "{name}");
        if let Some(proof) = proof {
            assert_eq!(keys::pin_digest(&proof.pin), text(&case["pin"]), "{name}");
            assert_eq!(b64u(&proof.dkh), text(&case["dkh"]), "{name}");
        }
    }
    for case in list(&h["keys"]) {
        assert_eq!(
            keys::is_hybrid_of(&case["id"], &case["keyh"]),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    for case in list(&h["signatures"]) {
        let name = text(&case["name"]);
        let (key, msg, sig) = (b64(&case["key"]), b64(&case["msg"]), b64(&case["sig"]));
        assert_eq!(
            keys::verify_hybrid_sig(&key, &msg, &sig),
            flag(&case["ok"]),
            "{name}"
        );
        assert_eq!(
            keys::run_sig_job(&SigJob::H1 { key, msg, sig }),
            flag(&case["job"]),
            "{name}"
        );
    }
    let made = keys::hybrid_sign(&dk.sk, b"a hybrid message");
    assert_eq!(b64u(&made), text(&list(&h["signatures"])[0]["sig"]));
}

#[test]
fn records_a_primary_signs_verify_as_the_vectors_say() {
    let v = vectors();
    let c = &v["chain"];
    let ik = id("ik vera");
    for (name, want) in c["names"].as_object().unwrap() {
        assert_eq!(id(name), text(want));
    }
    let (rk, pk0) = (key("rk vera"), key("pk0 vera"));
    let cr = chain::make_creation(&key("ik vera"), &rk, &ChainKey::of(&pk0), AT);
    assert_eq!(cr, c["cr"]);
    assert!(chain::is_creation(&cr));
    for case in list(&c["certs"]) {
        assert_eq!(
            chain::verify_cert2(&case["cert"], ik_of(case)),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    assert_eq!(
        chain::sign_cert2(&pk0, &ik, 0, &id("dk vera 1"), AT, "Browser").unwrap(),
        list(&c["certs"])[0]["cert"]
    );
    for case in list(&c["revocations"]) {
        let name = text(&case["name"]);
        let by: ChainKey = serde_json::from_value(case["by"].clone()).unwrap();
        assert_eq!(
            chain::is_revocation2(&case["rev"], Some(&ik)),
            flag(&case["is"]),
            "{name}"
        );
        assert_eq!(
            chain::verify_revocation2(&case["rev"], &by, Some(&ik)),
            flag(&case["ok"]),
            "{name}"
        );
    }
    assert_eq!(
        chain::sign_revocation2(
            &pk0,
            &ik,
            &id("pk0 vera"),
            0,
            &id("dk vera 1"),
            AT + 3,
            None
        )
        .unwrap(),
        list(&c["revocations"])[0]["rev"]
    );
    for case in list(&c["profiles"]) {
        assert_eq!(
            chain::verify_profile2(&case["profile"], Some(&ik)),
            flag(&case["ok"]),
            "{}",
            case["name"]
        );
    }
    assert_eq!(
        chain::sign_profile2(&pk0, &ik, 0, "Vera", AT, Some("#a1b2c3")).unwrap(),
        list(&c["profiles"])[0]["profile"]
    );
    let new_cr = &c["new_cr"];
    let rkh = keys::hybrid_text(&rk.sk);
    let ikh = keys::hybrid_text(&key("ik vera").sk);
    for case in list(&c["successions"]) {
        let name = text(&case["name"]);
        let s = &case["succ"];
        assert_eq!(chain::is_succession1(s), flag(&case["is1"]), "{name}");
        assert_eq!(chain::is_succession2(s), flag(&case["is2"]), "{name}");
        assert_eq!(
            chain::verify_succession1(s, new_cr),
            flag(&case["v1"]),
            "{name}"
        );
        assert_eq!(
            chain::verify_succession2_new(s, new_cr),
            flag(&case["v2new"]),
            "{name}"
        );
        assert_eq!(
            chain::verify_succession2(s, new_cr, &rkh),
            flag(&case["v2"]),
            "{name}"
        );
        assert_eq!(
            chain::is_succession2(s) && chain::succession2_signed_by(s, &ikh),
            flag(&case["by"]),
            "{name}"
        );
        let carried = json!({ "succ": s, "succ_cr": new_cr });
        assert_eq!(
            chain::read_succession(&carried).is_some(),
            flag(&case["read"]),
            "{name}"
        );
    }
    let nrk = key("rk vera next");
    assert_eq!(
        chain::sign_succession1(&key("ik vera"), &nrk, new_cr, AT + 9).unwrap(),
        list(&c["successions"])[0]["succ"]
    );
}

#[test]
fn safety_halves_match_the_vectors() {
    let v = vectors();
    for case in list(&v["safety"]) {
        let (ik, rk) = (text(&case["ik"]), case["rk"].as_str());
        assert_eq!(hex(&chain::safety_key(ik, rk).unwrap()), text(&case["key"]));
        assert_eq!(chain::safety_half(ik, rk).as_deref(), case["half"].as_str());
    }
    assert_eq!(chain::safety_half("x", None), None);
}
