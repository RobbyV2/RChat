use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use ed25519_dalek::{Signer, SigningKey};
use rchat_e2ee::codec::{aek_bytes, backup_pubs_bytes};
use rchat_e2ee::profile::KEY_SUITE;
use serde_json::{Value, json};

use super::approval_tests::alice;
use super::backup::{
    BackupOut, ItemsQuery, delete_backup, get_backup, list_items, put_backup, put_items,
};
use super::tests::{Aek, b64, refused, session};
use crate::api::reauth::{AuthedSession, Session, issue_nonce};
use crate::api::test_util::{PHRASE_KEY, done, mem_user, phrase_sign};
use crate::api::{ApiError, Authed};
use crate::db::secret_key;
use crate::limits::Limits;
use crate::state::AppState;

fn recovery() -> SigningKey {
    SigningKey::from_bytes(
        &hex::decode("3ce6f2b19c948b2c6f3cc5d0f429bab3812866054615593caf48839dec55ca2f")
            .expect("hex")
            .try_into()
            .expect("32 bytes"),
    )
}

/// Alice with a backup phrase, an approved device on session `t1` and a pending one on `t2`.
async fn ready(tag: &str) -> (AppState, std::path::PathBuf, Aek) {
    let (state, path, aek, _first, _second) = alice(tag).await;
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(&state.db)
        .await
        .expect("phrase");
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'alice', 0)")
        .bind(secret_key("t1"))
        .execute(&state.db)
        .await
        .expect("token");
    (state, path, aek)
}

fn own(state: &AppState, token: &str) -> Session {
    let mut s = session(state, "alice", token, 0);
    s.user.recovery_pub = Some(PHRASE_KEY.to_string());
    s
}

/// A header body for `version`, sealed to the phrase key of the seed `phrase`.
fn header(aek: &Aek, version: u32, phrase: [u8; 32]) -> Value {
    let phrase = rchat_crypto::kem::DecapsulationKey::from_seed(KEY_SUITE, &phrase)
        .encapsulation_key()
        .encode();
    let pubs = backup_pubs_bytes("alice", version, &phrase).expect("pubs");
    let vouched = aek_bytes("alice", &aek.public_bytes(), 1).expect("aek");
    json!({
        "version": version,
        "phrase_pub": b64(&phrase),
        "pubs_sig": aek.sign(&pubs),
        "aek_sig": b64(&recovery().sign(&vouched).to_bytes()),
        "header": b64(&[version as u8; 40]),
    })
}

async fn proof(state: &AppState, purpose: &str, context: &str) -> Value {
    state.clock.advance(4);
    let nonce = issue_nonce(&state.db, "alice", state.clock.unix())
        .await
        .expect("nonce");
    json!({"phrase": {"nonce": nonce, "sig": phrase_sign(purpose, "alice", &nonce, context)}})
}

async fn put(
    state: &AppState,
    token: &str,
    mut body: Value,
    reauth: Option<Value>,
) -> Result<BackupOut, ApiError> {
    if let (Value::Object(b), Some(reauth)) = (&mut body, reauth) {
        b.insert("reauth".to_string(), reauth);
    }
    put_backup(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(state, token)),
        Json(serde_json::from_value(body).expect("body")),
    )
    .await
    .map(|Json(b)| b)
}

/// Puts `body` as a header with a new phrase key: the phrase proof first.
async fn put_new(state: &AppState, body: Value) -> Result<BackupOut, ApiError> {
    let context = body["phrase_pub"].as_str().expect("key").to_string();
    let reauth = proof(state, "set_e2ee_backup", &context).await;
    put(state, "t1", body, Some(reauth)).await
}

async fn current(state: &AppState) -> Result<BackupOut, ApiError> {
    get_backup(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(state, "t1")),
    )
    .await
    .map(|Json(b)| b)
}

async fn items(state: &AppState, list: Value) -> Result<i64, ApiError> {
    put_items(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(state, "t1")),
        Json(serde_json::from_value(json!({"items": list})).expect("items")),
    )
    .await
    .map(|Json(i)| i.bytes)
}

#[tokio::test]
async fn backup_version_cas() {
    let (state, path, aek) = ready("e2ee_backup_cas").await;
    assert_eq!(
        refused(current(&state).await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    let first = put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    assert_eq!((first.version, first.bytes), (1, 0));
    for v in [1, 3] {
        assert_eq!(
            refused(put(&state, "t1", header(&aek, v, [5; 32]), None).await),
            Some((
                StatusCode::CONFLICT,
                "Backup changed. Try again.".to_string()
            )),
            "version {v}"
        );
    }
    put(&state, "t1", header(&aek, 2, [5; 32]), None)
        .await
        .expect("the same phrase key needs no proof");
    assert_eq!(current(&state).await.expect("stored").version, 2);
    items(
        &state,
        json!([{"kind": "trust", "item": "trust", "version": 2, "data": "AQ"}]),
    )
    .await
    .expect("item");
    let Json(_) = delete_backup(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(&state, "t1")),
        Json(
            serde_json::from_value(json!({"reauth": {"fresh_session": true}, "items": true}))
                .expect("body"),
        ),
    )
    .await
    .expect("deleted");
    assert_eq!(
        refused(current(&state).await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_backup_items")
        .fetch_one(&state.db)
        .await
        .expect("items");
    assert_eq!(left, 0);
    put_new(&state, header(&aek, 3, [5; 32]))
        .await
        .expect("a deleted header counts on and asks for the phrase again");
    done(state, path).await;
}

#[tokio::test]
async fn backup_needs_aek_sig() {
    let (state, path, aek) = ready("e2ee_backup_sigs").await;
    let mut forged = header(&aek, 1, [5; 32]);
    forged["aek_sig"] = json!(b64(&SigningKey::from_bytes(&[8; 32]).sign(b"x").to_bytes()));
    assert_eq!(
        refused(put_new(&state, forged).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That signature doesn't verify".to_string()
        ))
    );
    let mut bare = header(&aek, 1, [5; 32]);
    bare["phrase_pub"] = json!(b64(&[5; 32]));
    bare["pubs_sig"] = json!(aek.sign(&backup_pubs_bytes("alice", 1, &[5; 32]).expect("pubs")));
    assert_eq!(
        refused(put_new(&state, bare).await),
        Some((
            StatusCode::BAD_REQUEST,
            "phrase_pub must be a base64url key".to_string()
        )),
        "a bare X25519 phrase key"
    );
    let mut unsigned = header(&aek, 1, [5; 32]);
    unsigned["pubs_sig"] = header(&aek, 1, [6; 32])["pubs_sig"].clone();
    assert_eq!(
        refused(put_new(&state, unsigned).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That signature doesn't verify".to_string()
        ))
    );
    assert_eq!(
        refused(put(&state, "t2", header(&aek, 1, [5; 32]), None).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Approve this device first".to_string()
        ))
    );
    sqlx::query("UPDATE users SET recovery_pub = NULL WHERE username = 'alice'")
        .execute(&state.db)
        .await
        .expect("no phrase");
    assert_eq!(
        refused(put(&state, "t1", header(&aek, 1, [5; 32]), None).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Set a backup phrase first".to_string()
        ))
    );
    done(state, path).await;
}

#[tokio::test]
async fn backup_phrase_pub_change_needs_phrase() {
    let (state, path, aek) = ready("e2ee_backup_phrase").await;
    assert_eq!(
        refused(put(&state, "t1", header(&aek, 1, [5; 32]), None).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Confirm with your backup phrase".to_string()
        )),
        "the first header names a new key too"
    );
    put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    state.clock.advance(4);
    assert_eq!(
        refused(
            put(
                &state,
                "t1",
                header(&aek, 2, [6; 32]),
                Some(json!({"fresh_session": true}))
            )
            .await
        ),
        Some((StatusCode::UNAUTHORIZED, "Wrong backup phrase".to_string()))
    );
    let elsewhere = proof(&state, "set_e2ee_backup", &b64(&[5; 32])).await;
    assert_eq!(
        refused(put(&state, "t1", header(&aek, 2, [6; 32]), Some(elsewhere)).await),
        Some((StatusCode::UNAUTHORIZED, "Wrong backup phrase".to_string()))
    );
    let next = header(&aek, 2, [6; 32]);
    let moved = put_new(&state, next.clone()).await.expect("moved");
    assert_eq!(
        (moved.version, json!(moved.phrase_pub)),
        (2, next["phrase_pub"].clone())
    );
    done(state, path).await;
}

#[tokio::test]
async fn phrase_remove_deletes_header() {
    let (state, path, aek) = ready("e2ee_backup_removed").await;
    put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    items(
        &state,
        json!([{"kind": "trust", "item": "trust", "version": 1, "data": b64(&[1; 10])}]),
    )
    .await
    .expect("item");
    let reauth = proof(&state, "remove", "").await;
    let Json(_) = crate::api::recovery::remove_phrase_at(
        &state,
        own(&state, "t1"),
        serde_json::from_value(json!({"reauth": reauth})).expect("body"),
        state.clock.unix(),
    )
    .await
    .expect("removed");
    assert_eq!(
        refused(current(&state).await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    let kept: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT version FROM e2ee_backups WHERE username = 'alice'), (SELECT COUNT(*) FROM e2ee_backup_items WHERE username = 'alice')",
    )
    .fetch_one(&state.db)
    .await
    .expect("kept");
    assert_eq!(kept, (1, 1), "the version and the items stay");
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(&state.db)
        .await
        .expect("phrase again");
    put_new(&state, header(&aek, 2, [6; 32]))
        .await
        .expect("again");
    let Json(gone) = crate::api::admin::remove_phrase(
        State(state.clone()),
        Authed(mem_user("root", true)),
        Path("alice".to_string()),
    )
    .await
    .expect("admin removal");
    assert!(gone.removed);
    assert_eq!(
        refused(current(&state).await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    done(state, path).await;
}

#[tokio::test]
async fn phrase_set_after_removal_rotates_items_key() {
    let (state, path, aek) = ready("e2ee_backup_rotates").await;
    put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    let mut tx = state.db.begin().await.expect("tx");
    crate::api::recovery::clear_phrase(&mut tx, "alice", crate::api::recovery::Clearing::Any)
        .await
        .expect("cleared");
    tx.commit().await.expect("commit");
    assert_eq!(
        refused(
            items(
                &state,
                json!([{"kind": "trust", "item": "trust", "version": 1, "data": "AQ"}])
            )
            .await
        )
        .map(|r| r.0),
        Some(StatusCode::NOT_FOUND),
        "no header, no items"
    );
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(&state.db)
        .await
        .expect("phrase again");
    assert_eq!(
        refused(put_new(&state, header(&aek, 1, [6; 32])).await).map(|r| r.0),
        Some(StatusCode::CONFLICT)
    );
    put_new(&state, header(&aek, 2, [6; 32]))
        .await
        .expect("next version");
    assert_eq!(
        refused(
            items(
                &state,
                json!([{"kind": "epochs", "item": "ab:1", "version": 1, "data": "AQ"}])
            )
            .await
        ),
        Some((
            StatusCode::BAD_REQUEST,
            "Backup changed. Try again.".to_string()
        ))
    );
    assert_eq!(
        items(
            &state,
            json!([{"kind": "epochs", "item": "ab:1", "version": 2, "data": "AQID"}])
        )
        .await
        .expect("stored"),
        3
    );
    let Json(listed) = list_items(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(&state, "t1")),
        Query(ItemsQuery {
            kind: Some("epochs".to_string()),
            cursor: None,
        }),
    )
    .await
    .map(|crate::api::Paged(list, _)| Json(list))
    .expect("listed");
    assert_eq!(
        listed
            .iter()
            .map(|i| (i.item.as_str(), i.version))
            .collect::<Vec<_>>(),
        [("ab:1", 2)]
    );
    done(state, path).await;
}

#[tokio::test]
async fn backup_items_cap_413() {
    let (state, path, aek) = ready("e2ee_backup_cap").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_backup_max_mib: 1,
        ..Limits::default()
    }));
    put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    let half = b64(&vec![1; 600 * 1024]);
    items(
        &state,
        json!([{"kind": "epochs", "item": "a:1", "version": 1, "data": half}]),
    )
    .await
    .expect("half");
    let full = items(
        &state,
        json!([{"kind": "epochs", "item": "a:2", "version": 1, "data": half}]),
    )
    .await;
    assert_eq!(
        refused(full),
        Some((StatusCode::PAYLOAD_TOO_LARGE, "Backup is full".to_string()))
    );
    items(
        &state,
        json!([{"kind": "epochs", "item": "a:1", "version": 1, "data": half}]),
    )
    .await
    .expect("replacing an item counts once");
    let pages: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_backup_items WHERE username = 'alice'")
            .fetch_one(&state.db)
            .await
            .expect("count");
    assert_eq!(pages, 1);
    done(state, path).await;
}

#[tokio::test]
async fn backup_off_at_zero() {
    let (state, path, aek) = ready("e2ee_backup_off").await;
    put_new(&state, header(&aek, 1, [5; 32]))
        .await
        .expect("first");
    let state = state.with_limits(Arc::new(Limits {
        e2ee_backup_max_mib: 0,
        ..Limits::default()
    }));
    let off = Some(StatusCode::NOT_FOUND);
    assert_eq!(refused(current(&state).await).map(|r| r.0), off);
    assert_eq!(
        refused(put(&state, "t1", header(&aek, 2, [5; 32]), None).await).map(|r| r.0),
        off
    );
    assert_eq!(
        refused(
            items(
                &state,
                json!([{"kind": "trust", "item": "trust", "version": 1, "data": "AQ"}])
            )
            .await
        )
        .map(|r| r.0),
        off
    );
    let deleted = delete_backup(
        State(state.clone()),
        super::E2eeOn(()),
        AuthedSession(own(&state, "t1")),
        Json(serde_json::from_value(json!({"reauth": {"fresh_session": true}})).expect("body")),
    )
    .await;
    assert_eq!(refused(deleted).map(|r| r.0), off);
    done(state, path).await;
}
