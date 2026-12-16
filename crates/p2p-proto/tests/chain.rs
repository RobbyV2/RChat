//! Key chains and badge requests against `assets/p2p/chain.json`, which the TypeScript client
//! wrote: both readings of a chain agree on every case.

mod common;

use common::{AT, id, key};
use rchat_p2p_proto::canonical::canonical;
use rchat_p2p_proto::chain::{
    self, BindingError, CHAIN_MAX, ChainError, ChainKey, Head, KEYS_BYTES, Kind,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Expect {
    cr: bool,
    heads: Vec<Head>,
    primary: Vec<String>,
    in_force: Vec<String>,
    frozen: bool,
    refused: Vec<usize>,
    dead: Vec<usize>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    cr: Value,
    chain: Vec<Value>,
    expect: Expect,
}

#[derive(Deserialize)]
struct BindExpect {
    ok: bool,
    head: Option<Head>,
}

#[derive(Deserialize)]
struct BindCase {
    name: String,
    sub: String,
    ik: String,
    ts: i64,
    proof: String,
    cr: Value,
    chain: Vec<Value>,
    expect: BindExpect,
}

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
    bind2: Vec<BindCase>,
}

const VECTORS: &str = include_str!("../../../assets/p2p/chain.json");

#[test]
fn every_chain_vector_reads_as_the_client_reads_it() {
    let Vectors { cases, bind2: _ } = serde_json::from_str(VECTORS).expect("vectors");
    assert!(cases.len() >= 35, "{}", cases.len());
    let case = |name: &str| cases.iter().find(|c| c.name == name).expect(name);
    let torsion = case("a signature whose R has a small-order part is refused");
    assert_eq!(
        (&torsion.expect.refused, &torsion.expect.dead),
        (&vec![1], &vec![])
    );
    for Case {
        name,
        cr,
        chain,
        expect,
    } in &cases
    {
        let ik = cr["ik"].as_str().expect("ik");
        assert_eq!(chain::is_creation(cr), expect.cr, "{name}");
        let Ok(read) = chain::read(cr, chain) else {
            assert!(!expect.cr, "{name}");
            assert_eq!(
                chain::verify(ik, cr, chain).err(),
                Some(ChainError::Creation),
                "{name}"
            );
            continue;
        };
        assert!(expect.cr, "{name}");
        let heads = read.heads();
        let primary: Vec<&str> = heads.iter().filter_map(|h| read.primary_id(h)).collect();
        let in_force: Vec<&str> = heads.iter().filter_map(|h| read.in_force(h)).collect();
        assert_eq!(heads, expect.heads, "{name}");
        assert_eq!(primary, expect.primary, "{name}");
        assert_eq!(in_force, expect.in_force, "{name}");
        assert_eq!(read.frozen(), expect.frozen, "{name}");
        assert_eq!(read.refused_places(), expect.refused, "{name}");
        assert_eq!(read.dead_places(), expect.dead, "{name}");
        assert!(heads.iter().all(|h| read.primary(h).is_some()), "{name}");
        assert_eq!(heads.first().map(|h| h.n), Some(read.top()), "{name}");
        assert_eq!(
            chain::verify(ik, cr, chain).err(),
            expect.refused.first().map(|i| ChainError::Record(*i)),
            "{name}"
        );
        for (i, r) in chain.iter().enumerate() {
            assert_eq!(
                read.verifies(r),
                !expect.refused.contains(&i),
                "{name} record {i}"
            );
        }
        for place in read.record_places() {
            let d = chain::record_id(&chain[place]).expect("a record has an identity");
            assert_eq!(
                read.record(&d).map(chain::record_id),
                Some(Some(d.clone())),
                "{name}"
            );
            assert_eq!(read.dead(&d), expect.dead.contains(&place), "{name}");
            assert_eq!(read.counts(&d), !expect.dead.contains(&place), "{name}");
        }
    }
}

#[test]
fn every_badge_vector_reads_as_the_client_reads_it() {
    let Vectors { cases: _, bind2 } = serde_json::from_str(VECTORS).expect("vectors");
    assert!(bind2.len() >= 17, "{}", bind2.len());
    let size = |name: &str| {
        let case = bind2.iter().find(|c| c.name == name).expect(name);
        canonical(&json!({"cr": case.cr, "chain": case.chain}))
            .expect("canonical")
            .len()
    };
    let largest =
        "the largest valid chain: 8 resets that keep 8 devices each, every at at its largest";
    assert_eq!(size(largest), 136_811);
    assert_eq!(size("a request over KEYS_BYTES is refused"), KEYS_BYTES + 1);
    let mut refused = vec![];
    let mut found = vec![];
    for BindCase {
        name,
        sub,
        ik,
        ts,
        proof,
        cr,
        chain,
        expect,
    } in &bind2
    {
        let got = chain::binding_head(sub, ik, *ts, proof, cr, chain);
        assert_eq!(got.is_ok(), expect.ok, "{name}: {got:?}");
        assert_eq!(got.as_ref().ok(), expect.head.as_ref(), "{name}");
        let request = json!({ "ik": ik, "ts": ts, "proof": proof, "cr": cr, "chain": chain });
        assert_eq!(chain::binding_head_of(sub, &request), expect.head, "{name}");
        match got {
            Ok(head) => found.push((name, head)),
            Err(e) => refused.push((name, e)),
        }
    }
    assert!(found.iter().any(|(n, h)| *n == largest && h.n == CHAIN_MAX));
    let why = |name: &str| refused.iter().find(|(n, _)| *n == name).map(|(_, e)| *e);
    assert_eq!(
        why("a chain of 9 records is refused"),
        Some(BindingError::Size)
    );
    assert_eq!(
        why("a request over KEYS_BYTES is refused"),
        Some(BindingError::Size)
    );
    assert_eq!(why("rival resets are refused"), Some(BindingError::Frozen));
    assert_eq!(
        why("a proof whose R has a small-order part is refused"),
        Some(BindingError::Proof)
    );
    assert_eq!(
        why("a chain record that does not attach is refused"),
        Some(BindingError::Chain(ChainError::Record(0)))
    );
}

// The generator's keys are `SHA-256("rchat-p2p-chain-vector " + name)`.
fn vkey(name: &str) -> rchat_p2p_proto::keys::KeyPair {
    use rchat_crypto::hash::sha256;
    rchat_p2p_proto::keys::KeyPair::from_seed(sha256(
        format!("rchat-p2p-chain-vector {name}").as_bytes(),
    ))
}

#[test]
fn this_build_makes_the_records_of_the_vectors() {
    let Vectors { cases, bind2: _ } = serde_json::from_str(VECTORS).expect("vectors");
    let case = |name: &str| cases.iter().find(|c| c.name == name).expect(name);
    let at = 1_762_400_000_000;
    let (ik, rk, rk2) = (vkey("ik"), vkey("rk"), vkey("rk2"));
    let ck = |name: &str| ChainKey::of(&vkey(name));
    let cr = chain::make_creation(&ik, &rk, &ck("pk0"), at);
    assert_eq!(cr, case("a creation record").cr);
    let h0 = chain::head_of(&cr).unwrap();
    let r1 = chain::make_recovery(&ik.id(), &rk, &h0, &ck("pk1"), &[vkey("d2").id()], at + 1);
    let both = case("a recovery and a reset");
    assert_eq!(r1, both.chain[0]);
    let reset2 = chain::make_reset(
        &ik.id(),
        &rk,
        &rk2,
        &chain::head_of(&r1).unwrap(),
        &ck("pk2"),
        &[vkey("d2").id()],
        at + 2,
    );
    assert_eq!(reset2, both.chain[1]);
    let removal = chain::make_removal(&ik.id(), &rk, &h0, &ck("pkx"), &[vkey("d2").id()], at + 1);
    assert_eq!(
        removal,
        case("a removal: its primary plays recovery").chain[0]
    );
    assert_eq!(chain::kind_of(&r1), Kind::Recovery);
    assert_eq!(chain::kind_of(&reset2), Kind::Reset);
    assert_eq!(chain::kind_of(&removal), Kind::Removal);
    assert!(
        [&r1, &reset2, &removal]
            .into_iter()
            .all(chain::is_chain_record)
    );

    let read = chain::read(&cr, [&r1, &reset2]).unwrap();
    let head = read.heads().remove(0);
    assert_eq!(read.recovery_keys(&head), [ck("rk2"), ck("rk")]);
    assert_eq!(read.trusted(&head), [vkey("d2").id()]);
    assert_eq!(read.signer(&head.d), Some(rk.id().as_str()));
    assert!(read.dead_key(&rk.id()) && !read.dead_key(&rk2.id()));
    assert!(read.under(&h0.d, &head.d) && !read.under(&head.d, &h0.d));
    assert_eq!(read.records(), [&r1, &reset2]);
    // Numbers count by their value, however a peer wrote them.
    let text = serde_json::to_string(&r1).unwrap();
    let other = text
        .replace("\"n\":1,", "\"n\":1.0,")
        .replace("\"v\":1", "\"v\":1e0");
    assert_ne!(other, text);
    let other: Value = serde_json::from_str(&other).unwrap();
    assert!(chain::is_chain_record(&other) && read.verifies(&other));
    assert_eq!(chain::record_id(&other), chain::record_id(&r1));
    let keys = json!({ "cr": cr, "chain": [r1, reset2] });
    assert!(chain::read_keys(&keys).is_some());
    let unordered = json!({ "cr": cr, "chain": [reset2, r1] });
    assert!(chain::read_keys(&unordered).is_none());
}

#[test]
fn records_a_primary_signs_count_only_in_their_epoch() {
    let (ik, rk, pk0, pk1) = (
        key("ik vera"),
        key("rk vera"),
        key("pk0 vera"),
        key("pk1 vera"),
    );
    let me = ik.id();
    let cr = chain::make_creation(&ik, &rk, &ChainKey::of(&pk0), AT);
    let h0 = chain::head_of(&cr).unwrap();
    let r1 = chain::make_recovery(
        &me,
        &rk,
        &h0,
        &ChainKey::of(&pk1),
        &[id("dk vera 2")],
        AT + 10,
    );
    let cert0 = chain::sign_cert2(&pk0, &me, 0, &id("dk vera 3"), AT, "Tablet").unwrap();
    let cert1 = chain::sign_cert2(&pk1, &me, 1, &id("dk vera 4"), AT, "Laptop").unwrap();
    let rev =
        chain::sign_revocation2(&rk, &me, &id("pk1 vera"), 1, &id("dk vera 2"), AT, None).unwrap();
    let certs = [cert0.clone(), cert1.clone()];
    let v1 = [id("dk vera 1")];
    let v1 = || v1.iter().map(String::as_str);

    let first = chain::read(&cr, []).unwrap();
    assert!(first.at_head(&cert0) && !first.at_head(&cert1));
    assert_eq!(
        first.trusted_devices(v1(), &certs, &[]),
        sorted([id("dk vera 1"), id("dk vera 3")])
    );

    let second = chain::read(&cr, [&r1]).unwrap();
    assert!(!second.at_head(&cert0) && second.at_head(&cert1));
    assert_eq!(
        second.trusted_devices(v1(), &certs, &[]),
        sorted([id("dk vera 2"), id("dk vera 4")])
    );
    let head = second.heads().remove(0);
    assert!(second.revokes(&head, &rev));
    assert_eq!(
        second.trusted_devices(v1(), &certs, std::slice::from_ref(&rev)),
        [id("dk vera 4")]
    );
    let by_stranger = chain::sign_revocation2(
        &key("rk thief"),
        &me,
        &id("pk1 vera"),
        1,
        &id("dk vera 4"),
        AT,
        None,
    )
    .unwrap();
    assert!(!second.revokes(&head, &by_stranger));
}

fn sorted<const N: usize>(mut ids: [String; N]) -> Vec<String> {
    ids.sort();
    ids.to_vec()
}
