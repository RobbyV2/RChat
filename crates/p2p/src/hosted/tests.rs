use super::*;
use crate::proto::hosted::{Grant, host_key, issue};
use serde_json::Value;
fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../../assets/p2p/hosted_files.json")).unwrap()
}

#[test]
fn server_tokens_are_bound_to_both_tabs_the_file_and_the_account() {
    let v = &vectors()["grant"];
    let grant = Grant {
        v: 1,
        message_id: 7,
        p2p_id: "f".repeat(32),
        requester: "bob".into(),
        hoster: "alice".into(),
        hoster_peer: "peer-a".into(),
        requester_peer: "peer-b".into(),
        exp: v["expires"].as_i64().unwrap(),
    };
    let key = host_key("secret", "alice", "peer-a");
    let token = issue("secret", &grant);
    assert_eq!(hex(&key), v["key"]);
    assert_eq!(token, v["token"]);
    let check =
        |user, local, from, t| token_user(&key, &token, &grant.p2p_id, user, local, from, t);
    assert_eq!(
        check("Alice", "peer-a", "peer-b", grant.exp - 1).as_deref(),
        Some("bob")
    );
    assert_eq!(check("alice", "peer-a", "peer-b", grant.exp), None);
    assert_eq!(check("alice", "wrong", "peer-b", 0), None);
    assert_eq!(check("alice", "peer-a", "wrong", 0), None);
    assert_eq!(check("wrong", "peer-a", "peer-b", 0), None);
    assert_eq!(
        token_user(&key, &token, "wrong", "alice", "peer-a", "peer-b", 0),
        None
    );
}

#[test]
fn slots_are_per_user_and_release_even_after_a_failed_transfer() {
    let mut s = Serve::default();
    for u in ["a", "b", "a", "b"] {
        assert!(s.admit(u, 0))
    }
    assert!(!s.admit("c", 0));
    s.release("a");
    assert!(!s.admit("b", 0));
    for _ in 2..PER_MINUTE {
        assert!(s.admit("a", 0));
        s.release("a")
    }
    assert!(!s.admit("a", 59999));
    assert!(s.admit("a", 60000));
}

#[test]
fn ack_credit_and_deadline_are_independent() {
    for c in vectors()["chunks"].as_array().unwrap() {
        let mut s = Upload::new(c["size"].as_u64().unwrap(), true, 1000., 20.);
        for size in c["blocks"].as_array().unwrap() {
            assert_eq!(s.poll(0., 0), Send::Chunk(size.as_u64().unwrap()))
        }
        assert_eq!(s.poll(0., 0), Send::End)
    }
    let mut s = Upload::new(ACK_WINDOW * 2, true, 1000., 20.);
    for _ in 0..=ACK_WINDOW / CHUNK {
        assert_eq!(s.poll(0., 0), Send::Chunk(CHUNK))
    }
    assert_eq!(s.poll(0., 0), Send::Wait);
    s.acknowledged(ACK_WINDOW * 2);
    assert_eq!(s.poll(21., 0), Send::Stop);
    s.acknowledged(CHUNK);
    assert_eq!(s.poll(30., 0), Send::Chunk(CHUNK));
    assert_eq!(s.poll(1001., 0), Send::Stop);
}

#[test]
fn downloads_check_sizes_and_digest_and_acknowledge_only_stored_bytes() {
    for c in vectors()["downloads"].as_array().unwrap() {
        let result = (|| {
            let mut d = Download::new(c["size"].as_u64(), c["sha256"].as_str().map(String::from))?;
            d.meta(c["size"].as_u64().unwrap(), false)?;
            for block in c["blocks"].as_array().unwrap() {
                let b = block.as_str().unwrap().as_bytes();
                let n = d.chunk(b)?;
                assert_eq!(d.stored(b.len() as u64)?, n);
            }
            d.finish()
        })();
        let got = match result {
            Ok(true) => "verified",
            Ok(false) => "unverified",
            Err(Error::Short) => "short",
            Err(Error::Over) => "over",
            Err(Error::Mismatch) => "mismatch",
            other => panic!("{other:?}"),
        };
        assert_eq!(got, c["result"]);
    }
    let mut d = Download::new(Some(PENDING_MAX * 2), None).unwrap();
    d.meta(PENDING_MAX * 2, false).unwrap();
    assert_eq!(d.check(PENDING_MAX + 1), Err(Error::Slow));
    assert_eq!(d.stored(1), Err(Error::Over));
    assert_eq!(d.meta(0, false), Err(Error::Missing));
}
