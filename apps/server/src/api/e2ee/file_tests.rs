use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_e2ee::envelope::Row;
use serde_json::json;

use super::frank_tests::{say, send};
use super::request_tests::switch;
use super::send_tests::{FRANK, envelope, pair, post};
use super::tests::refused;
use crate::api::Authed;
use crate::api::messages::{ForwardPlain, PlainTarget, forward_plain};
use crate::api::test_util::{done, mem_user};
use crate::db::MediaKind;
use crate::state::AppState;

async fn upload(state: &AppState, id: &str, who: &str, sealed: bool) {
    let (name, mime) = match sealed {
        true => ("file", "application/octet-stream"),
        false => ("notes.txt", "text/plain"),
    };
    crate::api::media::store_media(
        &state.db,
        id,
        name,
        mime,
        4,
        Some(b"abcd"),
        who,
        state.clock.unix(),
    )
    .await
    .expect("stored");
    sqlx::query("UPDATE media SET e2ee = $1 WHERE id = $2")
        .bind(i64::from(sealed))
        .bind(id)
        .execute(&state.db)
        .await
        .expect("marked");
}

#[tokio::test]
async fn one_file_per_encrypted_message() {
    let (state, path, _alice, _bob, gid, dm) = pair("e2ee_files").await;
    switch(&state, true).await;
    upload(&state, "0123456789abcdef0123456789abcde1", "alice", true).await;
    upload(&state, "0123456789abcdef0123456789abcde2", "alice", false).await;
    let sealed = |media: &str| json!({"content": "", "media_id": media, "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}});
    let unknown = Some((StatusCode::BAD_REQUEST, "Unknown media".to_string()));
    assert_eq!(
        refused(
            post(
                &state,
                "alice",
                "ta",
                dm,
                sealed("0123456789abcdef0123456789abcde2")
            )
            .await
        ),
        unknown,
        "a plain upload in an encrypted message"
    );
    assert_eq!(
        refused(
            post(
                &state,
                "alice",
                "ta",
                dm,
                json!({"content": "look", "media_id": "0123456789abcdef0123456789abcde1"}),
            )
            .await
        ),
        unknown,
        "an encrypted upload in a plain message"
    );
    let alt = json!({"content": "", "media_id": "0123456789abcdef0123456789abcde1", "media_alt": "a cat", "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}});
    assert_eq!(
        refused(post(&state, "alice", "ta", dm, alt).await).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST),
        "a description in the clear"
    );
    let sent = post(
        &state,
        "alice",
        "ta",
        dm,
        sealed("0123456789abcdef0123456789abcde1"),
    )
    .await
    .expect("sent");
    let file = sent.e2ee.as_ref().and_then(|e| e.media.as_ref());
    assert!(sent.media.is_none(), "the file rides inside e2ee");
    assert_eq!(
        file.map(|m| (m.id.as_str(), m.filename.as_str())),
        Some(("0123456789abcdef0123456789abcde1", "file"))
    );
    let loaded =
        crate::api::messages::load_message(&state.db, sent.id, crate::api::messages::Quotes::Skip)
            .await
            .expect("load")
            .expect("message");
    assert!(loaded.media.is_none());
    assert!(loaded.e2ee.and_then(|e| e.media).is_some());
    assert_eq!(
        refused(
            post(
                &state,
                "alice",
                "ta",
                dm,
                sealed("0123456789abcdef0123456789abcde1")
            )
            .await
        )
        .map(|r| r.0),
        Some(StatusCode::BAD_REQUEST),
        "the same file twice"
    );
    done(state, path).await;
}

#[tokio::test]
async fn p2p_encrypted_metadata_neutral() {
    let (state, path, _alice, _bob, gid, dm) = pair("e2ee_files_p2p").await;
    switch(&state, true).await;
    let sha = "ab".repeat(32);
    let sent = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({
            "content": "",
            "p2p": {"filename": "holiday.jpg", "size": 65536, "mime": "image/jpeg", "sha256": sha, "p2p_id": "0123456789abcdef0123456789abcdef"},
            "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}
        }),
    )
    .await
    .expect("sent");
    let row = sqlx::query(
        "SELECT media_filename, media_mime, media_size, media_kind, body FROM messages WHERE id = $1",
    )
    .bind(sent.id)
    .fetch_one(&state.db)
    .await
    .expect("row");
    use sqlx::Row as _;
    let stored: (String, String, i64, String) = (
        row.try_get(0).expect("name"),
        row.try_get(1).expect("mime"),
        row.try_get(2).expect("size"),
        row.try_get(3).expect("kind"),
    );
    assert_eq!(
        stored,
        (
            "file".into(),
            "application/octet-stream".into(),
            65536,
            "p2p".into()
        )
    );
    let file = sent.e2ee.and_then(|e| e.media).expect("file");
    assert_eq!(
        (file.kind, file.filename.as_str()),
        (MediaKind::P2p, "file")
    );
    done(state, path).await;
}

#[tokio::test]
async fn forward_plain_carries_the_uploaded_plain_file() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_forward_file").await;
    switch(&state, true).await;
    let said = say(
        &alice,
        (gid.as_str(), dm, 0),
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "with a file"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    upload(&state, "0123456789abcdef0123456789abcde3", "bob", false).await;
    upload(&state, "0123456789abcdef0123456789abcde4", "bob", true).await;
    upload(&state, "0123456789abcdef0123456789abcde5", "alice", false).await;
    let forward = |media: &str| {
        let state = state.clone();
        let body = ForwardPlain {
            target: PlainTarget {
                channel_id: None,
                dm_id: Some(dm),
            },
            inner: said.revealed(),
            fk: said.fk(),
            media_id: Some(media.to_string()),
        };
        async move {
            forward_plain(
                State(state),
                Path(id),
                Authed(mem_user("bob", false)),
                Json(body),
            )
            .await
            .map(|Json(m)| m)
        }
    };
    let unknown = Some((StatusCode::BAD_REQUEST, "Unknown media".to_string()));
    assert_eq!(
        refused(forward("0123456789abcdef0123456789abcde4").await),
        unknown,
        "an encrypted upload"
    );
    assert_eq!(
        refused(forward("0123456789abcdef0123456789abcde5").await),
        unknown,
        "someone else's upload"
    );
    let copy = forward("0123456789abcdef0123456789abcde3")
        .await
        .expect("forwarded");
    assert_eq!(
        (
            copy.content.as_str(),
            copy.media.as_ref().map(|m| m.filename.as_str())
        ),
        ("with a file", Some("notes.txt"))
    );
    assert_eq!(
        refused(forward("0123456789abcdef0123456789abcde3").await),
        unknown,
        "already on a message"
    );
    done(state, path).await;
}
