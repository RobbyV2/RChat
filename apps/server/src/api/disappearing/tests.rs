use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde_json::json;
use sqlx::Row;

use super::{ApiError, Timer};
use crate::api::{
    AppState, Authed, MaybeAuthed, Message,
    access::{Proof, resolve_message},
    messages::{Quotes, SendReq, SendTo, edit_message, load_message, send_to},
    servers::{create_server, get_server, update_channel, update_role},
    test_util::{add_member, each_db, mem_user},
};

#[test]
fn only_explicit_off_and_the_shared_presets_are_valid() {
    for s in [0, 300, 3600, 28800, 86400, 604800, 2592000] {
        assert_eq!(Timer::parse(s).expect("preset").seconds(), s);
    }
    for s in [i64::MIN, -1, 1, 299, 301, 2592001, i64::MAX] {
        assert!(Timer::parse(s).is_err());
    }
}

async fn setup(state: &AppState) -> i64 {
    crate::db::NewUser::plain("alice").add(&state.db).await;
    let _ = create_server(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Json(serde_json::from_value(json!({"name": "club"})).expect("server")),
    )
    .await
    .expect("create server");
    for user in ["bob", "carol"] {
        crate::db::NewUser::plain(user).add(&state.db).await;
        add_member(&state.db, "club", user, 0, 0, 1).await;
    }
    sqlx::query_scalar(
        "SELECT id FROM channels WHERE server = 'club' AND kind = 'text' ORDER BY id LIMIT 1",
    )
    .fetch_one(&state.db)
    .await
    .expect("default channel")
}

async fn held_by_bob(state: &AppState, name: &str, position: i64) -> i64 {
    let role = sqlx::query_scalar(
        "INSERT INTO roles(server, name, color, position) VALUES('club', $1, '#123456', $2) RETURNING id",
    )
    .bind(name)
    .bind(position)
    .fetch_one(&state.db)
    .await
    .expect("role");
    sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', $1)")
        .bind(role)
        .execute(&state.db)
        .await
        .expect("assign");
    role
}

async fn role(state: &AppState, by: &str, id: i64, secs: i64) -> Result<Option<i64>, ApiError> {
    let Json(r) = update_role(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path(("club".to_owned(), id)),
        Json(serde_json::from_value(json!({"disappear_seconds": secs})).expect("role patch")),
    )
    .await?;
    Ok(r.disappear_seconds)
}

async fn channel(state: &AppState, by: &str, id: i64, secs: i64) -> Result<Option<i64>, ApiError> {
    let Json(c) = update_channel(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path(id),
        Json(serde_json::from_value(json!({"disappear_seconds": secs})).expect("channel patch")),
    )
    .await?;
    Ok(c.disappear_seconds)
}

async fn post(state: &AppState, by: &str, dest: SendTo) -> Message {
    send_to(
        state,
        &mem_user(by, false),
        dest,
        SendReq::text("a post".into(), None),
        None,
    )
    .await
    .expect("send")
}

#[tokio::test]
async fn policy_is_what_applied_to_the_sender_at_acceptance() {
    for (state, temp) in each_db("timer_policy").await {
        let ch = setup(&state).await;
        let slow = held_by_bob(&state, "A", 1).await;
        let fast = held_by_bob(&state, "B", 2).await;
        let old = post(&state, "bob", SendTo::Channel(ch)).await;
        assert_eq!(old.expires_at, None);
        for bad in [
            role(&state, "bob", slow, 300).await,
            channel(&state, "bob", ch, 300).await,
        ] {
            assert_eq!(
                bad.expect_err("member cannot manage timers").status(),
                StatusCode::FORBIDDEN
            );
        }
        assert!(role(&state, "alice", slow, -1).await.is_err());
        assert!(channel(&state, "alice", ch, 301).await.is_err());
        let voice: i64 = sqlx::query_scalar(
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'Stage', 'voice', 1) RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .expect("voice channel");
        assert_eq!(
            channel(&state, "alice", voice, 300)
                .await
                .expect_err("voice")
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            role(&state, "alice", slow, 86400).await.expect("day"),
            Some(86400)
        );
        assert_eq!(
            role(&state, "alice", fast, 3600).await.expect("hour"),
            Some(3600)
        );
        for (who, expected) in [("bob", vec![slow, fast]), ("carol", vec![])] {
            let Json(mut detail) = get_server(
                State(state.clone()),
                MaybeAuthed(Some(mem_user(who, false))),
                axum::http::HeaderMap::new(),
                Path("club".to_owned()),
            )
            .await
            .expect("my memberships");
            detail.my_role_ids.sort_unstable();
            assert_eq!(detail.my_role_ids, expected);
            assert_eq!(
                detail
                    .roles
                    .iter()
                    .find(|r| r.id == fast)
                    .and_then(|r| r.disappear_seconds),
                Some(3600)
            );
        }
        let by_role = post(&state, "bob", SendTo::Channel(ch)).await;
        assert_eq!(by_role.expires_at, Some(by_role.created_at + 3600));
        assert_eq!(
            post(&state, "carol", SendTo::Channel(ch)).await.expires_at,
            None
        );
        assert_eq!(
            channel(&state, "alice", ch, 300).await.expect("5m"),
            Some(300)
        );
        let Json(renamed) = update_channel(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Path(ch),
            Json(serde_json::from_value(json!({"name":"library"})).expect("rename")),
        )
        .await
        .expect("rename leaves the timer alone");
        assert_eq!(renamed.disappear_seconds, Some(300));
        let timed = post(&state, "bob", SendTo::Channel(ch)).await;
        assert_eq!(timed.expires_at, Some(timed.created_at + 300));
        let owner = post(&state, "alice", SendTo::Channel(ch)).await;
        assert_eq!(owner.expires_at, Some(owner.created_at + 300));
        assert!(timed.no_previews);
        let mut fake_dm = SendReq::text("override".into(), None);
        fake_dm.expires_in = Some(86400);
        assert!(
            send_to(
                &state,
                &mem_user("bob", false),
                SendTo::Channel(ch),
                fake_dm,
                None
            )
            .await
            .is_err()
        );

        assert_eq!(channel(&state, "alice", ch, 0).await.expect("off"), None);
        assert_eq!(role(&state, "alice", fast, 0).await.expect("off"), None);
        let still_timed = post(&state, "bob", SendTo::Channel(ch)).await;
        assert_eq!(still_timed.expires_at, Some(still_timed.created_at + 86400));
        sqlx::query("DELETE FROM user_roles WHERE server = 'club' AND username = 'bob'")
            .execute(&state.db)
            .await
            .expect("remove roles");
        assert_eq!(
            post(&state, "bob", SendTo::Channel(ch)).await.expires_at,
            None
        );
        let Json(edited) = edit_message(
            State(state.clone()),
            Path(timed.id),
            Authed(mem_user("bob", false)),
            Json(serde_json::from_value(json!({"content": "changed"})).expect("edit")),
        )
        .await
        .expect("edit");
        assert_eq!(edited.expires_at, timed.expires_at);
        assert!(edited.no_previews);
        assert_eq!(
            post(&state, "carol", SendTo::Thread(timed.id))
                .await
                .expires_at,
            timed.expires_at
        );
        let mut copy = SendReq::text(String::new(), None);
        copy.forward_of = Some(timed.id);
        assert!(
            send_to(
                &state,
                &mem_user("carol", false),
                SendTo::Channel(ch),
                copy,
                None
            )
            .await
            .is_err()
        );
        let unchanged = load_message(&state.db, old.id, Quotes::Skip)
            .await
            .expect("history")
            .expect("still present");
        assert_eq!(unchanged.expires_at, None);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn hidden_before_cleanup_and_deleted_at_the_boundary() {
    for (state, temp) in each_db("timer_boundary").await {
        let ch = setup(&state).await;
        channel(&state, "alice", ch, 300).await.expect("timer");
        let user = mem_user("bob", false);
        let now = state.clock.unix();
        sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at, ttl) VALUES('f', 'file.txt', 'text/plain', 1, $1, 'bob', $2, 0)")
            .bind(vec![1u8]).bind(now).execute(&state.db).await.expect("upload");
        let mut req = SendReq::text("private".into(), None);
        req.media_id = Some("f".into());
        let m = send_to(&state, &user, SendTo::Channel(ch), req, None)
            .await
            .expect("send");
        let at = m.expires_at.expect("deadline");
        assert_eq!(m.media.as_ref().expect("file").expires_at, Some(at));
        let mut tx = state.db.begin().await.expect("transaction");
        for (time, due) in [(at - 1, false), (at, true)] {
            let ids = crate::db::media::expired(&mut tx, time, 3600, 50)
                .await
                .expect("due files");
            assert_eq!(ids.iter().any(|id| id == "f"), due);
        }
        tx.commit().await.expect("commit");
        sqlx::query("INSERT INTO reactions(message_id, username, emoji, created_at) VALUES($1, 'carol', '👍', $2)")
            .bind(m.id).bind(now).execute(&state.db).await.expect("reaction");
        let _ = post(&state, "alice", SendTo::Thread(m.id)).await;
        // Logical denial must hold even with the background jobs stopped.
        sqlx::query("UPDATE messages SET expires_at = 1 WHERE id = $1")
            .bind(m.id)
            .execute(&state.db)
            .await
            .expect("deadline");
        sqlx::query("UPDATE media SET disappear_at = 1 WHERE id = 'f'")
            .execute(&state.db)
            .await
            .expect("file deadline");
        assert!(
            resolve_message(&state.db, m.id, Some(&user), &Proof::none())
                .await
                .is_err()
        );
        assert!(
            load_message(&state.db, m.id, Quotes::Skip)
                .await
                .expect("history")
                .is_none()
        );
        assert!(
            crate::db::media::facts(&state.db, "f")
                .await
                .expect("media")
                .is_none()
        );
        assert!(
            crate::api::media::media_view_ok(&state.db, &Proof::none(), "f", Some(&user))
                .await
                .is_err()
        );
        assert!(
            edit_message(
                State(state.clone()),
                Path(m.id),
                Authed(user.clone()),
                Json(serde_json::from_value(json!({"content": "too late"})).expect("edit")),
            )
            .await
            .is_err()
        );
        assert!(
            send_to(
                &state,
                &user,
                SendTo::Thread(m.id),
                SendReq::text("too late".into(), None),
                None,
            )
            .await
            .is_err()
        );
        assert_eq!(
            crate::db::expire_messages(&state.db, 0)
                .await
                .expect("before"),
            0
        );
        assert_eq!(
            crate::db::expire_messages(&state.db, 1).await.expect("due"),
            1
        );
        for sql in [
            "SELECT COUNT(*) FROM messages WHERE id = $1 OR thread_root_id = $1",
            "SELECT COUNT(*) FROM reactions WHERE message_id = $1",
        ] {
            let row = sqlx::query(sql)
                .bind(m.id)
                .fetch_one(&state.db)
                .await
                .expect(sql);
            assert_eq!(row.try_get::<i64, _>(0).expect("count"), 0);
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_new_timed_copy_does_not_shorten_an_independent_original() {
    for (state, temp) in each_db("timer_forward").await {
        let ch = setup(&state).await;
        let user = mem_user("bob", false);
        sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at, ttl) VALUES('original', 'file.txt', 'text/plain', 1, $1, 'bob', $2, 0)")
            .bind(vec![1u8])
            .bind(state.clock.unix())
            .execute(&state.db)
            .await
            .expect("upload");
        let mut req = SendReq::text("shared".into(), None);
        req.media_id = Some("original".into());
        let original = send_to(&state, &user, SendTo::Channel(ch), req, None)
            .await
            .expect("first post");
        let old_expiry = original.media.as_ref().expect("file").expires_at;
        channel(&state, "alice", ch, 300).await.expect("timer");
        let mut copy = SendReq::text(String::new(), None);
        copy.forward_of = Some(original.id);
        let timed = send_to(
            &state,
            &mem_user("carol", false),
            SendTo::Channel(ch),
            copy,
            None,
        )
        .await
        .expect("copy");
        let at = timed.created_at + 300;
        assert_eq!(timed.expires_at, Some(at));
        assert_eq!(
            timed.media.as_ref().expect("copied file").expires_at,
            Some(at)
        );
        assert!(timed.no_previews);
        assert_eq!(
            crate::db::expire_messages(&state.db, at)
                .await
                .expect("due"),
            1
        );
        let still = load_message(&state.db, original.id, Quotes::Skip)
            .await
            .expect("read original")
            .expect("still readable");
        assert_eq!(still.expires_at, None);
        assert_eq!(still.media.as_ref().expect("file").expires_at, old_expiry);
        assert_eq!(
            crate::api::media::media_view_ok(&state.db, &Proof::none(), "original", Some(&user))
                .await
                .expect("still accessible"),
            None
        );
        let deadline: Option<i64> =
            sqlx::query_scalar("SELECT disappear_at FROM media WHERE id = 'original'")
                .fetch_one(&state.db)
                .await
                .expect("upload remains");
        assert_eq!(deadline, None);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_role_from_another_server_cannot_apply_to_a_channel() {
    for (state, temp) in each_db("timer_scope").await {
        let ch = setup(&state).await;
        let other: i64 = sqlx::query_scalar(
            "INSERT INTO roles(server, name, color, disappear_seconds) VALUES('rchat', 'Short', '#123456', 300) RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .expect("role in another server");
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'bob', $1)")
            .bind(other)
            .execute(&state.db)
            .await
            .expect("assign elsewhere");
        let m = post(&state, "bob", SendTo::Channel(ch)).await;
        assert_eq!(m.expires_at, None);
        temp.done(state).await;
    }
}
