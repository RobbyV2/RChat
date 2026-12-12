//! Sealed list cursors and plugin account keys.
//!
//! A cursor is deterministic authenticated encryption of a list position (SIV style over
//! HMAC-SHA-256): `tag = MAC(scope, position)[..16]`, `cipher = position XOR PRF(tag)[..8]`,
//! sent as 48 hex characters. It names no id, can't be forged or moved to another list or
//! viewer (`scope` holds both), and the same position always gives the same bytes, so a
//! world with a hidden place and one without it answer identically (`uniform`).
//!
//! An account key is `HMAC(HMAC(secret, "account-key" | plugin), account id)`: stable for an
//! account, different for every plugin, never reused when a username is registered again,
//! and silent about creation order.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type H = Hmac<Sha256>;

fn authenticator(key: &[u8], parts: &[&[u8]]) -> H {
    let mut m = <H as KeyInit>::new_from_slice(key).expect("any key length");
    for p in parts {
        m.update(&(p.len() as u32).to_be_bytes());
        m.update(p);
    }
    m
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    authenticator(key, parts).finalize().into_bytes().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

pub fn seal_cursor(key: &[u8], scope: &str, position: i64) -> String {
    let p = position.to_be_bytes();
    let tag = mac(key, &[b"cursor-tag", scope.as_bytes(), &p]);
    let pad = mac(key, &[b"cursor-pad", &tag[..16]]);
    let mut out = tag[..16].to_vec();
    out.extend(p.iter().zip(&pad[..8]).map(|(a, b)| a ^ b));
    hex(&out)
}

/// The position a cursor names, if it was sealed for this `scope` with this key.
pub fn open_cursor(key: &[u8], scope: &str, cursor: &str) -> Option<i64> {
    if cursor.len() != 48 {
        return None;
    }
    let raw = unhex(cursor)?;
    let (tag, cipher) = raw.split_at(16);
    let pad = mac(key, &[b"cursor-pad", tag]);
    let mut p = [0u8; 8];
    for (i, (a, b)) in cipher.iter().zip(&pad[..8]).enumerate() {
        p[i] = a ^ b;
    }
    authenticator(key, &[b"cursor-tag", scope.as_bytes(), &p])
        .verify_truncated_left(tag)
        .ok()?;
    Some(i64::from_be_bytes(p))
}

pub fn account_key(secret: &[u8], plugin: &str, uid: i64) -> String {
    let k = mac(secret, &[b"account-key", plugin.as_bytes()]);
    hex(&mac(&k, &[&uid.to_be_bytes()])[..16])
}
