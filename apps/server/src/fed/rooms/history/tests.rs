use super::*;

#[test]
fn checkpoint_parts_require_the_same_frontier_size_and_digest() {
    let room = vec![3; 32];
    let frontier = vec![2; 32];
    let bytes = serde_json::to_vec(
        &json!({"cp":{"frontier":[b64u(&frontier)]},"padding":"x".repeat(BODY)}),
    )
    .unwrap();
    let offer = offer(bytes.clone(), 1024).unwrap();
    let manifest: Manifest = serde_json::from_slice(offer.strip_prefix(MANIFEST).unwrap()).unwrap();
    let mut req = pb::CheckpointRequest {
        room: room.clone(),
        frontier: frontier.clone(),
        part: 0,
    };
    let first = page(bytes.clone(), &req, true).unwrap();
    assert!(!first.last);
    req.part = 1;
    let last = page(bytes.clone(), &req, true).unwrap();
    assert!(last.last);
    let mut output = Vec::new();
    assert!(manifest.check(&room, 1, last.clone(), &mut output).is_err());
    manifest.check(&room, 0, first, &mut output).unwrap();
    let mut tampered = last.clone();
    tampered.data[0] ^= 1;
    assert!(
        manifest
            .check(&room, 1, tampered, &mut output.clone())
            .is_err()
    );
    manifest.check(&room, 1, last, &mut output).unwrap();
    assert_eq!(output, bytes);
    req.part = 2;
    assert!(page(bytes.clone(), &req, true).is_err());
    req.frontier.clear();
    req.part = 0;
    assert!(page(bytes, &req, true).is_err());
}

use crate::{
    api::test_util::{add_member, done, site_sets},
    instance::Instance,
    ws::Hub,
};
use std::{path::PathBuf, sync::Arc};

async fn node(tag: &str, origin: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    site_sets(
        &state,
        json!({"fed":true,"fed_servers_hold":"any","threads":true,"replies":true}),
    )
    .await;
    (state, path)
}

async fn garden(state: &AppState) -> i64 {
    db::NewUser::plain("owner").add(&state.db).await;
    let now = state.clock.unix();
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at,join_messages,leave_messages)
        VALUES('garden','Garden','owner',$1,0,0)",
    )
    .bind(now - 86400)
    .execute(&state.db)
    .await
    .unwrap();
    add_member(&state.db, "garden", "owner", 1, 0, now - 86400).await;
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('garden','general',$1) RETURNING id",
    )
    .bind(now - 86400)
    .fetch_one(&state.db)
    .await
    .unwrap()
}

async fn share(state: &AppState) -> Result<String, ApiError> {
    let sealer = secrets::Sealer::of(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    lock_owner(&mut tx, "garden", "owner").await?;
    Box::pin(sharing::start(
        state,
        &mut tx,
        &sealer,
        "garden",
        "owner",
        "copy.example",
    ))
    .await?;
    let id =
        sqlx::query_scalar("SELECT room FROM fed_rooms WHERE server='garden' AND state='offered'")
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(id)
}

#[test]
fn custody_proofs_require_both_keys_and_the_exact_admission() {
    let proposed = Keys::new().unwrap();
    let other = Keys::new().unwrap();
    let proof = bindings::proof(&proposed, "seat-a").unwrap();
    let verify = |who: &Keys, device: &Keys, seat: &str| {
        bindings::verify_proof(&who.ik.id(), &device.dk.id(), seat, &proof)
    };
    verify(&proposed, &proposed, "seat-a").unwrap();
    assert!(verify(&proposed, &proposed, "seat-b").is_err());
    assert!(verify(&proposed, &other, "seat-a").is_err());
    assert!(verify(&other, &proposed, "seat-a").is_err());
}

#[tokio::test]
async fn migration_uses_configured_limits_and_keeps_the_complete_device_chain() {
    let (home, path) = node("migration_large", "https://home.example").await;
    let channel = garden(&home).await;
    let now = home.clock.unix();
    let mut limits = (*home.limits).clone();
    limits.fed_shared_acl_events = 75_000;
    limits.server_members_max = 0;
    limits.server_channels_max = 40;
    let home = home.with_limits(Arc::new(limits));
    assert_eq!(sharing::acl_limit(&home), 75_000);
    assert!(sharing::member_limit(&home) > 25_000);
    for i in 1..=32 {
        let name = format!("reader{i}");
        db::NewUser::plain(&name).add(&home.db).await;
        add_member(&home.db, "garden", &name, 0, 0, now - 10).await;
    }
    let mut tx = db::begin_write(&home.db).await.unwrap();
    for i in 1..=16 {
        sqlx::query(
            "INSERT INTO channels(server,name,created_at,position) VALUES('garden',$1,$2,$3)",
        )
        .bind(format!("more{i}"))
        .bind(now - 60)
        .bind(i64::from(i))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    for i in 1..=501 {
        sqlx::query(
            "INSERT INTO messages(channel_id,author,created_at,content) VALUES($1,'owner',$2,$3)",
        )
        .bind(channel)
        .bind(now - 20)
        .bind(format!("post {i}"))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let room = Box::pin(share(&home)).await.unwrap();
    let offer = delivery::offer(&home.db, &room).await.unwrap();
    assert_eq!(offer.members, 33);
    assert!(offer.acl_events >= 1 + 17 + 2 * 32);
    let count = offer.acl_events as usize;
    let records:Vec<(i64,Option<i64>)>=sqlx::query_as(
        "SELECT seq,message FROM fed_room_log WHERE room=$1 AND author=(SELECT owner_ik FROM fed_rooms WHERE room=$1) ORDER BY position")
        .bind(&room).fetch_all(&home.db).await.unwrap();
    assert_eq!(records.iter().filter(|(_, id)| id.is_some()).count(), 501);
    assert!(
        records
            .iter()
            .enumerate()
            .all(|(i, (seq, _))| i as i64 == *seq)
    );
    let prefix: Vec<u8> = sqlx::query_scalar("SELECT checkpoint FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&home.db)
        .await
        .unwrap();
    assert!(engine::verify_bounded(&room, &prefix, now * 1000, count - 1).is_err());
    let checked = work(move || engine::verify_bounded(&room, &prefix, now * 1000, count))
        .await
        .unwrap();
    assert_eq!(checked.len(), count);
    done(home, path).await;
}

#[tokio::test]
async fn verified_replies_use_local_ids_and_only_expired_home_archives_are_collected() {
    let (home, hp) = node("history_home", "https://home.example").await;
    let (copy, cp) = node("history_copy", "https://copy.example").await;
    let channel = garden(&home).await;
    let occupied = garden(&copy).await;
    let now = home.clock.unix();
    sqlx::query("INSERT INTO messages(channel_id,author,created_at,content) VALUES($1,'owner',$2,'unrelated')")
        .bind(occupied).bind(now).execute(&copy.db).await.unwrap();
    let root:i64=sqlx::query_scalar("INSERT INTO messages(channel_id,author,created_at,content) VALUES($1,'owner',$2,'root') RETURNING id")
        .bind(channel).bind(now-20).fetch_one(&home.db).await.unwrap();
    sqlx::query("INSERT INTO messages(channel_id,author,created_at,content,thread_root_id,reply_to) VALUES($1,'owner',$2,'answer',$3,$3)")
        .bind(channel).bind(now-10).bind(root).execute(&home.db).await.unwrap();
    let id = Box::pin(share(&home)).await.unwrap();
    let h = peers::origin("home.example").unwrap();
    let c = peers::origin("copy.example").unwrap();
    let offer = delivery::offer(&home.db, &id).await.unwrap();
    Box::pin(sharing::accept(&copy, &h, offer)).await.unwrap();
    let link = holders::Link::get(&mut home.db.acquire().await.unwrap(), &id, c.authority())
        .await
        .unwrap();
    delivery::offered(&home.db, &link, true, now).await.unwrap();
    let sent = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(&id)
        .fetch_one(&home.db)
        .await
        .unwrap();
    let batch = delivery::batch_for(&home.db, &link, sent).await.unwrap();
    let reply = Box::pin(protocol::push(&copy, &h, batch.request))
        .await
        .unwrap();
    delivery::ack_for(&home.db, &link, sent, batch.through, &batch.ids, reply, now)
        .await
        .unwrap();
    let (local, thread, quote, stamp, server): (i64, i64, i64, i64, String) = sqlx::query_as(
        "SELECT m.id,r.thread_root_id,r.reply_to,r.created_at,c.server FROM messages m
         JOIN messages r ON r.thread_root_id=m.id JOIN channels c ON c.id=m.channel_id
         WHERE m.content='root' AND r.content='answer'",
    )
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_ne!(local, root);
    assert_eq!((local, local, now - 10), (thread, quote, stamp));
    assert_eq!(server, "garden (home.example)");
    let leave = pb::RoomsServiceLeaveRequest {
        room: id_bytes(&id).unwrap(),
        why: pb::LeaveReason::Stopped as i32,
    };
    assert!(
        protocol::leave(&copy, &h, leave.clone())
            .await
            .unwrap()
            .found
    );
    assert!(protocol::leave(&home, &c, leave).await.unwrap().found);
    let until: i64 =
        sqlx::query_scalar("SELECT archived_until FROM fed_room_archives WHERE room=$1")
            .bind(&id)
            .fetch_one(&home.db)
            .await
            .unwrap();
    assert!(until >= now + RETENTION);
    let room_count = |db: Db| async move {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM fed_rooms")
            .fetch_one(&db)
            .await
            .unwrap()
    };
    expire(&home.db, until - 1).await.unwrap();
    assert_eq!(room_count(home.db.clone()).await, 1);
    expire(&home.db, until).await.unwrap();
    expire(&copy.db, until + RETENTION).await.unwrap();
    assert_eq!(room_count(home.db.clone()).await, 0);
    assert_eq!(room_count(copy.db.clone()).await, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM messages WHERE content IN ('root','answer')"
        )
        .fetch_one(&home.db)
        .await
        .unwrap(),
        2
    );
    let next = Box::pin(share(&home)).await.unwrap();
    let offered = delivery::offer(&home.db, &next).await.unwrap();
    let genesis = Event::parse(offered.genesis).unwrap();
    assert_ne!(next, id);
    assert_eq!(genesis.value["c"]["shared"]["from"], id);
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn confirmation_requires_an_admitted_signed_join_and_current_seat() {
    let (home, hp) = node("confirm_home", "https://home.example").await;
    let (copy, cp) = node("confirm_copy", "https://copy.example").await;
    garden(&home).await;
    let other = garden(&copy).await;
    let h = peers::origin("home.example").unwrap();
    let c = peers::origin("copy.example").unwrap();
    let _ = crate::fed::tests::introduce(&home, &copy).await;
    let _ = crate::fed::tests::introduce(&copy, &home).await;
    let tag = "a".repeat(32);
    db::NewUser::plain("alice").add(&copy.db).await;
    sqlx::query(
        "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
        VALUES('alice','home.example','garden','active',1,1,5)",
    )
    .execute(&copy.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_joined_tags(username,host,server,generation,tag)
        VALUES('alice','home.example','garden',5,$1)",
    )
    .bind(&tag)
    .execute(&copy.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_people(name,username,host,display_name,profile_at,first_seen,last_seen)
        VALUES('alice@copy.example','alice','copy.example','Alice',1,1,1)",
    )
    .execute(&home.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO server_fed(server,members_in,updated_at) VALUES('garden','any',1)")
        .execute(&home.db)
        .await
        .unwrap();
    add_member(
        &home.db,
        "garden",
        "alice@copy.example",
        0,
        0,
        home.clock.unix(),
    )
    .await;
    sqlx::query(
        "INSERT INTO fed_holder_tags(server,name,tag) VALUES('garden','alice@copy.example',$1)",
    )
    .bind(&tag)
    .execute(&home.db)
    .await
    .unwrap();
    let id = Box::pin(share(&home)).await.unwrap();
    let offer = delivery::offer(&home.db, &id).await.unwrap();
    Box::pin(sharing::accept(&copy, &h, offer)).await.unwrap();
    let link = holders::Link::get(&mut home.db.acquire().await.unwrap(), &id, c.authority())
        .await
        .unwrap();
    delivery::offered(&home.db, &link, true, home.clock.unix())
        .await
        .unwrap();
    let request = Box::pin(delivery::proposal(&copy, &id, &h))
        .await
        .unwrap()
        .unwrap();
    let mut bad = request.clone();
    bad.sig.clear();
    assert!(Box::pin(protocol::custody(&home, &c, bad)).await.is_err());
    assert!(
        Box::pin(protocol::custody(&home, &c, request.clone()))
            .await
            .unwrap()
            .found
    );
    let sent = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(&id)
        .fetch_one(&home.db)
        .await
        .unwrap();
    let grant = delivery::batch_for(&home.db, &link, sent).await.unwrap();
    let reply = Box::pin(protocol::push(&copy, &h, grant.request))
        .await
        .unwrap();
    assert_eq!(reply.stored, grant.ids);
    let wire: Vec<u8> = sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 AND local_event=1 AND seq=0",
    )
    .bind(&id)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    let join = Event::parse(wire.clone()).unwrap();
    let confirm = pb::CustodyRequest {
        room: request.room,
        ik: request.ik,
        record: wire,
        step: pb::CustodyStep::Confirm as i32,
        ..Default::default()
    };
    for _ in 0..2 {
        let receipt = Box::pin(protocol::custody(&home, &c, confirm.clone()))
            .await
            .unwrap();
        let mut altered = receipt.clone();
        altered.record[0] ^= 1;
        assert!(
            bindings::confirmed(&copy, &id, &h, &join, altered)
                .await
                .is_err()
        );
        bindings::confirmed(&copy, &id, &h, &join, receipt)
            .await
            .unwrap();
    }
    sqlx::query(
        "UPDATE fed_holder_tags SET tag=$1 WHERE server='garden' AND name='alice@copy.example'",
    )
    .bind("b".repeat(32))
    .execute(&home.db)
    .await
    .unwrap();
    assert!(
        Box::pin(protocol::custody(&home, &c, confirm))
            .await
            .is_err()
    );
    let mapped: i64 = sqlx::query_scalar("SELECT channel FROM fed_room_channels WHERE room=$1")
        .bind(&id)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    sqlx::query("INSERT INTO channel_perms(channel_id,subject) VALUES($1,'u:alice'),($1,'u:bob'),($2,'u:alice')")
        .bind(mapped).bind(other).execute(&mut *tx).await.unwrap();
    detach(&mut tx, "home.example", "garden", "alice")
        .await
        .unwrap();
    let kept: Vec<(i64, String)> =
        sqlx::query_as("SELECT channel_id,subject FROM channel_perms ORDER BY channel_id")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        kept,
        vec![(other, "u:alice".into()), (mapped, "u:bob".into())]
    );
    tx.commit().await.unwrap();
    done(home, hp).await;
    done(copy, cp).await;
}
