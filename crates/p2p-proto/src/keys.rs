//! Identity and device keys, and the records an identity key signs.
//!
//! The identity key is the long-term "who"; its id is its Ed25519 public key in base64url (43
//! characters). A device key runs handshakes and signs events, and the identity certifies each
//! of its devices. Every signature covers a domain tag and the canonical JSON of the record, so
//! a signature made for one kind of record never verifies as another.
//!
//! Every key also has a hybrid key (Ed25519 and ML-DSA-65): the hybrid key of the same seed,
//! which holds the same Ed25519 key, so ids stay what they are.

use std::cell::RefCell;
use std::collections::HashMap;

use rchat_crypto::Suite;
use rchat_crypto::hash::sha256;
use rchat_crypto::pinned::{self, Pinned, Upgrade};
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::bytes::{b64u, bytes_of, from_b64u, hex};
use crate::canonical::{canonical, int_at_least, is_int};

pub mod tag {
    pub const CERT: &str = "rchat-p2p-cert1\0";
    pub const REVOKE: &str = "rchat-p2p-revoke1\0";
    pub const PROFILE: &str = "rchat-p2p-profile1\0";
    pub const SUCCESSION: &str = "rchat-p2p-succ1\0";
    pub const PEER: &str = "rchat-p2p-peer\0";
    pub const BIND: &str = "rchat-p2p-bind1\0";
    pub const OFFER: &str = "rchat-p2p-offer1\0";
    pub const HCERT: &str = "rchat-p2p-hcert1\0";
    pub const JOIN: &str = "rchat-peerjs-join1\0";
}

pub const UPGRADE_CONTEXT: &str = "rchat-p2p-upgrade1\0";
pub const LABEL_MAX: usize = 64;
pub const NAME_MAX: usize = 32;
pub const SUFFIX_MAX: u32 = 3;
const SIG_LEN: usize = 64;

/// A 32-byte seed and the Ed25519 key it makes.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyPair {
    pub sk: [u8; 32],
    pub pk: [u8; 32],
}

impl KeyPair {
    pub fn from_seed(sk: [u8; 32]) -> KeyPair {
        KeyPair {
            pk: public_of(&sk),
            sk,
        }
    }

    pub fn id(&self) -> String {
        key_id(&self.pk)
    }
}

fn classical(sk: &[u8; 32]) -> SigningKey {
    SigningKey::from_seed(Suite::C1, sk)
}

fn hybrid(sk: &[u8; 32]) -> SigningKey {
    SigningKey::from_seed(Suite::H1, sk)
}

/// The Ed25519 public key of a seed.
pub fn public_of(sk: &[u8; 32]) -> [u8; 32] {
    classical(sk).verifying_key().classical_bytes()
}

pub fn key_id(pk: &[u8; 32]) -> String {
    b64u(pk)
}

/// The key an id names: a canonical encoding of a point outside the small-order subgroup (a
/// small-order key "signs" for anyone).
pub fn key_bytes(id: &str) -> Option<[u8; 32]> {
    let key = bytes_of::<32>(id)?;
    VerifyingKey::from_raw(Suite::C1, &key).ok()?;
    Some(key)
}

/// The key id a JSON value is, when it is one.
pub fn key_id_of(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| key_bytes(id).is_some())
}

pub fn is_key_id(value: &Value) -> bool {
    key_id_of(value).is_some()
}

pub fn sign(sk: &[u8; 32], msg: &[u8]) -> [u8; SIG_LEN] {
    classical(sk)
        .sign(msg)
        .raw()
        .try_into()
        .expect("an Ed25519 signature is 64 bytes")
}

/// What a tagged signature covers: the tag, then the canonical JSON of the body. Nothing when
/// the body has no canonical form.
pub fn tagged(tag: &str, body: &Value) -> Option<Vec<u8>> {
    let text = canonical(body)?;
    Some([tag.as_bytes(), text.as_bytes()].concat())
}

pub fn sign_tagged(sk: &[u8; 32], tag: &str, body: &Value) -> Option<String> {
    Some(b64u(&sign(sk, &tagged(tag, body)?)))
}

/// The cofactored check: canonical encodings, no small-order key, s below the group order and
/// [8](sB - R - kA) = 0. Every replica of a room gives one answer for an event under it.
pub fn verify(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let check = || {
        let key = VerifyingKey::from_raw(Suite::C1, pk)?;
        key.verify_cofactored(msg, &Signature::from_raw(Suite::C1, sig)?)
    };
    pk.len() == 32 && sig.len() == SIG_LEN && check().is_ok()
}

/// RFC 8032 without the cofactor, as the instance checks it: only for the records the instance
/// also verifies, so both give one answer.
pub fn verify_strict(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let check = || {
        let key = VerifyingKey::from_raw(Suite::C1, pk)?;
        key.verify(msg, &Signature::from_raw(Suite::C1, sig)?)
    };
    pk.len() == 32 && sig.len() == SIG_LEN && check().is_ok()
}

fn tagged_check(
    pk: &str,
    tag: &str,
    body: &Value,
    sig: &Value,
    check: fn(&[u8], &[u8], &[u8]) -> bool,
) -> bool {
    let (Some(key), Some(sig)) = (key_bytes(pk), sig.as_str().and_then(bytes_of::<SIG_LEN>)) else {
        return false;
    };
    tagged(tag, body).is_some_and(|msg| check(&key, &msg, &sig))
}

pub fn verify_tagged(pk: &str, tag: &str, body: &Value, sig: &Value) -> bool {
    tagged_check(pk, tag, body, sig, verify)
}

pub fn verify_tagged_strict(pk: &str, tag: &str, body: &Value, sig: &Value) -> bool {
    tagged_check(pk, tag, body, sig, verify_strict)
}

/// Exactly these keys (optional ones may be missing), so unsigned extras can't ride along.
pub(crate) fn only_keys(x: &Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|k| x.contains_key(*k))
        && x.keys()
            .all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The first `max` UTF-16 units of the NFC form of a label. Nothing when that cuts a character
/// in two, which no record can hold.
fn label_of(raw: &str) -> Option<String> {
    let units: Vec<u16> = raw
        .nfc()
        .collect::<String>()
        .encode_utf16()
        .take(LABEL_MAX)
        .collect();
    String::from_utf16(&units).ok()
}

// ----- Device certificate -----

pub fn cert_body(cert: &Map<String, Value>) -> Value {
    json!({
        "v": cert["v"], "ik": cert["ik"], "dk": cert["dk"],
        "created": cert["created"], "label": cert["label"],
    })
}

pub fn sign_cert(ik: &KeyPair, dk: &[u8; 32], created: i64, label: &str) -> Option<Value> {
    let mut body = json!({
        "v": 1, "ik": ik.id(), "dk": key_id(dk), "created": created, "label": label_of(label)?,
    });
    body["sig"] = sign_tagged(&ik.sk, tag::CERT, &body)?.into();
    Some(body)
}

/// A device certificate of the right shape, signature unchecked.
pub fn is_cert(x: &Value) -> bool {
    let Some(c) = x.as_object() else { return false };
    only_keys(c, &["v", "ik", "dk", "created", "label", "sig"], &[])
        && is_int(&c["v"], 1)
        && is_key_id(&c["ik"])
        && is_key_id(&c["dk"])
        && int_at_least(&c["created"], 0).is_some()
        && c["label"]
            .as_str()
            .is_some_and(|l| utf16_len(l) <= LABEL_MAX)
}

/// A device certificate its identity signed; with `ik`, of that identity.
pub fn verify_cert(x: &Value, ik: Option<&str>) -> bool {
    if !is_cert(x) || ik.is_some_and(|ik| x["ik"] != json!(ik)) {
        return false;
    }
    let c = x.as_object().expect("a certificate is an object");
    verify_tagged(
        c["ik"].as_str().expect("checked"),
        tag::CERT,
        &cert_body(c),
        &c["sig"],
    )
}

// ----- Hybrid keys -----

/// The hybrid key of a seed, with its suite id.
pub fn hybrid_public_of(sk: &[u8; 32]) -> Vec<u8> {
    hybrid(sk).verifying_key().encode()
}

/// A hybrid signature with the key of seed `sk`, with its suite id.
pub fn hybrid_sign(sk: &[u8; 32], msg: &[u8]) -> Vec<u8> {
    hybrid(sk).sign(msg).encode()
}

/// The hybrid key of a seed as records carry it: base64url, with its suite id.
pub fn hybrid_text(sk: &[u8; 32]) -> String {
    b64u(&hybrid_public_of(sk))
}

/// The statement that moves the identity of seed `ik` to its hybrid key.
pub fn upgrade_statement(ik: &[u8; 32]) -> Vec<u8> {
    pinned::upgrade(UPGRADE_CONTEXT.as_bytes(), ik).encode()
}

thread_local! {
    static KEYS: RefCell<HashMap<Vec<u8>, Option<VerifyingKey>>> = RefCell::new(HashMap::new());
}

const KEYS_KEPT: usize = 256;

/// A key that starts with its suite id, decoded once and kept: a hybrid key takes long to read.
fn decoded(key: &[u8]) -> Option<VerifyingKey> {
    KEYS.with_borrow_mut(|keys| {
        if let Some(hit) = keys.get(key) {
            return hit.clone();
        }
        let made = VerifyingKey::decode(key).ok();
        if keys.len() >= KEYS_KEPT {
            keys.clear();
        }
        keys.insert(key.to_vec(), made.clone());
        made
    })
}

fn is_h1(bytes: &[u8]) -> bool {
    bytes.first() == Some(&Suite::H1.id())
}

/// `keyh` as the hybrid key of id `id`: a valid hybrid key that holds the Ed25519 key the id
/// names.
pub fn hybrid_key_of(id: &Value, keyh: &Value) -> Option<Vec<u8>> {
    let named = key_bytes(id.as_str()?)?;
    let key = from_b64u(keyh.as_str()?)?;
    let held = is_h1(&key) && decoded(&key)?.classical_bytes() == named;
    held.then_some(key)
}

pub fn is_hybrid_of(id: &Value, keyh: &Value) -> bool {
    hybrid_key_of(id, keyh).is_some()
}

fn hybrid_sig_bytes(x: &Value) -> Option<Vec<u8>> {
    let bytes = from_b64u(x.as_str()?)?;
    (is_h1(&bytes) && bytes.len() == 1 + Suite::H1.info().signature_len).then_some(bytes)
}

/// A hybrid signature in base64url, with its suite id and its suite's length.
pub fn is_hybrid_sig(x: &Value) -> bool {
    hybrid_sig_bytes(x).is_some()
}

pub fn hybrid_sign_tagged(sk: &[u8; 32], tag: &str, body: &Value) -> Option<String> {
    Some(b64u(&hybrid_sign(sk, &tagged(tag, body)?)))
}

/// A hybrid signature by a hybrid key, both with their suite ids.
pub fn verify_hybrid_sig(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let check = || {
        let sig = Signature::decode(sig).ok()?;
        decoded(key)?.verify(msg, &sig).ok()
    };
    is_h1(key) && check().is_some()
}

/// A hybrid signature by `keyh` (a key a record or chain carries) over a tag and a record body.
pub fn verify_hybrid_tagged(keyh: &str, tag: &str, body: &Value, sig: &Value) -> bool {
    let (Some(key), Some(sig)) = (from_b64u(keyh), hybrid_sig_bytes(sig)) else {
        return false;
    };
    tagged(tag, body).is_some_and(|msg| verify_hybrid_sig(&key, &msg, &sig))
}

fn hcert_body(h: &Map<String, Value>) -> Value {
    json!({ "v": h["v"], "ik": h["ik"], "dk": h["dk"], "dkh": h["dkh"] })
}

/// A hybrid device certificate: the identity's hybrid key signs the device's.
pub fn sign_hcert(ik: &KeyPair, dk: &KeyPair) -> Value {
    let mut body = json!({ "v": 1, "ik": ik.id(), "dk": dk.id(), "dkh": hybrid_text(&dk.sk) });
    let msg = tagged(tag::HCERT, &body).expect("keys and ids are canonical");
    body["sig"] = b64u(&hybrid_sign(&ik.sk, &msg)).into();
    body
}

/// What a statement and a hybrid device certificate prove about a device of an identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HybridProof {
    /// The identity's key as a peer pins it: its hybrid key, with its suite id.
    pub pin: Vec<u8>,
    /// The device's hybrid key, with its suite id.
    pub dkh: Vec<u8>,
}

/// The identity's hybrid key and the device's, proven by the identity's upgrade statement and
/// the device's hybrid certificate. Nothing when either fails.
pub fn verify_hybrid(ik: &str, dk: &str, statement: &[u8], hcert: &Value) -> Option<HybridProof> {
    let name = key_bytes(ik)?;
    let h = hcert.as_object()?;
    let shape = only_keys(h, &["v", "ik", "dk", "dkh", "sig"], &[])
        && is_int(&h["v"], 1)
        && h["ik"] == json!(ik)
        && h["dk"] == json!(dk)
        && is_key_id(&h["ik"])
        && is_key_id(&h["dk"]);
    if !shape {
        return None;
    }
    let identity = Pinned::classical(VerifyingKey::from_raw(Suite::C1, &name).ok()?).ok()?;
    let pinned = identity
        .upgraded(
            UPGRADE_CONTEXT.as_bytes(),
            &Upgrade::decode(statement).ok()?,
        )
        .ok()?;
    let dkh = from_b64u(h["dkh"].as_str()?)?;
    let sig = from_b64u(h["sig"].as_str()?)?;
    let named = key_bytes(dk)?;
    if !is_h1(&dkh) || decoded(&dkh)?.classical_bytes() != named {
        return None;
    }
    let msg = tagged(tag::HCERT, &hcert_body(h))?;
    pinned.verify(&msg, &Signature::decode(&sig).ok()?).ok()?;
    Some(HybridProof {
        pin: pinned.encode(),
        dkh,
    })
}

/// One signature check, as a batch carries it to wherever it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigJob {
    /// An Ed25519 key and signature, checked with the cofactor.
    Ed25519 {
        key: Vec<u8>,
        msg: Vec<u8>,
        sig: Vec<u8>,
    },
    /// A hybrid key and signature, each with its suite id.
    H1 {
        key: Vec<u8>,
        msg: Vec<u8>,
        sig: Vec<u8>,
    },
}

pub fn run_sig_job(job: &SigJob) -> bool {
    match job {
        SigJob::Ed25519 { key, msg, sig } => verify(key, msg, sig),
        SigJob::H1 { key, msg, sig } => verify_hybrid_sig(key, msg, sig),
    }
}

/// The digest a peer keeps of an identity's pinned hybrid key.
pub fn pin_digest(pin: &[u8]) -> String {
    b64u(&sha256(pin))
}

/// The digest of a hybrid key given as text.
pub fn key_digest(keyh: &str) -> Option<String> {
    from_b64u(keyh).map(|key| pin_digest(&key))
}

// ----- Device revocation -----

fn revocation_body(r: &Map<String, Value>) -> Value {
    let mut body =
        json!({ "v": r["v"], "ik": r["ik"], "dk": r["dk"], "revoked_at": r["revoked_at"] });
    if let Some(successor) = r.get("successor") {
        body["successor"] = successor.clone();
    }
    body
}

pub fn sign_revocation(
    ik: &KeyPair,
    dk: &str,
    revoked_at: i64,
    successor: Option<&str>,
) -> Option<Value> {
    let mut body = json!({ "v": 1, "ik": ik.id(), "dk": dk, "revoked_at": revoked_at });
    if let Some(successor) = successor {
        body["successor"] = successor.into();
    }
    body["sig"] = sign_tagged(&ik.sk, tag::REVOKE, &body)?.into();
    Some(body)
}

pub fn verify_revocation(x: &Value, ik: Option<&str>) -> bool {
    let Some(r) = x.as_object() else { return false };
    let shape = only_keys(r, &["v", "ik", "dk", "revoked_at", "sig"], &["successor"])
        && is_int(&r["v"], 1)
        && is_key_id(&r["ik"])
        && is_key_id(&r["dk"])
        && int_at_least(&r["revoked_at"], 0).is_some()
        && r.get("successor").is_none_or(is_key_id)
        && ik.is_none_or(|ik| r["ik"] == json!(ik));
    shape
        && verify_tagged(
            r["ik"].as_str().expect("checked"),
            tag::REVOKE,
            &revocation_body(r),
            &r["sig"],
        )
}

/// The certificates of devices an identity may use now: certified and not revoked.
pub fn live_certs<'a>(certs: &'a [Value], revocations: &[Value]) -> Vec<&'a Value> {
    certs
        .iter()
        .filter(|c| !revocations.iter().any(|r| r["dk"] == c["dk"]))
        .collect()
}

// ----- Profile -----

fn is_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7
        && b[0] == b'#'
        && b[1..]
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn hidden(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// What `String.prototype.trim` takes off both ends.
fn space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// A name as records hold it: NFC, without control characters and marks that hide or reorder
/// text, trimmed, at most [`NAME_MAX`] characters.
pub fn clean_name(raw: &str) -> String {
    let shown: String = raw.nfc().filter(|c| !hidden(*c)).collect();
    let cut: String = shown.trim_matches(space).chars().take(NAME_MAX).collect();
    cut.trim_matches(space).to_string()
}

fn profile_body(p: &Map<String, Value>) -> Value {
    let mut body =
        json!({ "v": p["v"], "ik": p["ik"], "name": p["name"], "updated": p["updated"] });
    if let Some(color) = p.get("color") {
        body["color"] = color.clone();
    }
    body
}

pub fn sign_profile(ik: &KeyPair, name: &str, updated: i64, color: Option<&str>) -> Option<Value> {
    let mut body = json!({ "v": 1, "ik": ik.id(), "name": clean_name(name), "updated": updated });
    if let Some(color) = color.filter(|c| is_color(c)) {
        body["color"] = color.into();
    }
    body["sig"] = sign_tagged(&ik.sk, tag::PROFILE, &body)?.into();
    Some(body)
}

pub fn verify_profile(x: &Value, ik: Option<&str>) -> bool {
    let Some(p) = x.as_object() else { return false };
    let shape = only_keys(p, &["v", "ik", "name", "updated", "sig"], &["color"])
        && is_int(&p["v"], 1)
        && is_key_id(&p["ik"])
        && p["name"]
            .as_str()
            .is_some_and(|n| !n.is_empty() && n == clean_name(n))
        && int_at_least(&p["updated"], 0).is_some()
        && p.get("color")
            .is_none_or(|c| c.as_str().is_some_and(is_color))
        && ik.is_none_or(|ik| p["ik"] == json!(ik));
    shape
        && verify_tagged(
            p["ik"].as_str().expect("checked"),
            tag::PROFILE,
            &profile_body(p),
            &p["sig"],
        )
}

// ----- Succession: an identity reset signed by the old and the new key -----

pub fn sign_succession(old: &KeyPair, next: &KeyPair, at: i64) -> Option<Value> {
    let mut body = json!({ "v": 1, "old": old.id(), "new": next.id(), "at": at });
    let sig_old = sign_tagged(&old.sk, tag::SUCCESSION, &body)?;
    let sig_new = sign_tagged(&next.sk, tag::SUCCESSION, &body)?;
    body["sig_old"] = sig_old.into();
    body["sig_new"] = sig_new.into();
    Some(body)
}

pub fn verify_succession(x: &Value) -> bool {
    let Some(s) = x.as_object() else { return false };
    let shape = only_keys(s, &["v", "old", "new", "at", "sig_old", "sig_new"], &[])
        && is_int(&s["v"], 1)
        && is_key_id(&s["old"])
        && is_key_id(&s["new"])
        && s["old"] != s["new"]
        && int_at_least(&s["at"], 0).is_some();
    if !shape {
        return false;
    }
    let body = json!({ "v": s["v"], "old": s["old"], "new": s["new"], "at": s["at"] });
    let by = |key: &str, sig: &str| {
        verify_tagged(
            s[key].as_str().expect("checked"),
            tag::SUCCESSION,
            &body,
            &s[sig],
        )
    };
    by("old", "sig_old") && by("new", "sig_new")
}

// ----- Account binding proof -----

/// What the instance wants signed by the identity key to bind it to an account: the tag, the
/// account (`user@host`), a zero byte and the time (Unix seconds, decimal).
pub fn binding_message(sub: &str, ts: i64) -> Vec<u8> {
    format!("{}{sub}\0{ts}", tag::BIND).into_bytes()
}

pub fn binding_proof(ik: &KeyPair, sub: &str, ts: i64) -> String {
    b64u(&sign(&ik.sk, &binding_message(sub, ts)))
}

// ----- Fingerprint and peer ids -----

/// The first 20 bytes of SHA-256 of the identity key, as 10 groups of 4 hex digits. Empty for
/// an id that names no key.
pub fn fingerprint(ik: &str) -> String {
    let Some(key) = key_bytes(ik) else {
        return String::new();
    };
    let digits = hex(&sha256(&key)[..20]);
    let groups: Vec<&str> = (0..digits.len())
        .step_by(4)
        .map(|i| &digits[i..i + 4])
        .collect();
    groups.join(" ")
}

/// RFC 4648 base32 in lower case, without padding.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for byte in bytes {
        acc = acc << 8 | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            out.push(char::from(ALPHABET[(acc >> (bits - 5) & 31) as usize]));
            bits -= 5;
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[(acc << (5 - bits) & 31) as usize]));
    }
    out
}

/// The rendezvous id of a device on the signaling server. It reveals nothing about the
/// identity, and only someone holding the device key can complete a handshake on it.
pub fn peer_id(dk: &[u8; 32]) -> String {
    let digest = sha256(&[tag::PEER.as_bytes(), dk].concat());
    format!("rcp-{}", &base32(&digest)[..26])
}

/// Squatting on an id only blocks it, so the owner retries with -1, -2, -3.
pub fn with_suffix(id: &str, n: u32) -> String {
    match n {
        0 => id.to_string(),
        n => format!("{id}-{n}"),
    }
}

pub fn peer_ids(dk: &[u8; 32]) -> Vec<String> {
    let base = peer_id(dk);
    (0..=SUFFIX_MAX).map(|n| with_suffix(&base, n)).collect()
}

/// The id without a retry suffix.
pub fn base_id(id: &str) -> &str {
    let b = id.as_bytes();
    match b.len() >= 2 && b[b.len() - 2] == b'-' && matches!(b[b.len() - 1], b'1'..=b'9') {
        true => &id[..id.len() - 2],
        false => id,
    }
}

/// What a join token signs.
pub fn join_message(id: &str, challenge: &str) -> Vec<u8> {
    format!("{}{id}\0{challenge}", tag::JOIN).into_bytes()
}

/// The token that claims the peer id `id` of device `dk` on a signaling server that asks for
/// proof: the server's challenge, the device key, and its signature of both.
pub fn join_token(dk: &KeyPair, id: &str, challenge: &str) -> String {
    let sig = sign(&dk.sk, &join_message(id, challenge));
    format!("p1.{challenge}.{}.{}", dk.id(), b64u(&sig))
}

/// A join token read into its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinToken<'a> {
    /// The challenge of the signaling server, as the token carries it.
    pub challenge: &'a str,
    pub dk: [u8; 32],
    sig: [u8; SIG_LEN],
}

/// The parts of a token `p1.<challenge>.<key>.<signature>`, when its key is a device key in its
/// one spelling. The challenge may hold dots of its own.
pub fn read_join_token(token: &str) -> Option<JoinToken<'_>> {
    let mut parts = token.strip_prefix("p1.")?.rsplitn(3, '.');
    let (sig, dk, challenge) = (parts.next()?, parts.next()?, parts.next()?);
    Some(JoinToken {
        challenge,
        dk: key_bytes(dk)?,
        sig: bytes_of(sig)?,
    })
}

impl JoinToken<'_> {
    /// Whether the token claims the peer id `id`: the id is its device's, with or without a
    /// retry suffix, and the device key signed the id and the challenge.
    pub fn claims(&self, id: &str) -> bool {
        peer_id(&self.dk) == base_id(id)
            && verify_strict(&self.dk, &join_message(id, self.challenge), &self.sig)
    }
}
