//! The recorded vectors: every output is worked out again from the inputs in the files, which the
//! client's own implementation checks too.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes128Gcm, Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::Suite;
use rchat_crypto::hpke;
use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey};
use rchat_crypto::sig::SigningKey;
use rchat_e2ee::codec::{
    Audience, Kind, RChatGroup, account_bytes, aek_bytes, backup_pubs_bytes, bind_bytes,
    cert_bytes, hex, replace_bytes, revoke_bytes, rotate_bytes, unhex, viewset_hash,
};
use rchat_e2ee::derive::{
    FILE_CHUNK, SasSide, call_secret, call_sig_input, file_chunks, fingerprint, frame_id,
    frame_key, header_info, item_key, open_file, open_item, phrase_key, safety_number, sas_bytes,
    sas_commit, sas_emoji, sas_mac, sas_mac_key, sas_shared, sas_start_bytes, sas_transcript,
    seal_file, seal_item,
};
use rchat_e2ee::envelope::{
    Aad, Envelope, Row, content_key, frank, open, scope_secret, seal, sig_input, sig_len,
};
use rchat_e2ee::ephemeral::{TIMERS, delete_at, step, timer_key};
use rchat_e2ee::notice::{Pad, chain_ok, notice_hash, notice_sig_input, parse_notice};
use serde_json::{Value, json};
use sha2::Digest as _;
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

/// The hybrid signing key of a seed, as devices and account keys are.
fn signer(v: &Value, key: &str) -> SigningKey {
    SigningKey::from_seed(Suite::H1, &key32(v, key))
}

fn public(key: &SigningKey) -> Vec<u8> {
    key.verifying_key().encode()
}

fn signed(key: &SigningKey, bytes: &[u8]) -> String {
    let sig = key.sign(bytes).encode();
    assert!(rchat_e2ee::profile::verify(&public(key), bytes, &sig));
    hex(&sig)
}

/// The account recovery key of a phrase: a bare Ed25519 key that signs bare.
fn recovery(seed: &[u8]) -> SigningKey {
    SigningKey::from_seed(Suite::C1, &purpose_key(seed, "account"))
}

fn bare_signed(key: &SigningKey, bytes: &[u8]) -> String {
    let sig = key.sign(bytes);
    assert!(key.verifying_key().verify(bytes, &sig).is_ok());
    hex(sig.raw())
}

fn v1_inputs() -> Value {
    json!({
        "content_secret": hex(&(0..32).collect::<Vec<u8>>()),
        "scope": "c:42",
        "sender_leaf": 3,
    })
}

fn v1(i: &Value) -> Value {
    let scope = scope_secret(&key32(i, "content_secret"), text(i, "scope")).unwrap();
    let leaf = u32::try_from(number(i, "sender_leaf")).unwrap();
    json!({ "scope_secret": hex(&scope), "content_key": hex(&content_key(&scope, leaf).unwrap()) })
}

fn place(group_id: &[u8], timer: u64, window: u64) -> Value {
    json!({
        "group_id": hex(group_id),
        "epoch": 7,
        "sender_leaf": 3,
        "timer": timer,
        "window": window,
        "row": 1,
        "scope": "c:42",
        "thread_root": 0,
        "target": 0,
    })
}

fn aad_of(c: &Value) -> Vec<u8> {
    let small = |key| u32::try_from(number(c, key)).unwrap();
    Aad {
        group_id: &unhex(text(c, "group_id")).unwrap(),
        epoch: number(c, "epoch"),
        sender_leaf: small("sender_leaf"),
        timer: small("timer"),
        window: small("window"),
        row: Row::from_byte(u8::try_from(number(c, "row")).unwrap()).unwrap(),
        scope: text(c, "scope"),
        thread_root: number(c, "thread_root"),
        target: number(c, "target"),
    }
    .encode()
}

fn inner_text(exp: u64) -> String {
    json!({
        "v": 1,
        "k": "msg",
        "id": hex(&[0xab; 16]),
        "ts": 1_700_000_000_000u64,
        "from": { "u": "alice", "d": "000102030405060708090a0b0c0d0e0f" },
        "exp": exp,
        "fk": URL_SAFE_NO_PAD.encode([0x5a; 32]),
        "text": "Hello \u{1F44B}",
        "mentions": [],
        "group_mentions": [],
        "spoiler": false,
    })
    .to_string()
}

fn v2_inputs() -> Value {
    let group = [0x61; 16];
    let case = |root: [u8; 32], timer, window, pad: &str| {
        let mut c = place(&group, timer, window);
        c["root"] = json!(hex(&root));
        c["nonce"] = json!(hex(&[0x0c; 12]));
        c["inner"] = json!(inner_text(timer));
        c["device_seed"] = json!(hex(&[0x33; 32]));
        c["pad"] = json!(pad);
        c
    };
    let content: [u8; 32] = std::array::from_fn(|i| i as u8);
    let mut window_key = timer_key(&[0x77; 32], 3_600).unwrap();
    for _ in 0..5 {
        window_key = step(&window_key).unwrap();
    }
    json!({ "cases": [
        case(content, 0, 0, "standard"),
        case(window_key, 3_600, 5, "standard"),
        case(content, 0, 0, "large"),
        case(content, 0, 0, "off"),
    ] })
}

fn pad_of(name: &str) -> Pad {
    match name {
        "standard" => Pad::Standard,
        "large" => Pad::Large,
        _ => Pad::Off,
    }
}

fn v2(i: &Value) -> Value {
    let cases: Vec<Value> = i["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let small = |key| u32::try_from(number(c, key)).unwrap();
            let aad = aad_of(c);
            let inner = text(c, "inner").as_bytes();
            let device = signer(c, "device_seed");
            let sig = device.sign(&sig_input(&aad, inner)).encode();
            let scope = scope_secret(&key32(c, "root"), text(c, "scope")).unwrap();
            let key = content_key(&scope, small("sender_leaf")).unwrap();
            let nonce: [u8; 12] = unhex(text(c, "nonce")).unwrap().try_into().unwrap();
            let ciphertext = seal(&key, nonce, &aad, inner, &sig, pad_of(text(c, "pad"))).unwrap();
            assert_eq!(
                open(&key, &nonce, &aad, &ciphertext, sig_len(&public(&device))),
                Ok((inner.to_vec(), sig.clone()))
            );
            let mut plaintext = u32::try_from(inner.len()).unwrap().to_be_bytes().to_vec();
            plaintext.extend_from_slice(inner);
            plaintext.extend_from_slice(&sig);
            plaintext.resize(ciphertext.len() - 16, 0);
            let envelope = Envelope {
                group_id: unhex(text(c, "group_id")).unwrap(),
                epoch: number(c, "epoch"),
                sender_leaf: small("sender_leaf"),
                timer: small("timer"),
                window: small("window"),
                nonce,
                ciphertext,
            };
            let bytes = envelope.encode();
            assert_eq!(Envelope::decode(&bytes), Ok(envelope));
            json!({
                "aad": hex(&aad),
                "sig": hex(&sig),
                "plaintext": hex(&plaintext),
                "envelope": hex(&bytes),
                "base64": URL_SAFE_NO_PAD.encode(&bytes),
            })
        })
        .collect();
    json!({ "cases": cases })
}

fn v3_inputs() -> Value {
    let mut edit = place(&[0x61; 16], 3_600, 5);
    edit["row"] = json!(2);
    edit["thread_root"] = json!(1_000);
    edit["target"] = json!(1_234);
    let case = |mut c: Value, exp| {
        c["fk"] = json!(hex(&[0x5a; 32]));
        c["inner"] = json!(inner_text(exp));
        c
    };
    json!({ "cases": [case(place(&[0x61; 16], 0, 0), 0), case(edit, 3_600)] })
}

fn v3(i: &Value) -> Value {
    let franks: Vec<String> = i["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| frank(&key32(c, "fk"), &aad_of(c), text(c, "inner").as_bytes()))
        .collect();
    json!({ "franks": franks })
}

fn v16_inputs() -> Value {
    json!({
        "ephemeral_root": hex(&(0x80..0xa0).collect::<Vec<u8>>()),
        "start": 1_700_000_000u64,
        "timers": TIMERS,
        "windows": 4,
    })
}

fn v16(i: &Value) -> Value {
    let root = key32(i, "ephemeral_root");
    let start = number(i, "start");
    let timers: Vec<Value> = i["timers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let timer = u32::try_from(t.as_u64().unwrap()).unwrap();
            let mut key = timer_key(&root, timer).unwrap();
            let windows: Vec<Value> = (0..u32::try_from(number(i, "windows")).unwrap())
                .map(|w| {
                    let opens = start + u64::from(w) * u64::from(timer);
                    let row = json!({
                        "key": hex(&key),
                        "delete_at": delete_at(start, timer, w, opens),
                        "delete_at_derived_early": delete_at(start, timer, w, start),
                    });
                    key = step(&key).unwrap();
                    row
                })
                .collect();
            json!({ "timer": timer, "windows": windows })
        })
        .collect();
    json!({ "timers": timers })
}

fn v10_inputs() -> Value {
    json!({
        "aek_seed": hex(&[0x11; 32]),
        "new_aek_seed": hex(&[0x22; 32]),
        "device_seed": hex(&[0x33; 32]),
        "history_seed": hex(&(0x40..0x60).collect::<Vec<u8>>()),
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
    let signature_pub = public(&device);
    let history_pub = DecapsulationKey::from_seed(Suite::H1, &key32(i, "history_seed"))
        .encapsulation_key()
        .encode();
    let seq = |key| u32::try_from(number(i, key)).unwrap();
    let cert = cert_bytes(
        Kind::Device,
        user,
        id,
        &signature_pub,
        &history_pub,
        number(i, "issued_at"),
        seq("identity_seq"),
    )
    .unwrap();
    let account =
        account_bytes(user, i["approved_only"].as_bool().unwrap(), number(i, "at")).unwrap();
    let revoke = revoke_bytes(user, id, number(i, "at")).unwrap();
    let rotate = rotate_bytes(user, &public(&aek), &public(&new_aek), seq("new_seq")).unwrap();
    let bind = bind_bytes(user, id, text(i, "nonce")).unwrap();
    let replace = replace_bytes(user, id, text(i, "new_device_id")).unwrap();
    json!({
        "aek_pub": hex(&public(&aek)),
        "new_aek_pub": hex(&public(&new_aek)),
        "signature_pub": hex(&signature_pub),
        "history_pub": hex(&history_pub),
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
    json!({ "signature_pub": hex(&public(&device)), "notices": notices })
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
            "compliance_key": if compliance {
                hex(&SigningKey::from_seed(Suite::H1, &[0xc5; 32]).verifying_key().encode())
            } else {
                String::new()
            },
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

fn v4_inputs() -> Value {
    json!({ "cases": [
        { "a": "alice", "a_seed": hex(&[0x11; 32]), "b": "bob", "b_seed": hex(&[0x22; 32]) },
        { "a": "Zed", "a_seed": hex(&(0..32).collect::<Vec<u8>>()), "b": "amy", "b_seed": hex(&(32..64).collect::<Vec<u8>>()) },
    ] })
}

fn v4(i: &Value) -> Value {
    let out: Vec<Value> = i["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let (a, b) = (public(&signer(c, "a_seed")), public(&signer(c, "b_seed")));
            json!({
                "a_aek": hex(&a),
                "b_aek": hex(&b),
                "a_fingerprint": fingerprint(&a, text(c, "a")),
                "b_fingerprint": fingerprint(&b, text(c, "b")),
                "safety_number": safety_number((text(c, "a"), &a), (text(c, "b"), &b)),
            })
        })
        .collect();
    json!({ "cases": out })
}

fn v5_inputs() -> Value {
    json!({
        "a_secret": hex(&[0x0a; 32]),
        "b_secret": hex(&[0x0b; 32]),
        "txn": hex(&(0..16).collect::<Vec<u8>>()),
        "a_user": "alice",
        "a_device": "0123456789abcdef0123456789abcdef",
        "b_user": "bob",
        "b_device": "fedcba9876543210fedcba9876543210",
        "a_aek": hex(&[0x11; 32]),
        "a_signature_pub": hex(&[0x12; 32]),
        "b_aek": hex(&[0x21; 32]),
        "b_signature_pub": hex(&[0x22; 32]),
    })
}

fn v5(i: &Value) -> Value {
    let (a_sk, b_sk) = (key32(i, "a_secret"), key32(i, "b_secret"));
    let a_pub = x25519_dalek::x25519(a_sk, x25519_dalek::X25519_BASEPOINT_BYTES);
    let b_pub = x25519_dalek::x25519(b_sk, x25519_dalek::X25519_BASEPOINT_BYTES);
    let txn: [u8; 16] = unhex(text(i, "txn")).unwrap().try_into().unwrap();
    let start = sas_start_bytes(&txn, text(i, "a_user"), text(i, "a_device")).unwrap();
    let a = SasSide {
        username: text(i, "a_user"),
        device: text(i, "a_device"),
        eph_pub: &a_pub,
    };
    let b = SasSide {
        username: text(i, "b_user"),
        device: text(i, "b_device"),
        eph_pub: &b_pub,
    };
    let t = sas_transcript(&txn, &a, &b).unwrap();
    let shared = sas_shared(&a_sk, &b_pub);
    assert_eq!(shared, sas_shared(&b_sk, &a_pub));
    let sas = sas_bytes(&shared, &txn, &t);
    let k = sas_mac_key(&shared, &txn, &t).unwrap();
    let mac = |label: &str, key: &str| hex(&sas_mac(&k, label, &key32(i, key)).unwrap());
    json!({
        "a_eph_pub": hex(&a_pub),
        "b_eph_pub": hex(&b_pub),
        "start_bytes": hex(&start),
        "commit": hex(&sas_commit(&a_pub, &start)),
        "transcript": hex(&t),
        "sas": hex(&sas),
        "emoji": sas_emoji(&sas).to_vec(),
        "mac_key": hex(&k),
        "a_mac_aek": mac("aek", "a_aek"),
        "a_mac_device": mac("device", "a_signature_pub"),
        "b_mac_aek": mac("aek", "b_aek"),
        "b_mac_device": mac("device", "b_signature_pub"),
    })
}

fn v14_inputs() -> Value {
    json!({ "key": hex(&[0x33; 32]), "prefix": hex(&(1..9).collect::<Vec<u8>>()), "size": 150_000 })
}

fn v14_file(size: u64) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

fn v14(i: &Value) -> Value {
    let key = key32(i, "key");
    let prefix: [u8; 8] = unhex(text(i, "prefix")).unwrap().try_into().unwrap();
    let size = number(i, "size");
    let data = v14_file(size);
    let sealed = seal_file(&key, &prefix, &data).unwrap();
    assert_eq!(open_file(&key, &prefix, &sealed, size).unwrap(), data);
    let chunks: Vec<String> = sealed
        .chunks(FILE_CHUNK + 16)
        .map(|c| hex(&sha2::Sha256::digest(c)))
        .collect();
    assert_eq!(chunks.len() as u64, file_chunks(size));
    json!({
        "padded": file_chunks(size) * FILE_CHUNK as u64,
        "sealed_size": sealed.len(),
        "file_sha256": hex(&sha2::Sha256::digest(&data)),
        "chunk_sha256": chunks,
        "head": hex(&sealed[..32]),
    })
}

// The BIP39 seed of "abandon" x 11 and "about", with an empty passphrase.
const PHRASE_SEED: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc19a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";

fn purpose_key(seed: &[u8], purpose: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(&[]), seed)
        .expand(format!("rchat-{purpose}-v1").as_bytes(), &mut out)
        .unwrap();
    out
}

fn v7_inputs() -> Value {
    json!({ "seed": PHRASE_SEED })
}

fn v7(i: &Value) -> Value {
    let seed = unhex(text(i, "seed")).unwrap();
    let root = purpose_key(&seed, "e2ee");
    let (phrase_seed, phrase_pub) = phrase_key(&root).unwrap();
    json!({
        "e2ee_root": hex(&root),
        "phrase_seed": hex(&phrase_seed),
        "phrase_pub": hex(&phrase_pub),
        "recovery_pub": hex(&recovery(&seed).verifying_key().raw()),
    })
}

fn v8_header(identity_seed: &[u8; 32]) -> String {
    json!({
        "v": 1,
        "identity_sk": URL_SAFE_NO_PAD.encode(identity_seed),
        "identity_seq": 2,
        "items_keys": [
            { "version": 3, "key": URL_SAFE_NO_PAD.encode([0x23; 32]) },
            { "version": 1, "key": URL_SAFE_NO_PAD.encode([0x21; 32]) },
        ],
    })
    .to_string()
}

fn v8_inputs() -> Value {
    let seed = unhex(PHRASE_SEED).unwrap();
    let (_, phrase_pub) = phrase_key(&purpose_key(&seed, "e2ee")).unwrap();
    let identity_seed = [0x42; 32];
    let plain = v8_header(&identity_seed);
    let info = header_info("alice", 3).unwrap();
    let key = EncapsulationKey::decode(&phrase_pub).unwrap();
    let sealed = hpke::seal(&key, &info, &[], plain.as_bytes()).unwrap();
    json!({
        "seed": PHRASE_SEED,
        "username": "alice",
        "version": 3,
        "identity_seed": hex(&identity_seed),
        "identity_seq": 2,
        "header": plain,
        "sealed": hex(&sealed),
    })
}

fn v8(i: &Value) -> Value {
    let seed = unhex(text(i, "seed")).unwrap();
    let (phrase_seed, phrase_pub) = phrase_key(&purpose_key(&seed, "e2ee")).unwrap();
    let sk = DecapsulationKey::from_seed(Suite::H1, &phrase_seed);
    let identity = signer(i, "identity_seed");
    let identity_pub = public(&identity);
    let username = text(i, "username");
    let version = u32::try_from(number(i, "version")).unwrap();
    let seq = u32::try_from(number(i, "identity_seq")).unwrap();
    let info = header_info(username, version).unwrap();
    let opened = hpke::open(&sk, &info, &[], &unhex(text(i, "sealed")).unwrap()).unwrap();
    let pubs = backup_pubs_bytes(username, version, &phrase_pub).unwrap();
    let vouched = aek_bytes(username, &identity_pub, seq).unwrap();
    json!({
        "info": hex(&info),
        "opened": String::from_utf8(opened).unwrap(),
        "identity_pub": hex(&identity_pub),
        "pubs_bytes": hex(&pubs),
        "pubs_sig": signed(&identity, &pubs),
        "aek_bytes": hex(&vouched),
        "aek_sig": bare_signed(&recovery(&seed), &vouched),
    })
}

fn v9_inputs() -> Value {
    json!({
        "items_key": hex(&[0x23; 32]),
        "username": "alice",
        "kind": "epochs",
        "item": format!("{}:0", hex(&[0xab; 16])),
        "version": 3,
        "nonce": hex(&(0..12).collect::<Vec<u8>>()),
        "plain": "{\"v\":1}",
    })
}

fn v9(i: &Value) -> Value {
    let key = item_key(
        &key32(i, "items_key"),
        text(i, "username"),
        text(i, "kind"),
        text(i, "item"),
        u32::try_from(number(i, "version")).unwrap(),
    )
    .unwrap();
    let nonce: [u8; 12] = unhex(text(i, "nonce")).unwrap().try_into().unwrap();
    let sealed = seal_item(&key, &nonce, text(i, "plain").as_bytes()).unwrap();
    assert_eq!(
        open_item(&key, &sealed).unwrap(),
        text(i, "plain").as_bytes()
    );
    json!({ "item_key": hex(&key), "sealed": hex(&sealed) })
}

#[test]
fn backup_parts_bind_their_inputs() {
    let seed = unhex(PHRASE_SEED).unwrap();
    assert_eq!(
        hex(&purpose_key(&seed, "e2ee")),
        "280ac01dfeb277eb8e522fa262ad6b861d799c0be8de0c134d1d1cce41548374"
    );
    let (phrase_seed, _) = phrase_key(&purpose_key(&seed, "e2ee")).unwrap();
    let sk = DecapsulationKey::from_seed(Suite::H1, &phrase_seed);
    let i = v8_inputs();
    let sealed = unhex(text(&i, "sealed")).unwrap();
    assert!(hpke::open(&sk, &header_info("alice", 4).unwrap(), &[], &sealed).is_err());
    assert!(hpke::open(&sk, &header_info("bob", 3).unwrap(), &[], &sealed).is_err());
    let key = item_key(&[0x23; 32], "alice", "epochs", "g:0", 3).unwrap();
    assert_ne!(
        key,
        item_key(&[0x23; 32], "alice", "epochs", "g:0", 2).unwrap()
    );
    assert_ne!(
        key,
        item_key(&[0x23; 32], "alice", "trust", "g:0", 3).unwrap()
    );
    let sealed = seal_item(&key, &[7; 12], b"x").unwrap();
    let other = item_key(&[0x24; 32], "alice", "epochs", "g:0", 3).unwrap();
    assert!(open_item(&other, &sealed).is_err());
    assert!(open_item(&key, &sealed[..sealed.len() - 1]).is_err());
}

#[test]
fn files_open_only_as_sealed() {
    let i = v14_inputs();
    let key = key32(&i, "key");
    let prefix: [u8; 8] = unhex(text(&i, "prefix")).unwrap().try_into().unwrap();
    let data = v14_file(150_000);
    let sealed = seal_file(&key, &prefix, &data).unwrap();
    let step = FILE_CHUNK + 16;
    let mut swapped = sealed.clone();
    swapped[..step].copy_from_slice(&sealed[step..2 * step]);
    swapped[step..2 * step].copy_from_slice(&sealed[..step]);
    assert!(open_file(&key, &prefix, &swapped, 150_000).is_err());
    assert!(open_file(&key, &prefix, &sealed[..sealed.len() - 1], 150_000).is_err());
    assert!(open_file(&key, &prefix, &sealed[..2 * step], 100_000).is_err());
    assert!(open_file(&key, &prefix, &sealed, 150_000).is_ok());
    assert_eq!(seal_file(&key, &prefix, &[]).unwrap().len(), step);
}

fn v15_inputs() -> Value {
    let group = hex(&[0xab; 16]);
    let secret = URL_SAFE_NO_PAD.encode([0x42; 32]);
    json!({
        "passphrase": "correct horse battery",
        "tag": "rchat-e2ee-keys1\u{0}",
        "kdf": { "alg": "argon2id", "m": 65_536, "t": 3, "p": 1 },
        "salt": URL_SAFE_NO_PAD.encode((0..16).collect::<Vec<u8>>()),
        "iv": URL_SAFE_NO_PAD.encode((16..28).collect::<Vec<u8>>()),
        "plain": format!(
            "{{\"v\":1,\"username\":\"alice\",\"epochs\":[{{\"v\":1,\"group\":\"{group}\",\"from\":4,\"to\":4,\"epochs\":[{{\"s\":\"{secret}\",\"start\":100,\"end\":200}}]}}],\"trust\":[]}}"
        ),
    })
}

fn v15(i: &Value) -> Value {
    let kdf = &i["kdf"];
    let (m, t, p) = (number(kdf, "m"), number(kdf, "t"), number(kdf, "p"));
    let salt = text(i, "salt");
    let params = Params::new(
        u32::try_from(m).unwrap(),
        u32::try_from(t).unwrap(),
        u32::try_from(p).unwrap(),
        Some(32),
    )
    .unwrap();
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(
            text(i, "passphrase").as_bytes(),
            &URL_SAFE_NO_PAD.decode(salt).unwrap(),
            &mut key,
        )
        .unwrap();
    let aad = format!(
        "{}{{\"kdf\":{{\"alg\":\"argon2id\",\"m\":{m},\"p\":{p},\"t\":{t}}},\"salt\":\"{salt}\",\"v\":1}}",
        text(i, "tag")
    );
    let iv = URL_SAFE_NO_PAD.decode(text(i, "iv")).unwrap();
    let ct = Aes256Gcm::new(&key.into())
        .encrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: text(i, "plain").as_bytes(),
                aad: aad.as_bytes(),
            },
        )
        .unwrap();
    json!({ "key": hex(&key), "aad": aad, "ct": URL_SAFE_NO_PAD.encode(ct) })
}

// Each row: name, epoch (300 or 301, with its call root), mode_seq, leaf, source, instance byte,
// and the id and key the spec prints.
type V6Row = (&'static str, u64, u32, u32, u8, u8, u64, &'static str);

const V6_ROWS: [V6Row; 15] = [
    (
        "v6",
        300,
        0,
        3,
        1,
        1,
        196_908,
        "3b50f4d950c61c0f0f630ca99703db71",
    ),
    (
        "v6b audio",
        301,
        0,
        3,
        1,
        1,
        196_909,
        "9706877689c9bf7fb64d85766328cee0",
    ),
    (
        "v6b share",
        301,
        0,
        3,
        3,
        2,
        197_421,
        "69cda7eac4125c44d9464d449c0f16f0",
    ),
    (
        "v6d audio",
        300,
        1,
        3,
        1,
        1,
        229_676,
        "91d4a4d8ec3c2e248de37e5328f1aadf",
    ),
    (
        "v6d share",
        300,
        1,
        3,
        3,
        2,
        230_188,
        "97f197865b8f44042a8504e44da45528",
    ),
    (
        "v6e audio",
        300,
        2,
        3,
        1,
        1,
        196_908,
        "d95b01d41fd77ede2c7bcc06ecd667a7",
    ),
    (
        "v6e camera",
        300,
        2,
        3,
        2,
        2,
        197_164,
        "5e79c7a91eb5345b60d9a08bf3e245fb",
    ),
    (
        "v6e share",
        300,
        2,
        3,
        3,
        3,
        197_420,
        "d1c1a792f517f329d6c4e6d5021af258",
    ),
    (
        "v6f",
        300,
        0,
        3,
        1,
        4,
        196_908,
        "058e1624ea472123e25e59f6110475ee",
    ),
    (
        "v6g",
        300,
        0,
        3,
        1,
        5,
        196_908,
        "5e6ff858a55582405c9fe50b2e72ba27",
    ),
    (
        "v6h tab 1",
        300,
        0,
        3,
        1,
        6,
        196_908,
        "55310aa03a6325eb4184a3f8ec329103",
    ),
    (
        "v6h tab 2",
        300,
        0,
        3,
        1,
        7,
        196_908,
        "25a04cb2dc00467fa330ebfaa28814f3",
    ),
    (
        "v6i",
        300,
        0,
        3,
        1,
        8,
        196_908,
        "fd139fb3f5228269f5655f24f3c04834",
    ),
    (
        "v6j",
        300,
        0,
        3,
        1,
        9,
        196_908,
        "137bcb0f8c9a6e7101b15d82c81cba25",
    ),
    ("v6c", 255, 1, (1 << 24) - 1, 4, 0, 1_099_511_596_287, ""),
];

fn v6_inputs() -> Value {
    let rows: Vec<Value> = V6_ROWS
        .iter()
        .map(|(name, epoch, mode_seq, leaf, source, instance, ..)| {
            json!({
                "name": name, "epoch": epoch, "mode_seq": mode_seq, "leaf": leaf,
                "source": source, "instance": hex(&[*instance; 12]),
            })
        })
        .collect();
    json!({
        "call_root_300": hex(&(0x00..0x20).collect::<Vec<u8>>()),
        "call_root_301": hex(&(0x20..0x40).collect::<Vec<u8>>()),
        "scope": "c:42",
        "call_id": hex(&(0xa0..0xb0).collect::<Vec<u8>>()),
        "rows": rows,
        "frame_payload": hex(&(0x00..0x10).collect::<Vec<u8>>()),
        "frame_counters": [0, 300],
    })
}

fn quic(n: u64) -> Vec<u8> {
    match n {
        0..64 => vec![u8::try_from(n).unwrap()],
        64..16_384 => (u16::try_from(n).unwrap() | 0x4000).to_be_bytes().to_vec(),
        16_384..0x4000_0000 => (u32::try_from(n).unwrap() | 0x8000_0000)
            .to_be_bytes()
            .to_vec(),
        _ => (n | 0xc000_0000_0000_0000).to_be_bytes().to_vec(),
    }
}

fn v6(i: &Value) -> Value {
    let call_id: [u8; 16] = unhex(text(i, "call_id")).unwrap().try_into().unwrap();
    let scope = text(i, "scope");
    let root = |epoch: u64| {
        key32(
            i,
            if epoch == 301 {
                "call_root_301"
            } else {
                "call_root_300"
            },
        )
    };
    let rows: Vec<Value> = i["rows"]
        .as_array()
        .unwrap()
        .iter()
        .zip(V6_ROWS)
        .map(|(r, (name, .., want_id, want_key))| {
            let epoch = number(r, "epoch");
            let mode_seq = u32::try_from(number(r, "mode_seq")).unwrap();
            let leaf = u32::try_from(number(r, "leaf")).unwrap();
            let source = u8::try_from(number(r, "source")).unwrap();
            let instance: [u8; 12] = unhex(text(r, "instance")).unwrap().try_into().unwrap();
            let id = frame_id(leaf, mode_seq, source, epoch);
            assert_eq!(id, want_id, "{name}");
            let secret = call_secret(&root(epoch), scope, &call_id, mode_seq).unwrap();
            let key = hex(&frame_key(&secret, leaf, source, &instance).unwrap());
            if !want_key.is_empty() {
                assert_eq!(key, want_key, "{name}");
            }
            json!({ "name": name, "id": id, "key": key })
        })
        .collect();
    let secret = hex(&call_secret(&root(300), scope, &call_id, 0).unwrap());
    assert_eq!(
        secret,
        "cb062387e05f7c434606f21f94ebdba7003ba5b8cecd671f0a6db9c473a91143"
    );
    let key: [u8; 16] = unhex(text(&rows[0], "key")).unwrap().try_into().unwrap();
    let payload = unhex(text(i, "frame_payload")).unwrap();
    let frames: Vec<Value> = i["frame_counters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let counter = c.as_u64().unwrap();
            let mut header = vec![1u8];
            header.extend(quic(number(&rows[0], "id")));
            header.extend([1u8; 12]);
            header.extend(quic(counter));
            let mut nonce = [0u8; 12];
            nonce[4..].copy_from_slice(&counter.to_be_bytes());
            let sealed = Aes128Gcm::new(&key.into())
                .encrypt(
                    Nonce::from_slice(&nonce),
                    Payload { msg: &payload, aad: &header },
                )
                .unwrap();
            json!({ "counter": counter, "header": hex(&header), "nonce": hex(&nonce), "sealed": hex(&sealed) })
        })
        .collect();
    assert_eq!(
        text(&frames[1], "sealed"),
        "8608d3c63df364e459e2be7d6585d9c925c43446adf531b1567dacea60e67d71"
    );
    json!({ "call_secret_300_0": secret, "rows": rows, "frames": frames })
}

fn v17_inputs() -> Value {
    let head = r#""call_id":"a0a1a2a3a4a5a6a7a8a9aaabacadaeaf","scope":"d:7","device":"0123456789abcdef0123456789abcdef","ts":1700000000000"#;
    let bodies = [
        r#""kind":"start","mode":"e2ee""#,
        r#""kind":"offer","mode":"e2ee","dm_id":7,"to":"bob","nonce":"b0b1b2b3b4b5b6b7b8b9babbbcbdbebf","exp":1700000060000"#,
        r#""kind":"answer","mode":"e2ee","dm_id":7,"to":"alice","offer_nonce":"b0b1b2b3b4b5b6b7b8b9babbbcbdbebf""#,
        r#""kind":"state","mode_seq":1,"mode":"e2ee","proof":null"#,
        r#""kind":"encrypted","mode_seq":1"#,
        r#""kind":"rekey","mode_seq":2"#,
        r#""kind":"plain","reason":"chosen","mode_seq":2"#,
        r#""kind":"ack_plain","plain_device":"fedcba9876543210fedcba9876543210","plain_seq":7"#,
        r#""kind":"heartbeat""#,
    ];
    let bodies: Vec<String> = bodies
        .iter()
        .enumerate()
        .map(|(seq, b)| format!(r#"{{"v":1,{b},{head},"seq":{seq}}}"#))
        .collect();
    json!({ "device_sk": hex(&[0x17; 32]), "bodies": bodies })
}

fn v17(i: &Value) -> Value {
    let key = signer(i, "device_sk");
    let frames: Vec<Value> = i["bodies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let input = call_sig_input(b.as_str().unwrap()).unwrap();
            json!({ "input": hex(&input), "sig": signed(&key, &input) })
        })
        .collect();
    json!({ "signature_pub": hex(&public(&key)), "frames": frames })
}

type Vector = (&'static str, fn() -> Value, fn(&Value) -> Value);

const VECTORS: [Vector; 17] = [
    ("v17", v17_inputs, v17),
    ("v6", v6_inputs, v6),
    ("v15", v15_inputs, v15),
    ("v7", v7_inputs, v7),
    ("v8", v8_inputs, v8),
    ("v9", v9_inputs, v9),
    ("v14", v14_inputs, v14),
    ("v4", v4_inputs, v4),
    ("v5", v5_inputs, v5),
    ("v1", v1_inputs, v1),
    ("v2", v2_inputs, v2),
    ("v3", v3_inputs, v3),
    ("v16", v16_inputs, v16),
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
