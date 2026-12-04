use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::Suite;
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::limits::hello::ENDORSEMENTS_MAX;
use crate::limits::keys::JWKS_MAX;
use crate::pb::KeyEndorsement;

pub const ROTATE_TAG: &[u8] = b"rchat-fed-rotate1\0";
pub const HELLO_TAG: &[u8] = b"rchat-fed-hello1\0";
pub const SELF_CHECK_NOTICE: &str = "None of this instance's signing keys is one it used before. Other instances will ask their operators to trust this instance again.";

/// The suite instances sign and verify with.
pub const SUITE: Suite = Suite::H1;
/// The `kty` of a call key in a key set.
pub const KTY: &str = "RC-H1";

/// An instance's call keys by key id. Every key is of the instances' suite.
pub type KeySet = BTreeMap<String, VerifyingKey>;

/// A key's id: the SHA-256 thumbprint of its JWK's required members.
pub fn thumbprint(key: &VerifyingKey) -> String {
    let public = URL_SAFE_NO_PAD.encode(key.encode());
    let canonical = format!(r#"{{"kty":"{KTY}","pub":"{public}"}}"#);
    URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()))
}

/// A key as a key set serves it: `public` is the `pub` member, base64url of the key with its
/// suite id first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jwk {
    pub kid: Option<String>,
    pub public: String,
}

pub fn key_set(jwks: &[Jwk]) -> Option<KeySet> {
    if jwks.len() > JWKS_MAX {
        return None;
    }
    let keys = jwks.iter().filter_map(|Jwk { kid: _, public }| {
        let bytes = URL_SAFE_NO_PAD.decode(public).ok()?;
        let key = VerifyingKey::decode(&bytes)
            .ok()
            .filter(|key| key.suite() == SUITE)?;
        Some((thumbprint(&key), key))
    });
    Some(keys.collect())
}

/// Whether `sig` (with its suite id) is this key's signature over `message`.
pub fn verified(key: &VerifyingKey, message: &[u8], sig: &[u8]) -> bool {
    Signature::decode(sig)
        .and_then(|sig| key.verify(message, &sig))
        .is_ok()
}

/// Whether a Hello's suites include the one instances sign with.
pub fn speaks(suites: &[u32]) -> bool {
    suites.contains(&u32::from(SUITE.id()))
}

pub fn endorsement_bytes(new_kid: &str, at: i64, origin: &str) -> Vec<u8> {
    [
        ROTATE_TAG,
        &at.to_be_bytes(),
        origin.as_bytes(),
        &[0],
        new_kid.as_bytes(),
    ]
    .concat()
}

pub fn endorse(old: &SigningKey, new_kid: &str, at: i64, origin: &str) -> Vec<u8> {
    old.sign(&endorsement_bytes(new_kid, at, origin)).encode()
}

pub fn endorsement_ok(
    old: &VerifyingKey,
    new_kid: &str,
    at: i64,
    origin: &str,
    sig: &[u8],
) -> bool {
    verified(old, &endorsement_bytes(new_kid, at, origin), sig)
}

pub fn hello_proof_bytes(jti: &[u8], callee_origin: &str, answer: &[u8]) -> Vec<u8> {
    [HELLO_TAG, jti, callee_origin.as_bytes(), &[0], answer].concat()
}

pub fn hello_proof(key: &SigningKey, jti: &[u8], callee_origin: &str, answer: &[u8]) -> Vec<u8> {
    key.sign(&hello_proof_bytes(jti, callee_origin, answer))
        .encode()
}

pub fn hello_proof_ok(
    key: &VerifyingKey,
    jti: &[u8],
    callee_origin: &str,
    answer: &[u8],
    sig: &[u8],
) -> bool {
    verified(key, &hello_proof_bytes(jti, callee_origin, answer), sig)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endorsed {
    pub kids: BTreeSet<String>,
    pub checks: usize,
}

pub fn endorsed_within(
    call_keys: &KeySet,
    served: &KeySet,
    ends: &[KeyEndorsement],
    origin: &str,
    max: usize,
) -> Endorsed {
    let mut found = Endorsed {
        kids: BTreeSet::new(),
        checks: 0,
    };
    if ends.len() > max {
        return found;
    }
    let mut waiting: BTreeMap<&str, Vec<&KeyEndorsement>> = BTreeMap::new();
    for end in ends {
        waiting.entry(end.by_kid.as_str()).or_default().push(end);
    }
    let mut trusted = call_keys.clone();
    let mut signers: Vec<String> = call_keys.keys().cloned().collect();
    while let Some(kid) = signers.pop() {
        let (Some(by), Some(statements)) =
            (trusted.get(&kid).cloned(), waiting.remove(kid.as_str()))
        else {
            continue;
        };
        for KeyEndorsement {
            new_kid,
            at,
            by_kid: _,
            sig,
        } in statements
        {
            let Some(new) = served.get(new_kid) else {
                continue;
            };
            if trusted.contains_key(new_kid) {
                continue;
            }
            found.checks += 1;
            if !endorsement_ok(&by, new_kid, *at, origin, sig) {
                continue;
            }
            trusted.insert(new_kid.clone(), new.clone());
            found.kids.insert(new_kid.clone());
            signers.push(new_kid.clone());
        }
    }
    found
}

pub fn endorsed(
    call_keys: &KeySet,
    served: &KeySet,
    ends: &[KeyEndorsement],
    origin: &str,
) -> Endorsed {
    endorsed_within(call_keys, served, ends, origin, ENDORSEMENTS_MAX)
}

pub fn endorsed_keys(
    call_keys: &KeySet,
    served: &KeySet,
    ends: &[KeyEndorsement],
    origin: &str,
) -> BTreeSet<String> {
    endorsed(call_keys, served, ends, origin).kids
}

pub fn self_check(past_call_kids: &[String], configured: &[String]) -> Result<(), &'static str> {
    match past_call_kids.is_empty() || configured.iter().any(|kid| past_call_kids.contains(kid)) {
        true => Ok(()),
        false => Err(SELF_CHECK_NOTICE),
    }
}
