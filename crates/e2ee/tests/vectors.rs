//! The recorded vectors: every output is worked out again from the inputs in the files, which the
//! client's own implementation checks too.

use ed25519_dalek::{Signer, SigningKey};
use rchat_e2ee::codec::{
    Audience, Kind, RChatGroup, account_bytes, bind_bytes, cert_bytes, hex, replace_bytes,
    revoke_bytes, rotate_bytes, unhex, verify, viewset_hash,
};
use rchat_e2ee::notice::{chain_ok, notice_hash, notice_sig_input, parse_notice};
use serde_json::{Value, json};
use std::path::PathBuf;

fn path(id: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/vectors")
        .join(format!("{id}.json"))
}

fn read(id: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path(id)).unwrap()).unwrap()
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap()
}

fn number(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap()
}

fn key32(v: &Value, key: &str) -> [u8; 32] {
    unhex(text(v, key)).unwrap().try_into().unwrap()
}

fn signer(v: &Value, key: &str) -> SigningKey {
    SigningKey::from_bytes(&key32(v, key))
}

fn signed(key: &SigningKey, bytes: &[u8]) -> String {
    let sig = key.sign(bytes).to_bytes();
    assert!(verify(&key.verifying_key().to_bytes(), bytes, &sig));
    hex(&sig)
}

fn v10_inputs() -> Value {
    json!({
        "aek_seed": hex(&[0x11; 32]),
        "new_aek_seed": hex(&[0x22; 32]),
        "device_seed": hex(&[0x33; 32]),
        "history_pub": hex(&(0x40..0x60).collect::<Vec<u8>>()),
        "username": "alice",
        "device_id": "000102030405060708090a0b0c0d0e0f",
        "new_device_id": "f0e0d0c0b0a090807060504030201000",
        "issued_at": 1_700_000_000_000u64,
        "identity_seq": 1,
        "approved_only": true,
        "at": 1_700_000_100_000u64,
        "new_seq": 2,
        "nonce": "b3f1c2d4e5a60718293a4b5c6d7e8f90",
    })
}

fn v10(i: &Value) -> Value {
    let aek = signer(i, "aek_seed");
    let new_aek = signer(i, "new_aek_seed");
    let device = signer(i, "device_seed");
    let (user, id) = (text(i, "username"), text(i, "device_id"));
    let signature_pub = device.verifying_key().to_bytes();
    let seq = |key| u32::try_from(number(i, key)).unwrap();
    let cert = cert_bytes(
        Kind::Device,
        user,
        id,
        &signature_pub,
        &key32(i, "history_pub"),
        number(i, "issued_at"),
        seq("identity_seq"),
    )
    .unwrap();
    let account =
        account_bytes(user, i["approved_only"].as_bool().unwrap(), number(i, "at")).unwrap();
    let revoke = revoke_bytes(user, id, number(i, "at")).unwrap();
    let rotate = rotate_bytes(
        user,
        &aek.verifying_key().to_bytes(),
        &new_aek.verifying_key().to_bytes(),
        seq("new_seq"),
    )
    .unwrap();
    let bind = bind_bytes(user, id, text(i, "nonce")).unwrap();
    let replace = replace_bytes(user, id, text(i, "new_device_id")).unwrap();
    json!({
        "aek_pub": hex(&aek.verifying_key().to_bytes()),
        "new_aek_pub": hex(&new_aek.verifying_key().to_bytes()),
        "signature_pub": hex(&signature_pub),
        "cert_bytes": hex(&cert),
        "cert_sig": signed(&aek, &cert),
        "account_bytes": hex(&account),
        "account_sig": signed(&aek, &account),
        "revoke_bytes": hex(&revoke),
        "revoke_sig": signed(&aek, &revoke),
        "rotate_bytes": hex(&rotate),
        "rotate_sig": signed(&aek, &rotate),
        "bind_bytes": hex(&bind),
        "bind_sig": signed(&device, &bind),
        "replace_bytes": hex(&replace),
        "replace_sig": signed(&device, &replace),
    })
}

fn notice_body(kind: &str, generation: u32, managers: &[&str], ts: u64, prev: &str) -> String {
    json!({
        "v": 1,
        "kind": kind,
        "space": "5a".repeat(16),
        "generation": generation,
        "settings": {
            "public": false,
            "compliance": false,
            "history_share": true,
            "link_previews": false,
            "webhooks_plain": false,
            "require_e2ee_calls": false,
            "disappear_secs": 0,
            "rotate_secs": 604_800,
            "pad": "standard",
            "managers": managers,
        },
        "actor": "alice",
        "device": "000102030405060708090a0b0c0d0e0f",
        "ts": ts,
        "prev": prev,
    })
    .to_string()
}

fn v11_inputs() -> Value {
    let first = notice_body("on", 1, &["alice"], 1_700_000_000_000, "");
    let second = notice_body(
        "settings",
        1,
        &["alice", "bob"],
        1_700_000_060_000,
        &notice_hash(first.as_bytes()),
    );
    let third = notice_body(
        "off",
        1,
        &["alice", "bob"],
        1_700_000_120_000,
        &notice_hash(second.as_bytes()),
    );
    json!({ "device_seed": hex(&[0x33; 32]), "bodies": [first, second, third] })
}

fn v11(i: &Value) -> Value {
    let device = signer(i, "device_seed");
    let mut prev = String::new();
    let notices: Vec<Value> = i["bodies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|body| {
            let body = body.as_str().unwrap().as_bytes();
            let notice = parse_notice(body).unwrap();
            let input = notice_sig_input(body);
            let hash = notice_hash(body);
            let out = json!({
                "hash": hash,
                "follows": chain_ok(&prev, body),
                "sig_input": hex(&input),
                "sig": signed(&device, &input),
                "managers": notice.settings.managers,
            });
            prev = hash;
            out
        })
        .collect();
    json!({ "signature_pub": hex(&device.verifying_key().to_bytes()), "notices": notices })
}

fn v12_inputs() -> Value {
    let case = |instance: &str, audience: u8, generation: u32, compliance: bool, public: bool| {
        json!({
            "instance": instance,
            "audience": audience,
            "space_id": hex(&(0xa0..0xb0).collect::<Vec<u8>>()),
            "generation": generation,
            "compliance": compliance,
            "public": public,
            "compliance_key": if compliance { hex(&[0xc5; 32]) } else { String::new() },
        })
    };
    json!({ "cases": [
        case("chat.example", 1, 1, false, false),
        case("chat.example", 2, 7, true, true),
        case("xn--mnchen-3ya.example", 3, 65_536, false, true),
        case("chat.example", 1, 1, true, false),
    ] })
}

fn v12(i: &Value) -> Value {
    let bytes: Vec<String> = i["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let group = RChatGroup {
                instance: text(c, "instance").into(),
                audience: match number(c, "audience") {
                    1 => Audience::Dm,
                    2 => Audience::Everyone,
                    _ => Audience::Viewset,
                },
                space_id: unhex(text(c, "space_id")).unwrap().try_into().unwrap(),
                generation: u32::try_from(number(c, "generation")).unwrap(),
                compliance: c["compliance"].as_bool().unwrap(),
                public: c["public"].as_bool().unwrap(),
                compliance_key: unhex(text(c, "compliance_key")).unwrap(),
            };
            let bytes = group.encode();
            assert_eq!(RChatGroup::decode(&bytes), Ok(group));
            hex(&bytes)
        })
        .collect();
    json!({ "bytes": bytes })
}

fn v13_inputs() -> Value {
    let many: Vec<String> = (0..70).map(|i| format!("member{i:03}")).collect();
    json!({ "cases": [[], ["alice"], ["alice", "bob", "carol"], many] })
}

fn v13(i: &Value) -> Value {
    let hashes: Vec<String> = i["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|names| {
            let names: Vec<&str> = names
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_str().unwrap())
                .collect();
            assert!(names.is_sorted());
            viewset_hash(&names).unwrap()
        })
        .collect();
    json!({ "hashes": hashes })
}

type Vector = (&'static str, fn() -> Value, fn(&Value) -> Value);

const VECTORS: [Vector; 4] = [
    ("v10", v10_inputs, v10),
    ("v11", v11_inputs, v11),
    ("v12", v12_inputs, v12),
    ("v13", v13_inputs, v13),
];

#[test]
#[ignore = "writes the vector files"]
fn generate() {
    for (id, inputs, outputs) in VECTORS {
        let input = inputs();
        let vector = json!({ "id": id, "in": input, "out": outputs(&input) });
        std::fs::write(path(id), serde_json::to_vec_pretty(&vector).unwrap()).unwrap();
    }
}

#[test]
fn recorded_vectors_hold() {
    for (id, _, outputs) in VECTORS {
        let vector = read(id);
        assert_eq!(vector["id"], id);
        assert_eq!(outputs(&vector["in"]), vector["out"], "{id}");
    }
}

#[test]
fn recorded_notices_chain_and_change_managers() {
    let out = &read("v11")["out"]["notices"];
    assert!(out.as_array().unwrap().iter().all(|n| n["follows"] == true));
    assert_ne!(out[0]["managers"], out[1]["managers"]);
}
