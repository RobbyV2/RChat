use super::{
    device::{Device, now},
    room::Room,
    *,
};
use rchat_p2p_native::{
    EvalPool,
    core::{node, proto::event1},
};
use std::rc::Rc;

#[test]
fn a_contact_move_needs_an_unambiguous_signed_successor() {
    use rchat_p2p_native::core::proto::keys::{KeyPair, sign_cert, sign_revocation};
    let owner = KeyPair::from_seed([1; 32]);
    let original = KeyPair::from_seed([2; 32]);
    let next = KeyPair::from_seed([3; 32]);
    let latest = KeyPair::from_seed([4; 32]);
    let saved = json!({
        "ik":owner.id(),
        "certs":[sign_cert(&owner, &original.pk, 1, "first").unwrap()],
    });
    let cert = sign_cert(&owner, &latest.pk, 3, "last").unwrap();
    let first = sign_revocation(&owner, &original.id(), 2, Some(&next.id())).unwrap();
    let second = sign_revocation(&owner, &next.id(), 3, Some(&latest.id())).unwrap();
    let other = sign_revocation(&owner, &original.id(), 3, Some(&latest.id())).unwrap();
    for revs in [json!([]), json!([second]), json!([first, second, other])] {
        assert!(runtime::moved_card(&saved, &cert, &json!({"revs":revs}), 8).is_err());
    }
    let updated = runtime::moved_card(&saved, &cert, &json!({"revs":[first,second]}), 8).unwrap();
    assert_eq!(updated["certs"], json!([cert]));
    assert_eq!(updated["revs"], json!([first, second]));
}

#[tokio::test]
async fn signed_history_rejects_tampering_and_replay_and_keeps_ids() {
    let dir = tempfile::tempdir().unwrap();
    let policy = limits::registry().local([("acl.workers", 1.)]);
    let first = Device::start(
        Slot::test(dir.path().join("first")),
        Start::Create("First".into()),
        policy.clone(),
    )
    .await
    .unwrap();
    let second = Device::start(
        Slot::test(dir.path().join("second")),
        Start::Create("Second".into()),
        policy.clone(),
    )
    .await
    .unwrap();
    let me = first.ik.id();
    let other = second.ik.id();
    let id = node::room_id(&me, &other).unwrap();
    let mut room = Room::new(&id, &me, &policy, Rc::new(EvalPool::new(&policy).unwrap()));
    room.set_contact(card::decode_card(&second.public("chat.example").unwrap().card).unwrap())
        .unwrap();
    let at = now();
    let (expected, wire) = event1::build_event(
        &second.ik,
        &second.dk,
        &id,
        "msg",
        &json!({"body":"hello"}),
        &[],
        0,
        at,
    )
    .unwrap();
    let mut changed = wire.clone();
    changed["c"]["body"] = "different".into();
    assert!(
        room.ingest(&first, &changed, at, false, false)
            .await
            .is_err()
    );
    assert!(room.ingest(&first, &wire, at, true, false).await.is_err());
    for expected_new in [true, false] {
        let (actual, new) = room.ingest(&first, &wire, at, false, false).await.unwrap();
        assert_eq!(actual, expected);
        assert_eq!(new, expected_new);
    }
    let posts = room.history(&first, &id, None, None).await.unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].author.username, other);
    assert!(!posts[0].local);
    let local = room
        .sign(&first, "msg", &json!({"body":"reply","reply":expected}))
        .await
        .unwrap();
    assert_eq!(local["ev"]["prev"], json!([expected]));
    assert_eq!(local["ev"]["depth"], 1);
    let invalid = room
        .sign(&first, "edit", &json!({"body":"foreign","target":expected}))
        .await
        .unwrap();
    assert!(
        room.ingest(&first, &invalid, at, true, false)
            .await
            .is_err()
    );

    let (reply, _) = room.ingest(&first, &local, at, true, false).await.unwrap();
    assert_eq!(room.outbound(&first, &reply).await, Some(local));
    assert!(room.may_share(&other, &second.dk.id(), &id, &reply).await);
    assert!(!room.may_share(&other, &first.dk.id(), &id, &reply).await);
    let edit = room
        .sign(&first, "edit", &json!({"body":"changed","target":reply}))
        .await
        .unwrap();
    let (edited, _) = room.ingest(&first, &edit, at, true, false).await.unwrap();
    let deletion = room
        .sign(&first, "redact", &json!({"target":reply}))
        .await
        .unwrap();
    room.ingest(&first, &deletion, at, true, false)
        .await
        .unwrap();
    assert!(room.outbound(&first, &reply).await.is_none());
    let mut rows = Vec::new();
    room.export(&mut rows);
    let exported = |id: &str| &rows.iter().find(|(_, row, _)| row["id"] == id).unwrap().1;
    for id in [&reply, &edited] {
        let row = exported(id);
        assert_eq!(row["redacted"], true);
        assert!(row["wire"]["c"].is_null());
        assert_eq!(event1::claimed_id(&row["wire"]).as_ref(), Some(id));
    }
    assert_eq!(exported(&expected)["wire"]["c"]["body"], "hello");
}

#[tokio::test]
async fn room_member_pages_exclude_nonmembers_and_have_an_exclusive_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let policy = limits::registry().local([("acl.workers", 1.)]);
    let device = Device::start(
        Slot::test(dir.path().join("members")),
        Start::Create("Reader".into()),
        policy.clone(),
    )
    .await
    .unwrap();
    let me = device.ik.id();
    let mut room = Room::new(
        "room",
        &me,
        &policy,
        Rc::new(EvalPool::new(&policy).unwrap()),
    );
    room.summary["members"][&me] = json!({"m":"join"});
    for n in 0..50 {
        room.summary["members"][format!("user{n}")] = json!({"m":"join"});
    }
    room.summary["members"]["banned"] = json!({"m":"ban"});
    let first = room.members(&device, None, |_| false).unwrap();
    assert_eq!(first.value.len(), 50);
    let last = room.members(&device, first.next_cursor, |_| false).unwrap();
    assert_eq!(last.value.len(), 1);
    assert!(last.next_cursor.is_none());
    assert!(
        first
            .value
            .iter()
            .all(|person| person.author != last.value[0].author)
    );
    assert!(
        room.members(&device, Some("banned".into()), |_| false)
            .is_err()
    );
    room.summary["members"][&me]["m"] = "leave".into();
    assert!(room.members(&device, None, |_| false).is_err());
}

#[test]
fn relay_only_requires_unexpired_authenticated_udp_turn() {
    let ice = |urls: &[&str], password: Option<&str>| {
        serde_json::from_value::<crate::api::IceServers>(json!({
            "ice_servers":[{"urls":urls, "username":"user", "credential":password}],
            "expires_at":120,
        }))
        .unwrap()
    };
    let udp = "turn:relay.example:3478?transport=udp";
    let pass = Some("credential");
    assert!(relays(ice(&[udp], pass), 120).is_err());
    assert!(relays(ice(&[udp], None), 10).is_err());
    for bad in [
        "stun:relay.example",
        "turns:relay.example",
        "turn:relay.example?transport=tcp",
        "turn:127.0.0.1",
        "turn:user@relay.example",
    ] {
        assert!(relays(ice(&[bad], pass), 10).is_err());
        assert_eq!(relays(ice(&[bad, udp], pass), 10).unwrap().len(), 1);
    }
}

mod loopback;
