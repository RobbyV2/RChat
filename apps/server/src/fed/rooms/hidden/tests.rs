use super::*;
use crate::api::test_util::{add_member, done, mem_user, temp_state};
use std::path::PathBuf;

const HOST: &str = "members.example:8443";
const MEMBER: &str = "alice@members.example:8443";

async fn setup(tag: &str) -> (AppState, PathBuf, User, String, String, i64) {
    let (state, path) = temp_state(tag).await;
    let db = &state.db;
    db::NewUser::plain("op").admin(true).add(db).await;
    let user = db::get_user(db, "op").await.unwrap().unwrap();
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at) VALUES('copy','Garden','op',0)",
    )
    .execute(db)
    .await
    .unwrap();
    let channel: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('copy','garden',0) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    add_member(db, "copy", MEMBER, 0, 0, 0).await;
    let room = b64u(&[1; 32]);
    let event = b64u(&[2; 32]);
    sqlx::query(
        "INSERT INTO fed_rooms(room,server,home,original,host,owner_ik,state,checkpoint,created_at)
        VALUES($1,'copy','home.example','garden','home.example','key','live',$2,0)",
    )
    .bind(&room)
    .bind(vec![1u8])
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO fed_room_channels(room,ch,channel) VALUES($1,'general',$2)")
        .bind(&room)
        .bind(channel)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO fed_room_identities(room,ik,dk,member,door,joined) VALUES($1,'key','dev',$2,$3,1)")
        .bind(&room).bind(MEMBER).bind(HOST).execute(db).await.unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at,media_id,media_filename)
        VALUES($1,$2,'visible text',1,'file-1','private.txt') RETURNING id",
    )
    .bind(channel)
    .bind(MEMBER)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_room_log(room,event,layer,wire,author,dev,seq,ch,message,local_event)
        VALUES($1,$2,'c',$3,'key','dev',1,'general',$4,0)",
    )
    .bind(&room)
    .bind(&event)
    .bind(vec![2u8])
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_room_files(room,event,message,sha256,media) VALUES($1,$2,$3,$4,'file-1')",
    )
    .bind(&room)
    .bind(&event)
    .bind(id)
    .bind("a".repeat(64))
    .execute(db)
    .await
    .unwrap();
    (state, path, user, room, event, id)
}

#[tokio::test]
async fn admin_only_local_hides_are_reversible_and_do_not_touch_the_signed_log() {
    let (state, path, user, room, event, id) = setup("hidden_local").await;
    let db = &state.db;
    assert!(
        admin_fed_rooms(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Query(HeldRoomQuery { cursor: None })
        )
        .await
        .is_err()
    );
    let Json(page) = admin_fed_rooms(
        State(state.clone()),
        Authed(user.clone()),
        Query(HeldRoomQuery { cursor: None }),
    )
    .await
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].room, room);
    let reply: i64 = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at,thread_root_id)
        SELECT channel_id,'bob','a reply',2,id FROM messages WHERE id=$1 RETURNING id",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap();
    let root = id.to_string();
    let saved = change(
        &state,
        &user,
        &room,
        "hide",
        Some("event"),
        Some(&root),
        Some("review"),
    )
    .await
    .unwrap();
    assert_eq!(saved.target.as_deref(), Some(event.as_str()));
    assert!(saved.changed);
    assert!(
        !event_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(
        !file_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(!media_visible(db, "file-1", false).await.unwrap());
    assert!(db::messages::one(db, id).await.unwrap().is_empty());
    assert!(db::messages::one(db, reply).await.unwrap().is_empty());
    let Json(rules) = admin_fed_room_hides(
        State(state.clone()),
        Authed(user.clone()),
        Path(room.clone()),
        Query(HeldRoomQuery { cursor: None }),
    )
    .await
    .unwrap();
    assert_eq!(rules.items.len(), 1);
    assert_eq!(rules.items[0].target, event);
    assert_eq!(rules.items[0].reason.as_deref(), Some("review"));
    change(
        &state,
        &user,
        &room,
        "unhide",
        Some("event"),
        Some(&event),
        None,
    )
    .await
    .unwrap();
    assert_eq!(db::messages::one(db, id).await.unwrap().len(), 1);
    assert_eq!(db::messages::one(db, reply).await.unwrap().len(), 1);
    let wire: Vec<Vec<u8>> = sqlx::query_scalar("SELECT wire FROM fed_room_log WHERE room=$1")
        .bind(&room)
        .fetch_all(db)
        .await
        .unwrap();
    assert_eq!(wire, vec![vec![2u8]]);
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM instance_audit WHERE target=$1 ORDER BY id")
            .bind(&room)
            .fetch_all(db)
            .await
            .unwrap();
    assert_eq!(actions, ["fed.room_hide", "fed.room_unhide"]);
    done(state, path).await;
}

#[tokio::test]
async fn file_hide_retains_text_and_suppresses_names_bytes_and_uploader_fallback() {
    let (state, path, user, room, event, id) = setup("hidden_file").await;
    let db = &state.db;
    assert!(media_visible(db, "file-1", false).await.unwrap());
    assert!(!media_visible(db, "file-1", true).await.unwrap());
    assert!(media_visible(db, "other", true).await.unwrap());
    let result = change(
        &state,
        &user,
        &room,
        "hide",
        Some("file"),
        Some("file-1"),
        None,
    )
    .await
    .unwrap();
    let hash = "a".repeat(64);
    assert_eq!(result.target.as_deref(), Some(hash.as_str()));
    assert!(
        event_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(
        !file_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(!media_visible(db, "file-1", false).await.unwrap());
    let rows = db::messages::one(db, id).await.unwrap();
    assert_eq!(rows[0].try_get::<String, _>(5).unwrap(), "visible text");
    assert_eq!(rows[0].try_get::<Option<String>, _>(6).unwrap(), None);
    assert_eq!(rows[0].try_get::<Option<String>, _>(7).unwrap(), None);
    change(
        &state,
        &user,
        &room,
        "unhide",
        Some("file"),
        Some(&hash),
        None,
    )
    .await
    .unwrap();
    assert!(
        file_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(media_visible(db, "file-1", false).await.unwrap());
    done(state, path).await;
}

#[tokio::test]
async fn host_rule_is_scoped_to_the_room_and_authority_and_includes_existing_messages() {
    let (state, path, user, room, event, id) = setup("hidden_host").await;
    let db = &state.db;
    assert!(
        change(
            &state,
            &user,
            &room,
            "hide",
            Some("host"),
            Some("members.example"),
            None
        )
        .await
        .is_err()
    );
    change(&state, &user, &room, "hide", Some("host"), Some(HOST), None)
        .await
        .unwrap();
    assert!(!member_visible(db, "copy", MEMBER).await.unwrap());
    assert!(
        member_visible(db, "copy", "alice@members.example")
            .await
            .unwrap()
    );
    assert!(member_visible(db, "other", MEMBER).await.unwrap());
    assert!(
        !event_visible(&mut db.acquire().await.unwrap(), &room, &event)
            .await
            .unwrap()
    );
    assert!(db::messages::one(db, id).await.unwrap().is_empty());
    let listed = crate::api::access::joining::Joined::listed_sql(&Settings::cached(db).await);
    let sql = format!("SELECT username FROM members m WHERE m.server='copy' AND {listed}");
    assert!(
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(db)
            .await
            .unwrap()
            .is_empty()
    );
    change(
        &state,
        &user,
        &room,
        "unhide",
        Some("host"),
        Some(HOST),
        None,
    )
    .await
    .unwrap();
    assert!(member_visible(db, "copy", MEMBER).await.unwrap());
    done(state, path).await;
}

#[tokio::test]
async fn stale_admin_home_rooms_and_unconfirmed_stops_are_refused() {
    let (state, path, user, room, event, _) = setup("hidden_denied").await;
    let proof = reauth::Purpose::FedRoomStop {
        target: room.clone(),
    };
    assert_eq!(proof.as_str(), "fed_room_stop");
    assert_eq!(proof.context(), room);
    assert!(!proof.fresh_session_ok(&user));
    let session = AuthedSession(reauth::Session {
        user: user.clone(),
        token: String::new(),
        created_at: 0,
    });
    let stop = RoomAction {
        action: "stop".into(),
        kind: None,
        target: None,
        reason: None,
        reauth: None,
    };
    assert!(
        admin_fed_room_action(
            State(state.clone()),
            session,
            Path(room.clone()),
            Json(stop)
        )
        .await
        .is_err()
    );
    let mut old = user.clone();
    old.uid += 1;
    assert!(
        change(
            &state,
            &old,
            &room,
            "hide",
            Some("event"),
            Some(&event),
            None
        )
        .await
        .is_err()
    );
    sqlx::query("UPDATE fed_rooms SET home='local.example' WHERE room=$1")
        .bind(&room)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(
        change(
            &state,
            &user,
            &room,
            "hide",
            Some("event"),
            Some(&event),
            None
        )
        .await
        .is_err()
    );
    sqlx::query("UPDATE fed_rooms SET home=host WHERE room=$1")
        .bind(&room)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(
        change(&state, &user, &room, "stop", None, None, None)
            .await
            .unwrap()
            .changed
    );
    let status: String = sqlx::query_scalar("SELECT state FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(status, "leaving");
    done(state, path).await;
}
