//! Exercise real checkpoint creation, admission, projection and exact
//! acknowledgements without a network scheduler or out-of-band cursors.
use super::*;
use crate::{
    api::test_util::{add_member, done, site_sets},
    fed::tests::introduce,
    instance::Instance,
    ws::Hub,
};
use holders::Link;
use std::path::PathBuf;

async fn node(tag: &str, origin: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    site_sets(
        &state,
        json!({"fed":true,"fed_servers_hold":"any","fed_servers_in":"any","fed_servers_out":"any"}),
    )
    .await;
    (state, path)
}

async fn garden(state: &AppState) {
    db::NewUser::plain("owner").add(&state.db).await;
    let now = state.clock.unix();
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at,join_messages,leave_messages)
        VALUES('garden','Garden','owner',$1,0,0)",
    )
    .bind(now)
    .execute(&state.db)
    .await
    .unwrap();
    add_member(&state.db, "garden", "owner", 1, 0, now).await;
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('garden','general',$1)")
        .bind(now)
        .execute(&state.db)
        .await
        .unwrap();
}

async fn add(state: &AppState, host: &str) -> Result<Link, ApiError> {
    let sealer = secrets::Sealer::of(&state.db).await.unwrap();
    let mut tx = db::begin_write(&state.db).await?;
    lock_owner(&mut tx, "garden", "owner").await?;
    Box::pin(sharing::start(
        state, &mut tx, &sealer, "garden", "owner", host,
    ))
    .await?;
    let id: String = sqlx::query_scalar(links!(
        "SELECT room FROM links WHERE host=$1 AND state='offered'"
    ))
    .bind(host)
    .fetch_one(&mut *tx)
    .await?;
    let link = Link::get(&mut tx, &id, host).await?;
    tx.commit().await?;
    Ok(link)
}

async fn remove(state: &AppState, link: &Link) {
    let mut tx = db::begin_write(&state.db).await.unwrap();
    lock_owner(&mut tx, "garden", "owner").await.unwrap();
    holders::remove(state, &mut tx, "garden", &link.host, "owner")
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn active(state: &AppState) -> String {
    let mut conn = state.db.acquire().await.unwrap();
    kind(&mut conn, "garden").await.unwrap()
}

async fn secrets_left(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM fed_room_identities WHERE secrets IS NOT NULL")
        .fetch_one(&state.db)
        .await
        .unwrap()
}

async fn cursor(state: &AppState, link: &Link) -> i64 {
    sqlx::query_scalar(links!("SELECT sent FROM links WHERE room=$1 AND host=$2"))
        .bind(&link.id)
        .bind(&link.host)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

async fn deliver(from: &AppState, to: &AppState, link: &Link) {
    let sent = cursor(from, link).await;
    let batch = delivery::batch_for(&from.db, link, sent).await.unwrap();
    assert!(!batch.ids.is_empty());
    let origin = peers::origin(&here(from).unwrap()).unwrap();
    let reply = Box::pin(protocol::push(to, &origin, batch.request))
        .await
        .unwrap();
    assert_eq!(
        reply.stored, batch.ids,
        "refused {:?}, later {:?}",
        reply.refused, reply.later
    );
    delivery::ack_for(
        &from.db,
        link,
        sent,
        batch.through,
        &batch.ids,
        reply,
        from.clock.unix(),
    )
    .await
    .unwrap();
}

async fn post_text(state: &AppState, actor: &str, text: &str) {
    let mut tx = db::begin_write(&state.db).await.unwrap();
    let channel: i64 = sqlx::query_scalar("SELECT id FROM channels WHERE server='garden'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let id:i64=sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at,kind) VALUES($1,$2,$3,$4,'user') RETURNING id")
        .bind(channel).bind(actor).bind(text).bind(state.clock.unix()).fetch_one(&mut *tx).await.unwrap();
    Box::pin(post(state, &mut tx, channel, id, actor, true))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn split_redaction(home: &AppState, copy: &AppState, link: &Link) {
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let (channel, id): (i64, i64) = sqlx::query_as(
        "SELECT channel_id,id FROM messages WHERE content='only for the remaining holder'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    Box::pin(redact(home, &mut tx, channel, id, "owner"))
        .await
        .unwrap();
    sqlx::query("DELETE FROM messages WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let sent = cursor(home, link).await;
    let batch = delivery::batch_for(&home.db, link, sent).await.unwrap();
    let mut partial = batch.request;
    let seal = partial.events.pop().unwrap();
    assert_eq!(Event::parse(seal).unwrap().field("t"), "seal");
    let reply = Box::pin(protocol::push(
        copy,
        &peers::origin("home.example").unwrap(),
        partial,
    ))
    .await
    .unwrap();
    assert_eq!(reply.stored, batch.ids[..batch.ids.len() - 1]);
    let count = "SELECT COUNT(*) FROM messages WHERE content='only for the remaining holder'";
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&copy.db)
            .await
            .unwrap(),
        1
    );
    // Replaying the unsealed prefix must still apply its seal exactly once.
    Box::pin(deliver(home, copy, link)).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&copy.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn seven_remote_slots_refusal_and_last_departure() {
    let (home, path) = node("partner_slots", "https://home.example").await;
    garden(&home).await;
    let mut links = vec![];
    for n in 1..=7 {
        links.push(
            Box::pin(add(&home, &format!("copy{n}.example")))
                .await
                .unwrap(),
        );
    }
    assert!(links.iter().all(|link| link.id == links[0].id));
    assert!(Box::pin(add(&home, "copy1.example")).await.is_err());
    assert!(Box::pin(add(&home, "copy8.example")).await.is_err());
    assert_eq!(active(&home).await, "sharing");
    assert_eq!(
        Link::due(&home.db, home.clock.unix()).await.unwrap().len(),
        7
    );
    delivery::offered(&home.db, &links[0], false, home.clock.unix())
        .await
        .unwrap();
    assert_eq!(secrets_left(&home).await, 1);
    let eighth = Box::pin(add(&home, "copy8.example")).await.unwrap();
    assert_eq!(eighth.id, links[0].id);
    for link in &links {
        remove(&home, link).await;
    }
    assert_eq!(active(&home).await, "sharing");
    assert_eq!(secrets_left(&home).await, 1);
    remove(&home, &eighth).await;
    // An offer reply received after cancellation cannot re-open this room.
    delivery::offered(&home.db, &eighth, true, home.clock.unix())
        .await
        .unwrap();
    assert_eq!(secrets_left(&home).await, 0);
    assert_eq!(active(&home).await, "home");
    let fresh = Box::pin(add(&home, "copy1.example")).await.unwrap();
    assert_ne!(fresh.id, links[0].id);
    assert_eq!(secrets_left(&home).await, 1);
    done(home, path).await;
}

#[tokio::test]
async fn signed_history_and_custody_follow_each_cursor_and_revocation() {
    let (home, hp) = node("partner_origin", "https://home.example").await;
    let (first, fp) = node("partner_first", "https://first.example").await;
    let (second, sp) = node("partner_second", "https://second.example").await;
    garden(&home).await;
    let h = peers::origin("home.example").unwrap();
    let f = peers::origin("first.example").unwrap();
    let s = peers::origin("second.example").unwrap();
    let _ = introduce(&home, &first).await;
    let _ = introduce(&home, &second).await;
    let _ = introduce(&first, &second).await;
    db::NewUser::plain("alice").add(&first.db).await;
    sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at) VALUES('alice','home.example','garden','active',1,1)")
        .execute(&first.db).await.unwrap();
    sqlx::query(
        "INSERT INTO fed_people(name,username,host,display_name,profile_at,first_seen,last_seen)
        VALUES('alice@first.example','alice','first.example','Alice',1,1,1)",
    )
    .execute(&home.db)
    .await
    .unwrap();
    add_member(
        &home.db,
        "garden",
        "alice@first.example",
        0,
        0,
        home.clock.unix(),
    )
    .await;
    sqlx::query("INSERT INTO server_fed(server,members_in,updated_at) VALUES('garden','any',1)")
        .execute(&home.db)
        .await
        .unwrap();

    let a = Box::pin(add(&home, f.authority())).await.unwrap();
    let offer = delivery::offer_for(&home.db, &a).await.unwrap();
    assert!(
        !Box::pin(protocol::offer(&second, &h, offer.clone()))
            .await
            .unwrap()
            .accepted
    );
    assert!(
        Box::pin(protocol::offer(&first, &h, offer))
            .await
            .unwrap()
            .accepted
    );
    delivery::offered(&home.db, &a, true, home.clock.unix())
        .await
        .unwrap();
    let proposal = delivery::proposal(&first, &a.id, &h)
        .await
        .unwrap()
        .unwrap();
    assert!(
        Box::pin(protocol::custody(&home, &f, proposal))
            .await
            .unwrap()
            .found
    );
    Box::pin(deliver(&home, &first, &a)).await;
    let reverse = Link::get(&mut first.db.acquire().await.unwrap(), &a.id, h.authority())
        .await
        .unwrap();
    Box::pin(post_text(&first, "alice", "before the next offer")).await;
    Box::pin(deliver(&first, &home, &reverse)).await;
    let b = Box::pin(add(&home, s.authority())).await.unwrap();
    let offer = delivery::offer_for(&home.db, &b).await.unwrap();
    let original_transfer = offer.server.clone();
    let mut tampered = offer.clone();
    let mut transfer: Value = serde_json::from_slice(&tampered.server).unwrap();
    transfer["invitation"]["c"]["on"] = json!(false);
    tampered.server = serde_json::to_vec(&transfer).unwrap();
    assert!(
        !Box::pin(protocol::offer(&second, &h, tampered))
            .await
            .unwrap()
            .accepted
    );
    assert!(
        Box::pin(protocol::offer(&second, &h, offer))
            .await
            .unwrap()
            .accepted
    );
    delivery::offered(&home.db, &b, true, home.clock.unix())
        .await
        .unwrap();
    let checkpoint = protocol::checkpoint(
        &home,
        &s,
        pb::CheckpointRequest {
            room: id_bytes(&b.id).unwrap(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(checkpoint.data, original_transfer);
    let sent = cursor(&home, &b).await;
    let prior = cursor(&home, &a).await;
    assert!(prior > sent);
    let mut forged = delivery::batch_for(&home.db, &b, sent).await.unwrap();
    let wire = forged
        .request
        .events
        .iter_mut()
        .find(|w| Event::parse(w.to_vec()).unwrap().field("t") == "join")
        .unwrap();
    let mut event = Event::parse(wire.clone()).unwrap();
    event.value["door"]["sig"] = json!("AAAA");
    *wire = rchat_p2p_proto::canonical::canonical_bytes(&event.value).unwrap();
    let reply = Box::pin(protocol::push(&second, &h, forged.request))
        .await
        .unwrap();
    assert!(!reply.refused.is_empty());
    assert!(
        delivery::ack_for(
            &home.db,
            &b,
            sent,
            forged.through,
            &forged.ids,
            reply,
            home.clock.unix()
        )
        .await
        .is_err()
    );
    assert_eq!(cursor(&home, &b).await, sent);
    assert!(
        sqlx::query("SELECT 1 FROM members WHERE username='alice@first.example'")
            .fetch_optional(&second.db)
            .await
            .unwrap()
            .is_none()
    );
    Box::pin(deliver(&home, &second, &b)).await;
    assert_eq!(cursor(&home, &a).await, prior);
    let delivered = cursor(&home, &b).await;
    delivery::reconcile_for(
        &home.db,
        &b,
        delivered,
        pb::HeadsResponse {
            found: true,
            ..Default::default()
        },
        home.clock.unix(),
    )
    .await
    .unwrap();
    assert_eq!(cursor(&home, &b).await, sent);
    assert_eq!(cursor(&home, &a).await, prior);
    Box::pin(deliver(&home, &second, &b)).await;
    let n:i64=sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE author='alice@first.example' AND content='before the next offer'")
        .fetch_one(&second.db).await.unwrap();
    assert_eq!(n, 1);

    let stale = delivery::batch_for(&home.db, &a, prior).await.unwrap();
    assert!(!stale.ids.is_empty());
    remove(&home, &a).await;
    let heads = pb::HeadsRequest {
        room: id_bytes(&a.id).unwrap(),
        ..Default::default()
    };
    assert!(protocol::heads(&home, &f, heads.clone()).await.is_err());
    assert!(protocol::heads(&home, &s, heads).await.unwrap().found);
    let ack = pb::RoomsServicePushResponse {
        found: true,
        stored: stale.ids.clone(),
        ..Default::default()
    };
    assert!(
        delivery::ack_for(
            &home.db,
            &a,
            prior,
            stale.through,
            &stale.ids,
            ack,
            home.clock.unix()
        )
        .await
        .is_err()
    );
    assert!(
        delivery::batch_for(&home.db, &a, prior)
            .await
            .unwrap()
            .ids
            .is_empty()
    );
    assert_eq!(active(&home).await, "shared");
    Box::pin(post_text(&home, "owner", "only for the remaining holder")).await;
    Box::pin(deliver(&home, &second, &b)).await;
    assert!(
        sqlx::query("SELECT 1 FROM messages WHERE content='only for the remaining holder'")
            .fetch_optional(&second.db)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        holders::require_source(
            &mut second.db.acquire().await.unwrap(),
            &b.id,
            f.authority()
        )
        .await
        .is_err()
    );
    Box::pin(split_redaction(&home, &second, &b)).await;
    assert!(
        protocol::leave(
            &home,
            &s,
            pb::RoomsServiceLeaveRequest {
                room: id_bytes(&b.id).unwrap(),
                why: pb::LeaveReason::Stopped as i32
            }
        )
        .await
        .unwrap()
        .found
    );
    assert_eq!(active(&home).await, "home");
    assert_eq!(secrets_left(&home).await, 0);
    done(home, hp).await;
    done(first, fp).await;
    done(second, sp).await;
}
