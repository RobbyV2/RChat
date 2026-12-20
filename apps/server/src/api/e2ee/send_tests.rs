use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::envelope::Envelope;
use serde_json::{Value, json};

use super::commit_tests::{issue_add, live, req, send};
use super::group_tests::gid_bytes;
use super::request_tests::switch;
use super::tests::{Dev, refused};
use crate::api::Message;
use crate::api::messages::send_dm;
use crate::api::test_util::{done, mem_user};
use crate::api::{ApiError, Authed};
use crate::e2ee::content::PLACEHOLDER;
use crate::state::AppState;
use crate::ws::WsEvent;

pub(super) const FRANK: &str = "abababababababababababababababababababababababababababababababababababababababababababababababababababababababababababababababab";

pub(super) fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).expect("header"),
    );
    headers
}

pub(super) fn envelope(gid: &str, epoch: u64, leaf: u32, timer: u32, window: u32) -> String {
    URL_SAFE_NO_PAD.encode(
        Envelope {
            group_id: gid_bytes(gid).to_vec(),
            epoch,
            sender_leaf: leaf,
            timer,
            window,
            nonce: [1; 12],
            ciphertext: vec![2; 48],
        }
        .encode(),
    )
}

pub(super) async fn post(
    state: &AppState,
    who: &str,
    token: &str,
    dm: i64,
    body: Value,
) -> Result<Message, ApiError> {
    send_dm(
        State(state.clone()),
        Path(dm),
        Authed(mem_user(who, false)),
        bearer(token),
        Json(serde_json::from_value(body).expect("body")),
    )
    .await
    .map(|Json(m)| m)
}

fn kind_of(e: &ApiError) -> (StatusCode, String, Option<String>) {
    (
        e.status(),
        e.error().to_string(),
        e.reason().and_then(|r| r.control.clone()),
    )
}

/// Alice's group with Bob's device in it, at epoch 1.
pub(super) async fn both(tag: &str) -> (AppState, std::path::PathBuf, String, i64) {
    let (state, path, _alice, _bob, gid, dm) = pair(tag).await;
    (state, path, gid, dm)
}

/// `both`, with Alice's and Bob's devices.
pub(super) async fn pair(tag: &str) -> (AppState, std::path::PathBuf, Dev, Dev, String, i64) {
    let (state, path, alice, mut bob, gid, mut mls) = live(tag).await;
    let g = gid_bytes(&gid);
    let add = issue_add(&state, &gid, 0, &mut bob).await;
    mls.stage(&g, &add.message).expect("staged");
    let made = mls
        .commit_refs(&g, &[hex::decode(&add.r#ref).expect("ref")], false)
        .expect("commit");
    send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, add.id, &[&add], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("bob in");
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    (state, path, alice, bob, gid, dm)
}

#[tokio::test]
async fn an_encrypted_dm_message_is_checked_and_stored_with_the_placeholder() {
    let (state, path, gid, dm) = both("e2ee_send").await;
    let body = |env: String, extra: Value| {
        let mut b = json!({"content": "", "e2ee": {"env": env, "frank": FRANK}});
        if let (Value::Object(b), Value::Object(e)) = (&mut b, extra) {
            b.extend(e);
        }
        b
    };
    let off = post(
        &state,
        "alice",
        "ta",
        dm,
        body(envelope(&gid, 1, 0, 0, 0), json!({})),
    )
    .await;
    assert_eq!(
        refused(off),
        Some((StatusCode::NOT_FOUND, "Not found".to_string())),
        "the switch is off"
    );
    switch(&state, true).await;
    let stale = post(
        &state,
        "alice",
        "ta",
        dm,
        body(envelope(&gid, 0, 0, 0, 0), json!({})),
    )
    .await;
    let stale = stale.err().expect("stale");
    assert_eq!(
        kind_of(&stale),
        (
            StatusCode::CONFLICT,
            "Stale epoch".to_string(),
            Some("stale_epoch".to_string())
        )
    );
    assert_eq!(stale.reason().and_then(|r| r.epoch), Some(1));
    let other_leaf = post(
        &state,
        "alice",
        "ta",
        dm,
        body(envelope(&gid, 1, 1, 0, 0), json!({})),
    )
    .await;
    assert_eq!(
        refused(other_leaf),
        Some((StatusCode::BAD_REQUEST, "Invalid envelope".to_string()))
    );
    let timer = post(
        &state,
        "alice",
        "ta",
        dm,
        body(envelope(&gid, 1, 0, 300, 0), json!({})),
    )
    .await;
    assert_eq!(
        refused(timer),
        Some((StatusCode::BAD_REQUEST, "Timer mismatch".to_string()))
    );
    let texted = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({"content": "hi", "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}}),
    )
    .await;
    assert_eq!(refused(texted).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let mut rx = state.hub.subscribe();
    let sent = post(
        &state,
        "alice",
        "ta",
        dm,
        body(envelope(&gid, 1, 0, 0, 0), json!({})),
    )
    .await
    .expect("sent");
    assert_eq!(sent.content, PLACEHOLDER);
    assert_eq!(
        sent.e2ee
            .as_ref()
            .map(|e| (e.epoch, e.sender_leaf, e.timer)),
        Some((1, 0, 0))
    );
    let marked: i64 = sqlx::query_scalar("SELECT e2ee FROM messages WHERE id = $1")
        .bind(sent.id)
        .fetch_one(&state.db)
        .await
        .expect("row");
    let stored =
        crate::api::messages::load_message(&state.db, sent.id, crate::api::messages::Quotes::Skip)
            .await
            .expect("load")
            .expect("message");
    assert_eq!(
        (marked, stored.content.as_str(), stored.e2ee.is_some()),
        (1, PLACEHOLDER, true)
    );
    let events: Vec<WsEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(events.iter().any(|e| matches!(e,
        WsEvent::Message { message, .. } if message.id == sent.id && message.e2ee.is_some())));
    let plain = post(
        &state,
        "bob",
        "tb",
        dm,
        json!({"content": "and in the clear"}),
    )
    .await
    .expect("a plain message beside it");
    assert!(plain.e2ee.is_none());
    done(state, path).await;
}

#[tokio::test]
async fn timed_messages_go_when_their_time_runs_out() {
    let (state, path, gid, dm) = both("e2ee_send_timer").await;
    switch(&state, true).await;
    let start: i64 = sqlx::query_scalar("SELECT last_epoch_at FROM e2ee_groups WHERE id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("start");
    let now = state.clock.unix();
    let window = rchat_e2ee::ephemeral::window_of(start as u64, 300, now as u64);
    let sent = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({"content": "", "e2ee": {"env": envelope(&gid, 1, 0, 300, window), "frank": FRANK, "expires_in": 300}}),
    )
    .await
    .expect("sent");
    assert_eq!(
        sent.e2ee.as_ref().and_then(|e| e.expires_at),
        Some(now + 300)
    );
    assert_eq!(
        super::send::sweep(&state.db, now + 299)
            .await
            .expect("swept"),
        0
    );
    assert_eq!(
        super::send::sweep(&state.db, now + 301)
            .await
            .expect("swept"),
        1
    );
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_bodies")
        .fetch_one(&state.db)
        .await
        .expect("bodies");
    assert_eq!(left, 0);
    done(state, path).await;
}

#[tokio::test]
async fn content_waits_for_the_other_side_and_for_removals() {
    let (state, path, _alice, bob, gid, _mls) = live("e2ee_send_waits").await;
    switch(&state, true).await;
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    let body = json!({"content": "", "e2ee": {"env": envelope(&gid, 0, 0, 0, 0), "frank": FRANK}});
    let pending = post(&state, "alice", "ta", dm, body.clone())
        .await
        .err()
        .expect("waits");
    assert_eq!(
        kind_of(&pending),
        (
            StatusCode::CONFLICT,
            "Waiting for the other side".to_string(),
            Some("peer_pending".to_string())
        )
    );
    sqlx::query("UPDATE e2ee_pending SET kp_ref = NULL WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("freed");
    sqlx::query("DELETE FROM e2ee_keypackages WHERE device_id = $1")
        .bind(&bob.id)
        .execute(&state.db)
        .await
        .expect("used up");
    let empty = post(&state, "alice", "ta", dm, body.clone())
        .await
        .err()
        .expect("waits");
    assert_eq!(kind_of(&empty).2.as_deref(), Some("peer_no_keypackage"));
    sqlx::query("UPDATE e2ee_devices SET state = 'revoked' WHERE id = $1")
        .bind(&bob.id)
        .execute(&state.db)
        .await
        .expect("bob has no live device");
    sqlx::query("UPDATE e2ee_groups SET request_device = 'cd' WHERE id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("asked");
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, epoch, proposal_ref, due_at, created_at) VALUES($1, 'x', 'remove', 1, 'kick', 0, 'ab', 0, 0)")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("removal");
    let removal = post(&state, "alice", "ta", dm, body.clone())
        .await
        .err()
        .expect("waits");
    assert_eq!(kind_of(&removal).2.as_deref(), Some("removal_pending"));
    assert_eq!(
        removal.reason().and_then(|r| r.device.clone()).as_deref(),
        Some("cd")
    );
    sqlx::query("UPDATE e2ee_pending SET reason='retired', proposal_ref=NULL, epoch=NULL WHERE device_id='x'")
        .execute(&state.db)
        .await
        .unwrap();
    let queued = post(&state, "alice", "ta", dm, body.clone())
        .await
        .err()
        .expect("waits for application removal");
    assert_eq!(kind_of(&queued).2.as_deref(), Some("removal_pending"));
    sqlx::query("DELETE FROM e2ee_pending WHERE device_id = 'x'")
        .execute(&state.db)
        .await
        .expect("landed");
    post(&state, "alice", "ta", dm, body)
        .await
        .expect("sent once the removal landed");
    done(state, path).await;
}

#[tokio::test]
async fn dm_messages_disappear_after_their_timer() {
    let (state, path, gid, dm) = both("e2ee_disappear").await;
    switch(&state, true).await;
    let now = state.clock.unix();
    let plain = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({"content": "soon gone", "expires_in": 300}),
    )
    .await
    .expect("plain");
    assert_eq!(plain.expires_at, Some(plain.created_at + 300));
    let odd = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({"content": "odd", "expires_in": 301}),
    )
    .await;
    assert_eq!(
        refused(odd),
        Some((
            StatusCode::BAD_REQUEST,
            "Pick a timer from the list".to_string()
        ))
    );
    let start: i64 = sqlx::query_scalar("SELECT last_epoch_at FROM e2ee_groups WHERE id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("start");
    let window = rchat_e2ee::ephemeral::window_of(
        u64::try_from(start).expect("start"),
        3_600,
        u64::try_from(now).expect("now"),
    );
    let sealed = |outer: Value| {
        let mut b = json!({"content": "", "e2ee": {"env": envelope(&gid, 1, 0, 3_600, window), "frank": FRANK, "expires_in": 3_600}});
        if let (Value::Object(b), Value::Object(o)) = (&mut b, outer) {
            b.extend(o);
        }
        b
    };
    let mismatch = post(
        &state,
        "alice",
        "ta",
        dm,
        sealed(json!({"expires_in": 300})),
    )
    .await;
    assert_eq!(
        refused(mismatch),
        Some((StatusCode::BAD_REQUEST, "Timer mismatch".to_string()))
    );
    let encrypted = post(&state, "alice", "ta", dm, sealed(json!({})))
        .await
        .expect("encrypted");
    assert_eq!(encrypted.expires_at, Some(encrypted.created_at + 3_600));
    assert_eq!(
        encrypted.e2ee.as_ref().and_then(|e| e.expires_at),
        encrypted.expires_at
    );
    let kept = post(&state, "alice", "ta", dm, json!({"content": "stays"}))
        .await
        .expect("kept");
    assert_eq!(kept.expires_at, None);
    let left = |t: i64| {
        let state = state.clone();
        async move {
            crate::db::sweep_stale_at(&state.db, &state.limits, t)
                .await
                .expect("sweep");
            sqlx::query_scalar::<_, i64>("SELECT id FROM messages WHERE dm_id = $1 ORDER BY id")
                .bind(dm)
                .fetch_all(&state.db)
                .await
                .expect("left")
        }
    };
    assert_eq!(left(now + 200).await, vec![plain.id, encrypted.id, kept.id]);
    assert_eq!(left(now + 400).await, vec![encrypted.id, kept.id]);
    assert_eq!(left(now + 3_700).await, vec![kept.id]);
    done(state, path).await;
}

#[test]
fn only_dm_messages_take_a_sender_selected_timer() {
    use crate::api::messages::{Place, SendReq, timer_of};
    let timed = |secs: u32| SendReq {
        expires_in: Some(secs),
        ..SendReq::text("x".to_string(), None)
    };
    let msg = |e: Result<Option<u32>, ApiError>| e.map_err(|e| e.error().to_string());
    assert_eq!(
        msg(timer_of(&timed(300), &Place::Dm(1), None)),
        Ok(Some(300))
    );
    assert_eq!(
        msg(timer_of(&timed(300), &Place::Channel(1), None)),
        Err("Only DMs accept a sender-selected timer".to_string())
    );
    assert_eq!(
        msg(timer_of(&timed(300), &Place::Thread(1), None)),
        Err("Only DMs accept a sender-selected timer".to_string())
    );
    let forward = SendReq {
        forward_of: Some(3),
        ..timed(300)
    };
    assert_eq!(
        msg(timer_of(&forward, &Place::Dm(1), None)),
        Err("A forward can't set its own timer".to_string())
    );
    assert_eq!(
        msg(timer_of(
            &SendReq::text("x".to_string(), None),
            &Place::Dm(1),
            None
        )),
        Ok(None)
    );
}
