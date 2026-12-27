use super::*;
use crate::{
    api::test_util::{add_member, done, each_db_keyed},
    instance::Instance,
    ws::Hub,
};
use std::path::PathBuf;

async fn node(tag: &str, url: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(url));
    (state, path)
}

async fn signed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    actor: &str,
    kind: &'static str,
    body: Value,
) -> Event {
    let keys = keys(state, tx, room, actor).await.unwrap();
    let mut events = replica(tx, &room.id, Some(&keys.dk.id()))
        .await
        .unwrap()
        .sign(keys, kind, body, state.clock.unix_ms())
        .unwrap();
    assert_eq!(events.len(), 1);
    events.pop().unwrap()
}

async fn deliver(state: &AppState, room: &Room, event: &Event) {
    let peer = peers::origin(&room.home).unwrap();
    let settings = Settings::cached(&state.db).await;
    Box::pin(project::receive(
        state,
        &peer,
        &room.id,
        Event::parse(event.wire.clone()).unwrap(),
        &settings,
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn late_signed_ban_parks_only_the_unseen_post_and_retries_are_inert() {
    for (copy, db) in each_db_keyed("late_copy").await {
        let copy = copy.with_instance(Instance::ephemeral_at("https://copy.example"));
        Box::pin(check_late_ban(&copy)).await;
        db.done(copy).await;
    }
}

async fn check_late_ban(copy: &AppState) {
    let (home, hp) = node("late_home", "https://home.example").await;
    let now = home.clock.unix();
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at,roles_order_confirmed,join_messages,leave_messages)
         VALUES('club','Club','owner',$1,1,0,0)",
    ).bind(now).execute(&home.db).await.unwrap();
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',$1)")
        .bind(now)
        .execute(&home.db)
        .await
        .unwrap();
    for name in ["owner", "reader"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, now).await;
    }
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    Box::pin(sharing::start(
        &home,
        &mut tx,
        &sealer,
        "club",
        "owner",
        "copy.example",
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (id, owner): (String, String) =
        sqlx::query_as("SELECT room,owner_ik FROM fed_rooms WHERE server='club'")
            .fetch_one(&home.db)
            .await
            .unwrap();
    let room = Room {
        id,
        owner,
        server: "club".into(),
        original: "club".into(),
        home: "home.example".into(),
        peer: "copy.example".into(),
    };
    let offer = delivery::offer(&home.db, &room.id).await.unwrap();
    Box::pin(sharing::accept(
        copy,
        &peers::origin(&room.home).unwrap(),
        offer,
    ))
    .await
    .unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let ch: String = sqlx::query_scalar("SELECT ch FROM fed_room_channels WHERE room=$1")
        .bind(&room.id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let (reader, dk): (String, String) =
        sqlx::query_as("SELECT ik,dk FROM fed_room_identities WHERE room=$1 AND member='reader'")
            .bind(&room.id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let acknowledged = signed(
        &home,
        &mut tx,
        &room,
        &reader,
        "msg",
        json!({"ch":ch,"body":"acknowledged"}),
    )
    .await;
    append(&mut tx, &room, &acknowledged, true, None)
        .await
        .unwrap();
    // Both signatures see the same prefix. Neither creator has observed
    // the other's last event. Deliver content first on the other holder.
    let seen = roles::seen(&mut tx, &room, &reader).await.unwrap();
    assert_eq!(seen[&dk], acknowledged.seq());
    let ban = signed(
        &home,
        &mut tx,
        &room,
        &room.owner,
        "ban",
        json!({"to":reader,"seen":seen}),
    )
    .await;
    let concurrent = signed(
        &home,
        &mut tx,
        &room,
        &reader,
        "msg",
        json!({"ch":ch,"body":"concurrent"}),
    )
    .await;
    tx.rollback().await.unwrap();
    deliver(copy, &room, &acknowledged).await;
    deliver(copy, &room, &concurrent).await;
    let message: i64 = sqlx::query_scalar("SELECT id FROM messages WHERE content='concurrent'")
        .fetch_one(&copy.db)
        .await
        .unwrap();
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    let remote = lock(&mut tx, &room.id, &room.home).await.unwrap();
    let mut expected = ban.value["c"].clone();
    expected["seen"] = roles::seen(&mut tx, &remote, &reader).await.unwrap();
    assert!(
        matches_removal(&mut tx, &remote, &ban, expected.clone())
            .await
            .unwrap()
    );
    expected["reason"] = json!("different");
    assert!(
        !matches_removal(&mut tx, &remote, &ban, expected)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    deliver(copy, &room, &ban).await;
    deliver(copy, &room, &ban).await;
    let parked: Vec<(String, i64)> =
        sqlx::query_as("SELECT event,message FROM fed_room_parked WHERE room=$1")
            .bind(&room.id)
            .fetch_all(&copy.db)
            .await
            .unwrap();
    assert_eq!(parked, vec![(concurrent.id.clone(), message)]);
    let posts: Vec<(String, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT content,body FROM messages WHERE kind='user'")
            .fetch_all(&copy.db)
            .await
            .unwrap();
    assert_eq!(posts, [("acknowledged".to_string(), None)]);
    // Exercise the inverse row operation on a rollback-only transaction.
    // It must keep the local id, consume only its own parking record,
    // and never recreate a row after an independent delete.
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    let channel: i64 =
        sqlx::query_scalar("SELECT channel FROM fed_room_channels WHERE room=$1 AND ch=$2")
            .bind(&room.id)
            .bind(&ch)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let visible = |shown| Display {
        shown,
        text: concurrent.body("body").to_owned(),
        at: None,
        choices: BTreeSet::new(),
    };
    let post = Post {
        id: message,
        event: concurrent.id.clone(),
        channel,
        thread: None,
        before: visible(false),
        after: visible(true),
    };
    assert!(
        rows::restore(&mut tx, &remote, &post)
            .await
            .unwrap()
            .is_some()
    );
    let restored: (String, Option<Vec<u8>>) =
        sqlx::query_as("SELECT content,body FROM messages WHERE id=$1")
            .bind(message)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(restored, ("concurrent".to_string(), None));
    sqlx::query("DELETE FROM messages WHERE id=$1")
        .bind(message)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        rows::restore(&mut tx, &remote, &post)
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();
    done(home, hp).await;
}
