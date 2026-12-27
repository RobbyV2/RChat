use prost::Message;
use rchat_crypto::sig::SigningKey;
use rchat_fed::{
    call::{Origin, Ports, Signer},
    health::TheirPolicy,
    hello::{Peer, answer},
    keys::{KeySet, SUITE, thumbprint},
    levels::Service,
    pb::{FeatureLevel, FeaturePolicy, Hello, HelloAnswer, HelloResponse, Policy},
};

fn pair() -> (Signer, Origin, KeySet, HelloAnswer) {
    let key = SigningKey::from_seed(SUITE, &[8; 32]);
    let kid = thumbprint(key.verifying_key());
    let origin = Origin::accept("https://chat.example:8443", &Ports::Any).unwrap();
    let keys = KeySet::from([(kid.clone(), key.verifying_key().clone())]);
    let signer = Signer {
        key,
        kid: kid.clone(),
        origin: origin.as_str().into(),
        instance_id: "id".into(),
        hello_rev: 1,
    };
    let features = ["core", "letters", "letters.files"]
        .into_iter()
        .map(|name| FeatureLevel {
            name: name.into(),
            level: 1,
            min: 1,
        })
        .collect();
    let hello = Hello {
        software: "rchat".into(),
        version: "test".into(),
        instance_id: "id".into(),
        origin: origin.as_str().into(),
        majors: vec![1],
        features,
        call_kids: vec![kid],
        suites: vec![u32::from(SUITE.id())],
        rev: 1,
        ..Default::default()
    };
    let reply = HelloAnswer {
        callee: Some(hello),
        policy: vec![FeaturePolicy {
            name: "letters".into(),
            policy: Policy::Refused as i32,
        }],
        now: 1234,
    };
    (signer, origin, keys, reply)
}

#[test]
fn proof_binds_the_call_the_origin_and_all_policy_bytes() {
    let (signer, origin, keys, reply) = pair();
    let jti = [3; 16];
    let body = answer(&signer, &jti, reply).encode_to_vec();
    let peer = Peer::callee(&origin, &jti, &body, &keys).unwrap();
    assert_eq!(
        peer.hello.policy[&Service::LetterFiles],
        TheirPolicy::Refused
    );
    assert!(Peer::callee(&origin, &[4; 16], &body, &keys).is_err());
    let other = Origin::accept("https://other.example", &Ports::Any).unwrap();
    assert!(Peer::callee(&other, &jti, &body, &keys).is_err());
    let mut changed = HelloResponse::decode(body.as_slice()).unwrap();
    changed.answer.push(0);
    assert!(Peer::callee(&origin, &jti, &changed.encode_to_vec(), &keys).is_err());
}

#[test]
fn optional_sealed_policy_does_not_close_clear_letters() {
    let (signer, origin, keys, mut reply) = pair();
    let jti = [9; 16];
    let h = reply.callee.as_mut().unwrap();
    h.features.push(FeatureLevel {
        name: "letters.sealed".into(),
        level: 1,
        min: 1,
    });
    reply.policy[0].name = "letters.sealed".into();
    let body = answer(&signer, &jti, reply).encode_to_vec();
    let peer = Peer::callee(&origin, &jti, &body, &keys).unwrap();
    assert!(peer.sealed_refused);
    assert!(!peer.hello.policy.contains_key(&Service::Letters));
}

#[test]
fn malformed_claims_cannot_enter_the_compatibility_table() {
    let (signer, origin, keys, reply) = pair();
    let jti = [5; 16];
    for case in 0..10 {
        let mut candidate = reply.clone();
        let h = candidate.callee.as_mut().unwrap();
        match case {
            0 => h.features.push(h.features[0].clone()),
            1 => h.features[1].min = 2,
            2 => h.majors.clear(),
            3 => h.origin = "https://other.example".into(),
            4 => h.call_kids.clear(),
            5 => h.suites.clear(),
            6 => h.budgets.push(Default::default()),
            7 => h.budgets.push(rchat_fed::pb::ServiceBudget {
                service: "future".into(),
                calls_per_minute: 1,
            }),
            8 => {
                h.budgets = vec![
                    rchat_fed::pb::ServiceBudget {
                        service: "future".into(),
                        calls_per_minute: 0,
                    };
                    2
                ]
            }
            _ => candidate.policy.push(candidate.policy[0].clone()),
        }
        let body = answer(&signer, &jti, candidate).encode_to_vec();
        assert!(Peer::callee(&origin, &jti, &body, &keys).is_err());
    }
}
