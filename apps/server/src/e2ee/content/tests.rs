use axum::Json;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sqlx::Row;

use super::*;
use crate::api::messages::{
    PageQuery, dm_messages, edit_message, search, send_dm_message, send_thread_message,
};
use crate::api::reactions::add_reaction;
use crate::api::test_util::{done, mem_user, temp_state};
use crate::api::{Authed, MaybeAuthed};
use crate::state::AppState;

async fn id_of(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_one(db)
        .await
        .expect("insert")
        .try_get(0)
        .expect("id")
}

/// An encrypted message by `author` as the send route stores it: the placeholder as its text,
/// its file as ciphertext, and its body row.
async fn sealed(db: &Db, channel: Option<i64>, dm: Option<i64>, author: &str) -> i64 {
    let id: i64 = sqlx::query("INSERT INTO messages(channel_id, dm_id, author, content, created_at, media_id, media_filename, media_kind, media_mime, media_size, e2ee) VALUES($1, $2, $3, $4, 5, 'f00d', 'file', 'server', 'application/octet-stream', 4096, 1) RETURNING id")
        .bind(channel)
        .bind(dm)
        .bind(author)
        .bind(PLACEHOLDER)
        .fetch_one(db)
        .await
        .expect("message")
        .try_get(0)
        .expect("id");
    sqlx::query("INSERT INTO e2ee_bodies(message_id, group_id, epoch, sender_leaf, device_id, timer, env, frank, expires_at) VALUES($1, $2, 3, 1, $3, 0, $4, 'fk', NULL)")
        .bind(id)
        .bind("ab".repeat(16))
        .bind("cd".repeat(16))
        .bind(vec![1u8, 2, 3, 250])
        .execute(db)
        .await
        .expect("body");
    id
}

fn refused<T>(res: Result<T, ApiError>) -> Option<(StatusCode, String)> {
    res.err().map(|e| (e.status(), e.error().to_string()))
}

fn update() -> Option<(StatusCode, String)> {
    Some((StatusCode::BAD_REQUEST, UPDATE_TO_POST.to_string()))
}

async fn listed(state: &AppState, dm: i64) -> Vec<Value> {
    let Json(page) = dm_messages(
        State(state.clone()),
        Path(dm),
        Authed(mem_user("bob", false)),
        Query(serde_json::from_value::<PageQuery>(json!({})).expect("page")),
    )
    .await
    .expect("list");
    page.iter()
        .map(|m| serde_json::to_value(m).expect("json"))
        .collect()
}

#[tokio::test]
async fn encrypted_rows_show_the_placeholder_and_carry_their_body() {
    let (state, path) = temp_state("e2ee_rows").await;
    let db = &state.db;
    let dm = id_of(
        db,
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id",
    )
    .await;
    let plain = id_of(
        db,
        &format!("INSERT INTO messages(dm_id, author, content, created_at) VALUES({dm}, 'alice', 'hi', 4) RETURNING id"),
    )
    .await;
    let id = sealed(db, None, Some(dm), "alice").await;
    let rows = listed(&state, dm).await;
    let row = |want: i64| {
        rows.iter()
            .find(|m| m["id"] == want)
            .cloned()
            .expect("listed")
    };
    let open = row(plain);
    assert!(open.get("e2ee").is_none() && open.get("annotations").is_none());
    let shut = row(id);
    assert_eq!(shut["content"], PLACEHOLDER);
    assert_eq!(
        shut["media"],
        Value::Null,
        "apps that can't open it see no file"
    );
    assert_eq!(
        shut["e2ee"],
        json!({
            "group": "ab".repeat(16),
            "epoch": 3,
            "sender_leaf": 1,
            "device": "cd".repeat(16),
            "timer": 0,
            "env": URL_SAFE_NO_PAD.encode([1u8, 2, 3, 250]),
            "frank": "fk",
            "expires_at": null,
            "media": shut["e2ee"]["media"].clone(),
        })
    );
    assert_eq!(
        (
            &shut["e2ee"]["media"]["filename"],
            &shut["e2ee"]["media"]["mime"]
        ),
        (&json!("file"), &json!("application/octet-stream"))
    );
    let event = crate::api::messages::load_broadcast(db, id)
        .await
        .expect("load")
        .expect("found");
    assert_eq!(
        (
            event.content.as_str(),
            event.media.is_none(),
            event.e2ee.is_some()
        ),
        (PLACEHOLDER, true, true)
    );
    done(state, path).await;
}

#[tokio::test]
async fn plain_writes_on_encrypted_messages_ask_for_an_update() {
    let (state, path) = temp_state("e2ee_plain_writes").await;
    let db = &state.db;
    let dm = id_of(
        db,
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id",
    )
    .await;
    let id = sealed(db, None, Some(dm), "alice").await;
    let bob = || Authed(mem_user("bob", false));
    let alice = || Authed(mem_user("alice", false));
    assert_eq!(
        refused(add_reaction(State(state.clone()), Path((id, "👍".to_string())), bob()).await),
        update()
    );
    let edit = serde_json::from_value(json!({"content": "changed"})).expect("edit");
    assert_eq!(
        refused(edit_message(State(state.clone()), Path(id), alice(), Json(edit)).await),
        update()
    );
    let forward = serde_json::from_value(json!({"content": "", "forward_of": id})).expect("send");
    assert_eq!(
        refused(send_dm_message(State(state.clone()), Path(dm), bob(), Json(forward)).await),
        update()
    );
    let reply = serde_json::from_value(json!({"content": "in a thread"})).expect("send");
    assert_eq!(
        refused(send_thread_message(State(state.clone()), Path(id), bob(), Json(reply)).await),
        update()
    );
    let quote =
        serde_json::from_value(json!({"content": "a plain reply", "reply_to": id})).expect("send");
    let Json(sent) = send_dm_message(State(state.clone()), Path(dm), bob(), Json(quote))
        .await
        .expect("a plain reply to an encrypted message");
    assert_eq!(sent.reply_to.map(|q| q.id), Some(id));
    done(state, path).await;
}

#[tokio::test]
async fn search_skips_encrypted_messages() {
    let (state, path) = temp_state("e2ee_search").await;
    let db = &state.db;
    let general = id_of(db, "SELECT id FROM channels WHERE server = 'rchat'").await;
    sqlx::query("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'alice', 0, 0, 1) ON CONFLICT DO NOTHING")
        .execute(db)
        .await
        .expect("member");
    let plain = id_of(
        db,
        &format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({general}, 'alice', 'an encrypted needle', 6) RETURNING id"),
    )
    .await;
    let shut = sealed(db, Some(general), None, "alice").await;
    let found = search(
        State(state.clone()),
        MaybeAuthed(Some(mem_user("alice", false))),
        HeaderMap::new(),
        RawQuery(Some("q=encrypted".to_string())),
    )
    .await
    .expect("search");
    let ids: Vec<i64> = found.0.iter().map(|r| r.message.id).collect();
    assert!(ids.contains(&plain), "{ids:?}");
    assert!(!ids.contains(&shut), "{ids:?}");
    done(state, path).await;
}
