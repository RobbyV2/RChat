//! Device certificates of introductions: the identity's primary key signs the server, the
//! identity, the device and the identity-chain position (`iprev`) of the event that introduces the
//! device. A genesis has no server id yet: its owners' bundles name the digest of the genesis
//! content, and no position.

use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::{b64u, bytes_of};
use rchat_p2p_proto::canonical::canonical_bytes;
use rchat_p2p_proto::event2::identity_texts;
use rchat_p2p_proto::keys::{KeyPair, key_bytes, key_id, sign, verify};
use serde_json::{Map, Value, json};

use crate::js::Content;
use crate::rules::quantum_rules;

pub const TAG_DEVICE: &str = "rchat-p2p-device2\0";

fn cert_input(srv: &str, ik: &str, dk: &str, iprev: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(TAG_DEVICE.as_bytes());
    out.extend_from_slice(srv.as_bytes());
    out.push(0);
    out.extend(canonical_bytes(
        &json!({ "ik": ik, "dk": dk, "iprev": iprev }),
    )?);
    Some(out)
}

pub fn sign_device_cert2(primary: &KeyPair, srv: &str, ik: &str, dk: &str, iprev: &str) -> String {
    let input = cert_input(srv, ik, dk, iprev).expect("ids are canonical text");
    b64u(&sign(&primary.sk, &input))
}

/// The hash of a genesis content with every owner's `dcert` removed: every other field, the
/// nonce, `rules` and each owner's `ik`, `dk` and `ikd` included. None for content without a
/// canonical form.
pub fn genesis_digest(c: &Content) -> Option<String> {
    let mut skel = c.clone();
    if let Some(Value::Array(owners)) = c.get("owners") {
        let bare: Vec<Value> = owners
            .iter()
            .map(|o| match o {
                Value::Object(m) => {
                    let mut m = m.clone();
                    m.remove("dcert");
                    Value::Object(m)
                }
                o => o.clone(),
            })
            .collect();
        skel.insert("owners".into(), Value::Array(bare));
    }
    Some(b64u(&sha256(&canonical_bytes(&Value::Object(skel))?)))
}

pub fn genesis_srv(c: &Content) -> Option<String> {
    Some(format!("genesis:{}", genesis_digest(c)?))
}

/// What an owner's entry in a genesis of `rules` names besides its `ik` and `dk`: from rules 6
/// the digest of its identity's hybrid key (`ikd`), which its device certificate covers.
pub fn owner_key(ik: &KeyPair, rules: Option<i64>) -> Map<String, Value> {
    let mut out = Map::new();
    if quantum_rules(rules) {
        out.insert("ikd".into(), Value::String(identity_texts(ik).1));
    }
    out
}

/// A genesis owner bundle (`idb`) for the genesis content `c`, whose owners list this owner with
/// `dk`: its entry with its certificate, which, signed with the identity key, binds `dk` to its
/// identity.
pub fn genesis_bundle(ik: &KeyPair, dk: &str, c: &Content) -> Option<Value> {
    let id = key_id(&ik.pk);
    let entry = c
        .get("owners")
        .and_then(Value::as_array)
        .and_then(|l| {
            l.iter().find(|o| {
                o.get("ik").and_then(Value::as_str) == Some(&id)
                    && o.get("dk").and_then(Value::as_str) == Some(dk)
            })
        })
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = entry;
    out.insert("ik".into(), Value::String(id.clone()));
    out.insert("dk".into(), Value::String(dk.into()));
    let srv = genesis_srv(c)?;
    out.insert(
        "dcert".into(),
        Value::String(sign_device_cert2(ik, &srv, &id, dk, "")),
    );
    Some(Value::Object(out))
}

pub fn device_cert_ok(
    primary: &str,
    srv: &str,
    ik: &str,
    dk: &str,
    iprev: &str,
    cert: Option<&Value>,
) -> bool {
    let Some(pk) = key_bytes(primary) else {
        return false;
    };
    let Some(sb) = cert.and_then(Value::as_str).and_then(bytes_of::<64>) else {
        return false;
    };
    cert_input(srv, ik, dk, iprev).is_some_and(|input| verify(&pk, &input, &sb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p_proto::keys::public_of;

    fn pair(seed: u8) -> KeyPair {
        let sk = [seed; 32];
        KeyPair {
            sk,
            pk: public_of(&sk),
        }
    }

    #[test]
    fn a_bundle_binds_its_device_over_the_genesis_digest() {
        let ik = pair(1);
        let id = key_id(&ik.pk);
        let c: Content = json!({
            "rules": 6,
            "nonce": "AAAAAAAAAAAAAAAAAAAAAA",
            "owners": [{ "ik": id, "dk": "D" }],
            "everyone_bits": 0,
        })
        .as_object()
        .unwrap()
        .clone();
        let bundle = genesis_bundle(&ik, "D", &c).unwrap();
        let srv = genesis_srv(&c).unwrap();
        assert!(device_cert_ok(&id, &srv, &id, "D", "", bundle.get("dcert")));
        assert!(!device_cert_ok(
            &id,
            &srv,
            &id,
            "E",
            "",
            bundle.get("dcert")
        ));
        let mut with = c.clone();
        with.insert("owners".into(), json!([bundle]));
        assert_eq!(genesis_digest(&with), genesis_digest(&c));
        assert!(owner_key(&ik, Some(6)).contains_key("ikd"));
        assert!(owner_key(&ik, Some(5)).is_empty());
    }
}
