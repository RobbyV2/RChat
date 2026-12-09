use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use super::commit_tests::live;
use super::devices::{
    ApproveReq, DeviceLabel, RevokeReq, approval, approve, rename, revoke, share,
};
use super::tests::{Aek, Dev, refused, register, session, state_of, user};
use crate::api::reauth::{AuthedSession, Session, issue_nonce};
use crate::api::test_util::{PHRASE_KEY, done, phrase_sign};
use crate::db::secret_key;
use crate::state::AppState;
use crate::ws::WsEvent;

async fn approve_as(
    state: &AppState,
    who: Session,
    id: &str,
    body: Value,
) -> Result<String, crate::api::ApiError> {
    approve(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(who),
        Path(id.to_string()),
        Json(serde_json::from_value::<ApproveReq>(body).expect("body")),
    )
    .await
    .map(|Json(d)| d.device.state)
}

async fn revoke_as(
    state: &AppState,
    who: Session,
    id: &str,
    body: Value,
) -> Result<(), crate::api::ApiError> {
    revoke(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(who),
        Path(id.to_string()),
        Json(serde_json::from_value::<RevokeReq>(body).expect("body")),
    )
    .await
    .map(|_| ())
}

/// Alice with an identity key, her first device (active) on session `t1` and a pending one on
/// `t2`.
pub(super) async fn alice(tag: &str) -> (AppState, std::path::PathBuf, Aek, Dev, Dev) {
    let (state, path) = state_of(tag).await;
    let t = state.clock.unix();
    user(&state, "alice").await;
    let aek = Aek::new(3);
    super::tests::set_identity(&state, session(&state, "alice", "t1", 0), &aek, json!({}))
        .await
        .expect("key");
    let mut first = Dev::new("alice", 1);
    let cert = aek.cert("alice", &first, 1);
    register(
        &state,
        session(&state, "alice", "t1", 0),
        first.body(t, Some(cert)),
    )
    .await
    .expect("first");
    let mut second = Dev::new("alice", 2);
    register(
        &state,
        session(&state, "alice", "t2", 0),
        second.body(t, None),
    )
    .await
    .expect("pending");
    (state, path, aek, first, second)
}

#[tokio::test]
async fn an_approved_device_approves_another_and_leaves_its_bundle_once() {
    let (state, path, aek, _first, second) = alice("e2ee_approve_qr").await;
    let cert = aek.cert("alice", &second, 1);
    let pending_self = approve_as(
        &state,
        session(&state, "alice", "t2", 0),
        &second.id,
        json!({"cert": cert, "secrets": "AAAA"}),
    )
    .await;
    assert_eq!(
        refused(pending_self).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    let forged = approve_as(
        &state,
        session(&state, "alice", "t1", 0),
        &second.id,
        json!({"cert": Aek::new(9).cert("alice", &second, 1), "secrets": "AAAA"}),
    )
    .await;
    assert_eq!(
        refused(forged),
        Some((
            StatusCode::BAD_REQUEST,
            "That signature doesn't verify".to_string()
        ))
    );
    let too_big = approve_as(
        &state,
        session(&state, "alice", "t1", 0),
        &second.id,
        json!({"cert": cert, "secrets": URL_SAFE_NO_PAD.encode(vec![0u8; 64 * 1024 + 1])}),
    )
    .await;
    assert_eq!(refused(too_big).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let mut rx = state.hub.subscribe();
    let done_state = approve_as(
        &state,
        session(&state, "alice", "t1", 0),
        &second.id,
        json!({"cert": cert, "secrets": "AAECAw"}),
    )
    .await
    .expect("approved");
    assert_eq!(done_state, "active");
    let sent: Vec<WsEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        sent.iter().any(
            |e| matches!(e, WsEvent::E2eeApproval { device_id, .. } if *device_id == second.id)
        )
    );
    let fetch = |token: &'static str| {
        let state = state.clone();
        let id = second.id.clone();
        async move {
            approval(
                State(state.clone()),
                super::E2eeOn(()),
                AuthedSession(session(&state, "alice", token, 0)),
                Path(id),
            )
            .await
            .map(|Json(a)| a.secrets)
        }
    };
    assert_eq!(
        refused(fetch("t1").await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND),
        "only the device's own session"
    );
    assert_eq!(fetch("t2").await.expect("bundle"), "AAECAw");
    assert_eq!(
        refused(fetch("t2").await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_device_approves_itself_only_with_the_backup_phrase() {
    let (state, path, aek, _first, second) = alice("e2ee_approve_phrase").await;
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(&state.db)
        .await
        .expect("phrase");
    let own = || {
        let mut s = session(&state, "alice", "t2", 0);
        s.user.recovery_pub = Some(PHRASE_KEY.to_string());
        s
    };
    let cert = aek.cert("alice", &second, 1);
    let password = approve_as(
        &state,
        own(),
        &second.id,
        json!({"cert": cert, "reauth": {"fresh_session": true}}),
    )
    .await;
    assert_eq!(
        refused(password),
        Some((StatusCode::UNAUTHORIZED, "Wrong backup phrase".to_string()))
    );
    state.clock.advance(4);
    let t = state.clock.unix();
    let nonce = issue_nonce(&state.db, "alice", t).await.expect("nonce");
    let wrong = phrase_sign(
        "approve_device",
        "alice",
        &nonce,
        &format!("{}:other", second.id),
    );
    let other = approve_as(
        &state,
        own(),
        &second.id,
        json!({"cert": cert, "reauth": {"phrase": {"nonce": nonce, "sig": wrong}}}),
    )
    .await;
    assert_eq!(
        refused(other),
        Some((StatusCode::UNAUTHORIZED, "Wrong backup phrase".to_string()))
    );
    state.clock.advance(4);
    let nonce = issue_nonce(&state.db, "alice", state.clock.unix())
        .await
        .expect("nonce");
    let context = format!(
        "{}:{}",
        second.id,
        URL_SAFE_NO_PAD.encode(second.mls.signature_pub())
    );
    let good = phrase_sign("approve_device", "alice", &nonce, &context);
    let state_after = approve_as(
        &state,
        own(),
        &second.id,
        json!({"cert": cert, "reauth": {"phrase": {"nonce": nonce, "sig": good}}}),
    )
    .await;
    assert_eq!(state_after.ok().as_deref(), Some("active"));
    done(state, path).await;
}

#[tokio::test]
async fn revoking_another_device_needs_a_proof_and_is_a_security_removal() {
    let (state, path, alice_dev, bob, gid, _mls) = live("e2ee_revoke").await;
    let t = state.clock.unix();
    let aek = Aek::new(5);
    super::tests::set_identity(&state, session(&state, "bob", "tb", 0), &aek, json!({}))
        .await
        .expect("bob's key");
    sqlx::query("UPDATE e2ee_pending SET proposal_ref = NULL, kp_ref = NULL, epoch = NULL WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("voided");
    sqlx::query("INSERT INTO e2ee_leaves(group_id, leaf, device_id, username, kind, added_epoch) VALUES($1, 1, $2, 'bob', 'device', 0)")
        .bind(&gid)
        .bind(&bob.id)
        .execute(&state.db)
        .await
        .expect("bob holds a leaf");
    sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("no add");
    let mut second = Dev::new("bob", 6);
    register(
        &state,
        session(&state, "bob", "tb6", 0),
        second.body(t, None),
    )
    .await
    .expect("another device of bob");
    let none = revoke_as(&state, session(&state, "bob", "tb6", 0), &bob.id, json!({})).await;
    assert_eq!(refused(none).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let forged = revoke_as(
        &state,
        session(&state, "bob", "tb6", 0),
        &bob.id,
        json!({"record": {"at": 5, "sig": Aek::new(9).sign(b"x")}}),
    )
    .await;
    assert_eq!(refused(forged).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let record = aek.sign(&rchat_e2ee::codec::revoke_bytes("bob", &bob.id, 5).expect("bytes"));
    revoke_as(
        &state,
        session(&state, "bob", "tb6", 0),
        &bob.id,
        json!({"reason": "lost", "record": {"at": 5, "sig": record}}),
    )
    .await
    .expect("revoked");
    let row: (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT state, revoked_reason, label FROM e2ee_devices WHERE id = $1")
            .bind(&bob.id)
            .fetch_one(&state.db)
            .await
            .expect("tombstone");
    assert_eq!(row, ("revoked".to_string(), Some("lost".to_string()), None));
    let pending: (String, i64) = sqlx::query_as(
        "SELECT op, urgent FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&bob.id)
    .fetch_one(&state.db)
    .await
    .expect("removal");
    assert_eq!(pending, ("remove".to_string(), 1));
    revoke_as(
        &state,
        session(&state, "alice", "ta", 0),
        &alice_dev.id,
        json!({}),
    )
    .await
    .expect("signed out");
    let own: (String, i64) = sqlx::query_as(
        "SELECT op, urgent FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&alice_dev.id)
    .fetch_one(&state.db)
    .await
    .expect("removal");
    assert_eq!(
        own,
        ("remove".to_string(), 0),
        "signing out is housekeeping"
    );
    done(state, path).await;
}

#[tokio::test]
async fn devices_outlive_their_sessions_but_shared_and_idle_ones_go() {
    let (state, path) = state_of("e2ee_sessions").await;
    let t = state.clock.unix();
    user(&state, "dan").await;
    for token in ["kept", "shared"] {
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'dan', $2)")
            .bind(secret_key(token))
            .bind(t)
            .execute(&state.db)
            .await
            .expect("token");
    }
    let mut plain = Dev::new("dan", 1);
    register(
        &state,
        session(&state, "dan", "kept", 0),
        plain.body(t, None),
    )
    .await
    .expect("plain");
    let mut shared = Dev::new("dan", 2);
    let mut body = shared.body(t, None);
    body["shared"] = json!(true);
    body["share"] = json!(URL_SAFE_NO_PAD.encode([7u8; 32]));
    register(&state, session(&state, "dan", "shared", 0), body)
        .await
        .expect("shared");
    let read_share = || {
        let state = state.clone();
        let id = shared.id.clone();
        async move {
            share(
                State(state.clone()),
                super::E2eeOn(()),
                AuthedSession(session(&state, "dan", "shared", 0)),
                Path(id),
            )
            .await
            .map(|Json(s)| s.share)
        }
    };
    assert_eq!(
        read_share().await.expect("share"),
        URL_SAFE_NO_PAD.encode([7u8; 32])
    );
    sqlx::query("DELETE FROM tokens")
        .execute(&state.db)
        .await
        .expect("sessions end");
    crate::e2ee::sessions::settle(&state)
        .await
        .expect("settled");
    let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, state, session, share FROM e2ee_devices WHERE username = 'dan' ORDER BY id",
    )
    .fetch_all(&state.db)
    .await
    .expect("devices");
    assert_eq!(
        rows,
        [
            (plain.id.clone(), "pending".to_string(), None, None),
            (shared.id.clone(), "revoked".to_string(), None, None),
        ]
    );
    assert_eq!(
        refused(read_share().await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    sqlx::query("UPDATE e2ee_devices SET last_seen_at = $1 WHERE id = $2")
        .bind(t - 91 * 86_400)
        .bind(&plain.id)
        .execute(&state.db)
        .await
        .expect("idle");
    crate::e2ee::sessions::settle(&state)
        .await
        .expect("settled");
    let idle: (String, Option<String>) =
        sqlx::query_as("SELECT state, revoked_reason FROM e2ee_devices WHERE id = $1")
            .bind(&plain.id)
            .fetch_one(&state.db)
            .await
            .expect("idle");
    assert_eq!(idle, ("revoked".to_string(), Some("idle".to_string())));
    done(state, path).await;
}

#[tokio::test]
async fn device_label_rename_own_only() {
    let (state, path, _aek, first, second) = alice("e2ee-rename").await;
    user(&state, "bob").await;
    let rename_as = |who: Session, id: String, label: &str| {
        let state = state.clone();
        let body = serde_json::from_value::<DeviceLabel>(json!({ "label": label })).expect("body");
        async move {
            rename(
                State(state),
                super::E2eeOn(()),
                AuthedSession(who),
                Path(id),
                Json(body),
            )
            .await
            .map(|Json(d)| d.device.label)
        }
    };
    let renamed = rename_as(
        session(&state, "alice", "t1", 0),
        second.id.clone(),
        "  Phone ",
    )
    .await
    .expect("renamed");
    assert_eq!(renamed.as_deref(), Some("Phone"));
    assert_eq!(
        refused(rename_as(session(&state, "alice", "t1", 0), first.id.clone(), "").await)
            .map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    assert_eq!(
        refused(rename_as(session(&state, "bob", "b1", 0), first.id.clone(), "Mine").await)
            .map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    revoke_as(
        &state,
        session(&state, "alice", "t2", 0),
        &second.id,
        json!({}),
    )
    .await
    .expect("signed out");
    assert_eq!(
        refused(rename_as(session(&state, "alice", "t1", 0), second.id.clone(), "Old").await)
            .map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    done(state, path).await;
}
