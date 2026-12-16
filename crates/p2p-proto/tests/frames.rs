//! Frames, data frames, chunks and messages against `assets/p2p/frames.json`, which the
//! TypeScript client wrote.

mod common;

use common::{b64, flag, list, text, unhex};
use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::{b64u, hex};
use rchat_p2p_proto::frames::{self as f, Cipher, Reassembler};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../../assets/p2p/frames.json");

fn error(e: Option<f::FrameError>) -> Value {
    json!(e.map(f::FrameError::text))
}

/// The pattern the vectors fill messages with.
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
fn frames_and_messages_read_as_the_client_reads_them() {
    // One message holds a lone surrogate, which only a client's JSON reader takes.
    let v: Value = serde_json::from_str(&VECTORS.replace("\\ud800", "\\ufffd")).expect("vectors");
    let sizes = &v["sizes"];
    for (name, ours) in [
        ("header", f::HEADER),
        ("frame_max", f::FRAME_MAX),
        ("chunk_data", f::CHUNK_DATA),
        ("message_max", f::MESSAGE_MAX),
        ("wire_max", f::WIRE_MAX),
        ("handshake_max", f::HANDSHAKE_MAX),
        ("handshake_wire_max", f::HANDSHAKE_WIRE_MAX),
        ("caps_max", f::CAPS_MAX),
    ] {
        assert_eq!(sizes[name].as_u64(), Some(ours as u64), "{name}");
    }
    for t in list(&v["types"]) {
        let kind = t["type"].as_u64().unwrap() as u8;
        assert_eq!(f::known_frame(kind), flag(&t["known"]), "{kind}");
    }
    for fr in list(&v["frames"]) {
        let name = text(&fr["name"]);
        let len = fr["len"].as_u64().unwrap() as usize;
        // Frames past 64 bytes are listed by their header: the rest is not read.
        let raw = match fr["raw"].as_str() {
            Some(_) => b64(&fr["raw"]),
            None => {
                let mut raw = unhex(text(&fr["head"]));
                raw.resize(len, 0);
                raw
            }
        };
        assert_eq!(raw.len(), len, "{name}");
        assert_eq!(hex(&raw[..raw.len().min(5)]), text(&fr["head"]), "{name}");
        if fr["raw"].is_string() {
            assert_eq!(b64u(&sha256(&raw)), text(&fr["digest"]), "{name}");
        }
        match f::decode_frame(&raw) {
            Ok((kind, payload)) => {
                assert_eq!(fr["error"], Value::Null, "{name}");
                assert_eq!(fr["type"].as_u64(), Some(u64::from(kind)), "{name}");
                assert_eq!(
                    fr["payload_len"].as_u64(),
                    Some(payload.len() as u64),
                    "{name}"
                );
                assert_eq!(f::encode_frame(kind, payload), raw, "{name}");
            }
            Err(e) => assert_eq!(error(Some(e)), fr["error"], "{name}"),
        }
    }
    for g in list(&v["gcm"]) {
        let key: [u8; 32] = b64(&g["key"]).try_into().unwrap();
        let counter = g["counter"].as_u64().unwrap();
        let nonce = f::nonce_of(counter);
        assert_eq!(hex(&nonce), text(&g["nonce"]));
        let ct = f::gcm_seal(&key, &nonce, &b64(&g["pt"]));
        assert_eq!(ct, b64(&g["ct"]));
        assert_eq!(f::gcm_open(&key, &nonce, &ct), Some(b64(&g["opened"])));
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert_eq!(
            f::gcm_open(&key, &nonce, &bad).is_none(),
            flag(&g["tampered"])
        );
        let other = f::nonce_of(counter + 1);
        assert_eq!(
            f::gcm_open(&key, &other, &ct).is_none(),
            flag(&g["other_counter"])
        );
        let data = b64(&g["data"]);
        assert_eq!(f::data_payload(data[0], counter, &ct), data);
        if counter < 300 {
            let mut sealer = Cipher::new(key);
            let mut opener = Cipher::new(key);
            for _ in 0..counter {
                let (at, sealed) = sealer.seal(b"").unwrap();
                opener.open(at, &sealed).unwrap();
            }
            let (at, sealed) = sealer.seal(&b64(&g["pt"])).unwrap();
            assert_eq!((at, &sealed), (counter, &ct));
            assert_eq!(opener.open(at, &sealed).unwrap(), b64(&g["opened"]));
            assert_eq!(opener.open(at, &sealed), Err(f::FrameError::CounterReused));
        }
    }
    for d in list(&v["data"]) {
        let raw = unhex(text(&d["raw"]));
        let name = text(&d["name"]);
        match f::parse_data(&raw) {
            Ok((epoch, counter, ct)) => {
                assert_eq!(d["epoch"].as_u64(), Some(u64::from(epoch)), "{name}");
                assert_eq!(d["counter"].as_u64(), Some(counter), "{name}");
                assert_eq!(d["ct_len"].as_u64(), Some(ct.len() as u64), "{name}");
            }
            Err(e) => assert_eq!(error(Some(e)), d["error"], "{name}"),
        }
    }
    for c in list(&v["chunks"]) {
        let len = c["len"].as_u64().unwrap() as usize;
        let msg = pattern(c["seed"].as_u64().unwrap(), len);
        assert_eq!(b64u(&sha256(&msg)), text(&c["digest"]));
        let parts = f::chunk(&msg).unwrap();
        assert_eq!(parts.len() as u64, c["count"].as_u64().unwrap());
        let heads: Vec<String> = parts.iter().map(|p| hex(&p[..5])).collect();
        if !c["heads"].is_null() {
            assert_eq!(json!(heads), c["heads"]);
        }
        assert_eq!(heads.last().map(String::as_str), c["last_head"].as_str());
        assert_eq!(
            parts.last().unwrap().len() as u64,
            c["last_len"].as_u64().unwrap()
        );
        assert_eq!(b64u(&sha256(&parts.concat())), text(&c["parts_digest"]));
        let mut r = Reassembler::default();
        let mut whole = None;
        for p in &parts {
            whole = r.push(p).unwrap();
        }
        assert_eq!(whole.as_deref() == Some(&msg[..]), flag(&c["whole"]));
    }
    for r in list(&v["reassembly"]) {
        let name = text(&r["name"]);
        let mut re = match r["max"].as_u64() {
            Some(max) => Reassembler::new(max as usize),
            None => Reassembler::default(),
        };
        let mut outs: Vec<Value> = Vec::new();
        let mut failed = None;
        for p in list(&r["parts"]) {
            match re.push(&unhex(text(p))) {
                Ok(out) => outs.push(json!(out.map(|o| hex(&o)))),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        assert_eq!(json!(outs), r["out"], "{name}");
        assert_eq!(error(failed), r["error"], "{name}");
    }
    for m in list(&v["messages"])
        .iter()
        .filter(|m| !text(&m["text"]).contains("\\ufffd"))
    {
        assert_eq!(
            m["text"].as_str().unwrap().as_bytes(),
            unhex(text(&m["bytes"]))
        );
    }
    for t in list(&v["texts"]) {
        let bytes = unhex(text(&t["bytes"]));
        match f::decode_message(&bytes) {
            Ok(m) => {
                assert_eq!(t["error"], Value::Null, "{}", t["text"]);
                assert_eq!(m["t"], t["msg"]["t"], "{}", t["text"]);
            }
            Err(e) => assert_eq!(error(Some(e)), t["error"], "{}", t["text"]),
        }
    }
    for c in list(&v["caps"]) {
        let x = c["x"].get("value");
        assert_eq!(json!(f::read_caps(x)), c["caps"], "{}", c["x"]);
    }
}
