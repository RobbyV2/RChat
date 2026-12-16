//! What the vector tests share: the vectors' fixed keys and their forms of bytes.
#![allow(dead_code)]

use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::from_b64u;
use rchat_p2p_proto::keys::KeyPair;
use serde_json::Value;

/// The key pair the vectors name `name`.
pub fn key(name: &str) -> KeyPair {
    KeyPair::from_seed(sha256(format!("rchat-p2p-vector {name}").as_bytes()))
}

pub fn id(name: &str) -> String {
    key(name).id()
}

pub fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

pub fn b64(v: &Value) -> Vec<u8> {
    from_b64u(v.as_str().expect("text")).expect("base64url")
}

pub fn text(v: &Value) -> &str {
    v.as_str().expect("text")
}

pub fn list(v: &Value) -> &Vec<Value> {
    v.as_array().expect("a list")
}

pub fn flag(v: &Value) -> bool {
    v.as_bool().expect("a flag")
}

pub const AT: i64 = 1_762_400_000_000;
