//! Interpret fields only after netcard has checked the exact signed bytes.
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use rchat_fed::call::{Origin, Ports};
use rchat_netcard::wire::{AddressCard, AddressCardBody};
use rchat_netcard::{Book, CARD_MAX, raw_cid};
use serde::Deserialize;

use super::ResolvedName;

/// Each undername and the root must fit in a single DNS label together.
pub(super) fn arns_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name.split('_').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[derive(Deserialize)]
struct GatewayRecord {
    name: Option<String>,
    #[serde(rename = "resolvedId")]
    id: String,
}

/// Accept only canonical transaction IDs. The value becomes one URL segment.
pub(super) fn transaction(name: &str, bytes: &[u8]) -> Option<String> {
    let record = serde_json::from_slice::<GatewayRecord>(bytes).ok()?;
    if record.name.as_deref().is_some_and(|other| other != name)
        || record.id.len() != 43
        || URL_SAFE_NO_PAD.decode(&record.id).ok()?.len() != 32
    {
        return None;
    }
    Some(record.id)
}

fn body(bytes: &[u8]) -> Option<AddressCardBody> {
    let signed = AddressCard::decode(bytes).ok()?;
    AddressCardBody::decode(signed.body.as_slice()).ok()
}

pub(super) fn local(primary: &str, bytes: &[u8], now: i64) -> Option<(AddressCardBody, String)> {
    let origin = Origin::accept(primary, &Ports::Any).ok()?;
    let book = Book::from_primary(&origin, bytes, now).ok()?;
    let card = book.current(now)?;
    Some((body(bytes)?, card.signer().to_owned()))
}

/// Both gateways must have returned this transaction AND these exact bytes.
/// A matching transaction ID alone would let a single gateway substitute its
/// own signed card. This never establishes device trust.
pub(super) fn anchor(
    name: &str,
    id: String,
    bytes: &[u8],
    other: &[u8],
    now: i64,
) -> Option<ResolvedName> {
    if bytes.len() > CARD_MAX || bytes != other {
        return None;
    }
    let cid = raw_cid(bytes);
    let book = Book::from_anchor_cid(&cid, bytes, now).ok()?;
    let card = book.current(now)?;
    let expires = body(bytes)?.expires;
    Some(ResolvedName {
        name: name.to_owned(),
        verified_by: "instance".to_owned(),
        transaction_id: id,
        card: cid,
        client: card.build().1.to_owned(),
        primary: card.primary().as_str().to_owned(),
        instance_id: card.instance_id().to_owned(),
        kid: card.signer().to_owned(),
        seq: card.seq(),
        expires,
    })
}

/// A stored card must still describe this exact installation. Endorsements
/// are reissued on process restart, so compare their key transitions, not
/// their timestamps or randomized signature bytes.
pub(super) fn reusable(
    bytes: &[u8],
    wanted: &AddressCardBody,
    signer: &str,
    now: i64,
    renew_days: u32,
) -> Option<AddressCardBody> {
    let (held, kid) = local(&wanted.primary, bytes, now)?;
    if kid != signer || held.seq != wanted.seq || held.anchor != wanted.anchor {
        return None;
    }
    if !held.anchor && now >= held.issued.saturating_add(i64::from(renew_days) * 86400) {
        return None;
    }
    if held.instance_id != wanted.instance_id
        || held.expires > wanted.expires
        || held.keys != wanted.keys
        || held.routes != wanted.routes
        || held.names != wanted.names
        || held.client_cid != wanted.client_cid
        || held.release != wanted.release
        || held.self_built != wanted.self_built
        || held.waku_hpke != wanted.waku_hpke
        || !held
            .endorsements
            .iter()
            .map(|e| (&e.by_kid, &e.new_kid))
            .eq(wanted.endorsements.iter().map(|e| (&e.by_kid, &e.new_kid)))
    {
        return None;
    }
    Some(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_crypto::{Suite, kem::DecapsulationKey, sig::SigningKey};
    use rchat_netcard::wire::{
        Route,
        route::{Kind, Surface},
    };
    use rchat_netcard::{jwk, sign};

    const NOW: i64 = 100_000;

    fn signed(anchor: bool) -> (AddressCardBody, String, Vec<u8>) {
        let key = SigningKey::from_seed(Suite::H1, &[4; 32]);
        let kem = DecapsulationKey::from_seed(Suite::H1, &[8; 32]);
        let primary = "https://chat.example";
        let body = AddressCardBody {
            v: 1,
            instance_id: "a".into(),
            primary: primary.into(),
            seq: 5,
            issued: NOW,
            expires: NOW + 86400 * if anchor { 400 } else { 30 },
            anchor,
            routes: vec![Route {
                kind: Kind::Https as i32,
                address: primary.into(),
                weight: 50,
                serves: vec![Surface::Client as i32],
            }],
            keys: vec![jwk(key.verifying_key()).unwrap()],
            client_cid: raw_cid(b"build"),
            release: "0.9.9".into(),
            waku_hpke: kem.encapsulation_key().encode(),
            self_built: true,
            ..Default::default()
        };
        let bytes = sign(&body, &key).unwrap();
        (
            body,
            rchat_fed::keys::thumbprint(key.verifying_key()),
            bytes,
        )
    }

    #[test]
    fn only_a_signed_unexpired_identical_anchor_is_a_display_result() {
        let (body, kid, mut bytes) = signed(true);
        let (_, _, live) = signed(false);
        let resolve = |one: &[u8], two: &[u8], now| {
            anchor("chat_ar", URL_SAFE_NO_PAD.encode([7; 32]), one, two, now)
        };
        let result = resolve(&bytes, &bytes, NOW).unwrap();
        assert_eq!(result.card, raw_cid(&bytes));
        assert_eq!(result.kid, kid);
        assert_eq!(result.primary, body.primary);
        assert_eq!(result.verified_by, "instance");
        assert!(resolve(&bytes, &live, NOW).is_none());
        assert!(resolve(&live, &live, NOW).is_none());
        assert!(resolve(&bytes, &bytes, body.expires).is_none());
        assert!(resolve(&bytes, &bytes, NOW - 300).is_none());
        *bytes.last_mut().unwrap() ^= 1;
        assert!(resolve(&bytes, &bytes, NOW).is_none());
    }

    #[test]
    fn renew_on_change_and_keep_the_anchor_between_live_renewals() {
        for anchor in [true, false] {
            let (mut body, kid, bytes) = signed(anchor);
            assert!(reusable(&bytes, &body, &kid, NOW, 7).is_some());
            assert!(reusable(&bytes, &body, "wrong signer", NOW, 7).is_none());
            assert_eq!(
                reusable(&bytes, &body, &kid, NOW + 7 * 86400, 7).is_some(),
                anchor
            );
            assert!(reusable(&bytes, &body, &kid, body.expires, 7).is_none());
            body.client_cid = raw_cid(b"new build");
            assert!(reusable(&bytes, &body, &kid, NOW, 7).is_none());
        }
    }

    #[test]
    fn neither_names_nor_gateway_answers_control_a_request_url() {
        assert!(arns_name("chat_ar"));
        for name in [
            "",
            "chat.eth",
            "a__b",
            ".",
            "..",
            "-bad",
            "bad-",
            "a/b",
            "%2f",
            "bad?q",
            "https://evil.example",
        ] {
            assert!(!arns_name(name), "{name}");
        }
        let id = URL_SAFE_NO_PAD.encode([5; 32]);
        let record = |name: &str, value: &str| {
            serde_json::to_vec(&serde_json::json!({"name": name, "resolvedId": value})).unwrap()
        };
        assert_eq!(
            transaction("chat_ar", &record("chat_ar", &id)),
            Some(id.clone())
        );
        assert!(transaction("chat_ar", &record("other", &id)).is_none());
        for bad in ["", "https://evil.example", "../name", &"a".repeat(43)] {
            assert!(
                transaction("chat_ar", &record("chat_ar", bad)).is_none(),
                "{bad}"
            );
        }
    }
}
