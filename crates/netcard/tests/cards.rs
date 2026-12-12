use data_encoding::BASE32_NOPAD;
use prost::Message;
use rchat_crypto::Suite;
use rchat_crypto::kem::DecapsulationKey;
use rchat_crypto::sig::SigningKey;
use rchat_fed::call::{Origin, Ports};
use rchat_fed::keys::{endorse, thumbprint};
use rchat_netcard::routes::{Preference, Session};
use rchat_netcard::wire::route::{Kind, Surface};
use rchat_netcard::wire::{AddressCard, AddressCardBody, Endorsement, Route};
use rchat_netcard::{Book, CARD_MAX, Error, jwk, raw_cid, sign};
use rchat_route::{Platform, Policy, Tag, parse_settings};
use sha3::{Digest, Sha3_256};

const SITE: &str = "https://chat.example";
const NOW: i64 = 10000;

fn primary() -> Origin {
    Origin::accept(SITE, &Ports::Any).unwrap()
}

fn key(b: u8) -> SigningKey {
    SigningKey::from_seed(Suite::H1, &[b; 32])
}

fn route(kind: Kind, address: &str) -> Route {
    Route {
        kind: kind as i32,
        address: address.into(),
        weight: 50,
        serves: vec![Surface::Client as i32],
    }
}

fn body(k: &SigningKey, seq: u64, anchor: bool) -> AddressCardBody {
    let kem = DecapsulationKey::from_seed(Suite::H1, &[7; 32]);
    AddressCardBody {
        v: 1,
        instance_id: "instance-a".into(),
        primary: SITE.into(),
        seq,
        issued: NOW,
        expires: NOW + if anchor { 10 * 86400 } else { 86400 },
        anchor,
        routes: vec![route(Kind::Https, SITE)],
        keys: vec![jwk(k.verifying_key()).unwrap()],
        endorsements: vec![],
        client_cid: raw_cid(b"build"),
        release: "1.2.3".into(),
        names: vec!["site.eth".into()],
        waku_hpke: kem.encapsulation_key().encode(),
        self_built: false,
    }
}

#[test]
fn live_and_anchor_have_independent_high_water_marks_even_after_expiry() {
    let k = key(1);
    let live = sign(&body(&k, 20, false), &k).unwrap();
    let mut book = Book::from_primary(&primary(), &live, NOW).unwrap();
    assert_eq!(book.update(&live, NOW), Ok(false));
    let anchor = sign(&body(&k, 3, true), &k).unwrap();
    assert_eq!(book.update(&anchor, NOW), Ok(true));
    assert_eq!(book.current(NOW).unwrap().seq(), 20);
    assert_eq!(book.current(NOW + 86400).unwrap().seq(), 3);
    assert!(book.current(NOW + 10 * 86400).is_none());
    for (seq, kind) in [(19, false), (2, true)] {
        let mut old = body(&k, seq, kind);
        old.issued += 86400;
        old.expires += 86400;
        assert_eq!(
            book.update(&sign(&old, &k).unwrap(), NOW + 86400),
            Err(Error::Rollback)
        );
    }
    let mut conflicting = body(&k, 20, false);
    conflicting.self_built = true;
    assert_eq!(
        book.update(&sign(&conflicting, &k).unwrap(), NOW),
        Err(Error::Equivocation)
    );
}

#[test]
fn a_rotated_signer_needs_an_endorsement_for_this_origin() {
    let old = key(1);
    let next = key(2);
    let anchor = sign(&body(&old, 1, true), &old).unwrap();
    let mut book = Book::from_anchor_cid(&raw_cid(&anchor), &anchor, NOW).unwrap();
    let mut live = body(&next, 1, false);
    let new_kid = thumbprint(next.verifying_key());
    let by_kid = thumbprint(old.verifying_key());
    for (origin, expected) in [
        ("https://alias.example", Err(Error::Identity)),
        (SITE, Ok(true)),
    ] {
        live.endorsements = vec![Endorsement {
            new_kid: new_kid.clone(),
            by_kid: by_kid.clone(),
            at: NOW,
            sig: endorse(&old, &new_kid, NOW, origin),
        }];
        assert_eq!(book.update(&sign(&live, &next).unwrap(), NOW), expected);
    }
    assert_eq!(book.current(NOW).unwrap().signer(), new_kid);
    assert_eq!(
        book.update(&sign(&body(&old, 2, false), &old).unwrap(), NOW),
        Err(Error::Identity)
    );
}

#[test]
fn verifies_the_exact_signed_bytes_and_an_independent_first_contact() {
    let k = key(2);
    let mut signed = AddressCard::decode(sign(&body(&k, 1, true), &k).unwrap().as_slice()).unwrap();
    signed.body.extend_from_slice(&[0xa0, 0x06, 1]);
    let tampered = signed.encode_to_vec();
    assert_eq!(
        Book::from_primary(&primary(), &tampered, NOW).err(),
        Some(Error::Signature)
    );
    signed.sig = k
        .sign(&[&b"rchat-card1\0"[..], &signed.body].concat())
        .encode();
    let signed = signed.encode_to_vec();
    assert!(Book::from_primary(&primary(), &signed, NOW).is_ok());
    let other = Origin::accept("https://other.example", &Ports::Any).unwrap();
    assert_eq!(
        Book::from_primary(&other, &signed, NOW).err(),
        Some(Error::Identity)
    );
    assert_eq!(
        Book::from_anchor_cid(&raw_cid(b"other"), &signed, NOW).err(),
        Some(Error::Identity)
    );
    assert_eq!(
        Book::from_primary(&primary(), &signed, NOW - 300).err(),
        Some(Error::Clock)
    );
    assert_eq!(
        Book::from_primary(&primary(), &vec![0; CARD_MAX + 1], NOW).err(),
        Some(Error::Length)
    );
}

fn onion() -> String {
    let mut name = vec![12u8; 32];
    let sum = Sha3_256::new()
        .chain_update(b".onion checksum")
        .chain_update(&name)
        .chain_update([3u8])
        .finalize();
    name.extend_from_slice(&sum[..2]);
    name.push(3);
    format!(
        "http://{}.onion",
        BASE32_NOPAD.encode(&name).to_ascii_lowercase()
    )
}

#[test]
fn refuses_malformed_or_inapplicable_addresses() {
    let k = key(1);
    let mut b = body(&k, 1, false);
    for bad in [
        route(Kind::Https, "https://localhost"),
        route(Kind::Https, "https://chat.example/"),
        route(Kind::Https, "https://user@chat.example"),
        route(Kind::Https, "https://0x7f.1"),
        route(Kind::Https, "https://fake.onion"),
        route(
            Kind::Onion,
            "http://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.onion",
        ),
        route(Kind::I2p, "http://short.b32.i2p"),
        route(Kind::Libp2p, "/ip4/127.0.0.1/tcp/1/p2p/a"),
        route(
            Kind::Waku,
            "/rchat/1/i-12345678 /dns4/example.org/tcp/443/ws/p2p/b",
        ),
    ] {
        b.routes[0] = bad;
        assert_eq!(sign(&b, &k).err(), Some(Error::Route));
    }
}

#[test]
fn sticky_routes_probe_and_drop_identity_mismatches() {
    let k = key(3);
    let mut b = body(&k, 1, false);
    let onion = onion();
    b.routes.push(route(Kind::Onion, &onion));
    let book = Book::from_primary(&primary(), &sign(&b, &k).unwrap(), NOW).unwrap();
    let mut session = Session::new(
        book,
        Tag::Account("a".into()),
        primary(),
        Preference::Automatic,
    );
    let mut p = Policy::new(parse_settings(None), Platform::Runtime);
    p.engines.tor = true;
    let backup = session.attempts(&p, NOW, false).pop().unwrap();
    assert_eq!(backup.deadline_secs(), 45);
    assert!(!backup.route().udp());
    let ok = backup.answered(&onion, &b.instance_id);
    session.outcome(ok, &p, NOW).unwrap();
    assert_eq!(
        session.attempts(&p, NOW + 1, false)[0].address().kind(),
        Kind::Onion
    );
    assert!(session.probe(&p, NOW + 1799).is_none());
    let probe = session
        .probe(&p, NOW + 1800)
        .unwrap()
        .answered(SITE, "other");
    assert_eq!(session.outcome(probe, &p, NOW + 1800), Err(Error::Identity));
    assert_eq!(session.attempts(&p, NOW + 1800, false).len(), 1);
    session.set_preference(Preference::HttpsOnly);
    assert!(session.attempts(&p, NOW + 1800, false).is_empty());
    session.set_preference(Preference::TorOnly);
    p.engines.tor = false;
    assert!(session.attempts(&p, NOW + 1800, false).is_empty());
}

#[test]
fn the_card_budget_includes_hybrid_keys_and_endorsements() {
    let k = key(1);
    let mut b = body(&k, 1, false);
    for n in 2..=8 {
        b.keys.push(jwk(key(n).verifying_key()).unwrap());
    }
    b.endorsements = (1..=8)
        .map(|n| {
            let kid = thumbprint(key(n).verifying_key());
            Endorsement {
                new_kid: kid.clone(),
                by_kid: thumbprint(k.verifying_key()),
                at: NOW,
                sig: endorse(&k, &kid, NOW, SITE),
            }
        })
        .collect();
    b.routes = (0..12)
        .map(|i| route(Kind::Https, &format!("https://site{i}.example")))
        .collect();
    b.names = vec!["n".repeat(128); 4];
    let raw = sign(&b, &k).unwrap();
    assert!(raw.len() > 48 * 1024 && raw.len() <= CARD_MAX);
    assert!(Book::from_primary(&primary(), &raw, NOW).is_ok());
    b.routes.push(route(Kind::Https, SITE));
    assert_eq!(sign(&b, &k).err(), Some(Error::Length));
}

#[test]
fn route_surface_counts_span_packed_and_unpacked_fields() {
    use rchat_fed::pb::{Malformed, decode_ranged};

    let mut route = vec![0x22, 4, 1, 2, 3, 4, 0x20, 5, 0x22, 3, 1, 2, 3];
    let read = |route: &[u8]| {
        let mut wire = vec![0x42, route.len() as u8];
        wire.extend_from_slice(route);
        decode_ranged::<AddressCardBody>(&wire, CARD_MAX)
    };
    assert_eq!(read(&route).unwrap().routes[0].serves.len(), 8);
    route.extend_from_slice(&[0x20, 1]);
    assert_eq!(read(&route).err(), Some(Malformed::Range));
    assert_eq!(read(&[0x22, 1, 0x80]).err(), Some(Malformed::Decode));
    let too_many_keys = [0x4a, 0].repeat(9);
    assert_eq!(
        decode_ranged::<AddressCardBody>(&too_many_keys, CARD_MAX).err(),
        Some(Malformed::Range)
    );
}
