use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::annotations::{AnnotationReq, AnnotationsQuery, annotate, list, remove};
use super::request_tests::switch;
use super::send_tests::{FRANK, bearer, both, envelope, post};
use super::tests::refused;
use crate::api::messages::edit;
use crate::api::test_util::{done, mem_user};
use crate::api::{ApiError, Authed, Message};
use crate::state::AppState;
use crate::ws::WsEvent;

async fn patch(
    state: &AppState,
    who: &str,
    token: &str,
    id: i64,
    body: Value,
) -> Result<Message, ApiError> {
    edit(
        State(state.clone()),
        Path(id),
        Authed(mem_user(who, false)),
        bearer(token),
        Json(serde_json::from_value(body).expect("body")),
    )
    .await
    .map(|Json(m)| m)
}

async fn note(
    state: &AppState,
    who: &str,
    token: &str,
    id: i64,
    kind: &str,
    env: String,
) -> Result<i64, ApiError> {
    annotate(
        State(state.clone()),
        Authed(mem_user(who, false)),
        bearer(token),
        Path(id),
        Json(AnnotationReq {
            kind: kind.to_string(),
            env,
            frank: FRANK.to_string(),
        }),
    )
    .await
    .map(|Json(a)| a.annotation.id)
}

#[tokio::test]
async fn encrypted_messages_take_encrypted_edits_reactions_and_votes_only() {
    let (state, path, gid, dm) = both("e2ee_annotations").await;
    switch(&state, true).await;
    let sealed = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({"content": "", "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}}),
    )
    .await
    .expect("sent")
    .id;
    let plain = post(&state, "bob", "tb", dm, json!({"content": "plain"}))
        .await
        .expect("plain")
        .id;
    let alice_env = || json!({"e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": FRANK}});
    assert_eq!(
        refused(patch(&state, "alice", "ta", sealed, json!({"content": "clear"})).await),
        Some((
            StatusCode::BAD_REQUEST,
            crate::e2ee::content::UPDATE_TO_POST.to_string()
        ))
    );
    assert_eq!(
        refused(
            patch(
                &state,
                "bob",
                "tb",
                plain,
                json!({"e2ee": {"env": envelope(&gid, 1, 1, 0, 0), "frank": FRANK}})
            )
            .await
        ),
        Some((
            StatusCode::BAD_REQUEST,
            "Plain messages can't be edited into encrypted ones".to_string()
        ))
    );
    assert_eq!(
        refused(
            patch(
                &state,
                "bob",
                "tb",
                sealed,
                json!({"e2ee": {"env": envelope(&gid, 1, 1, 0, 0), "frank": FRANK}})
            )
            .await
        )
        .map(|r| r.0),
        Some(StatusCode::FORBIDDEN),
        "only the author edits"
    );
    let mut rx = state.hub.subscribe();
    for _ in 0..7 {
        patch(&state, "alice", "ta", sealed, alice_env())
            .await
            .expect("edited");
    }
    let edited = patch(&state, "alice", "ta", sealed, alice_env())
        .await
        .expect("edited");
    assert!(edited.edited_at.is_some());
    assert_eq!(
        edited
            .annotations
            .iter()
            .filter(|a| a.kind == "edit")
            .count(),
        1
    );
    let trail: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_edit_trail WHERE message_id = $1")
            .bind(sealed)
            .fetch_one(&state.db)
            .await
            .expect("trail");
    assert_eq!(trail, 5);
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, WsEvent::MessageUpdated { .. }))
    );
    let bob_env = || envelope(&gid, 1, 1, 0, 0);
    assert_eq!(
        refused(note(&state, "bob", "tb", plain, "react", bob_env()).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That message isn't end-to-end encrypted".to_string()
        ))
    );
    assert_eq!(
        refused(
            note(
                &state,
                "bob",
                "tb",
                sealed,
                "react",
                envelope(&gid, 1, 1, 300, 0)
            )
            .await
        ),
        Some((StatusCode::BAD_REQUEST, "Timer mismatch".to_string()))
    );
    let mut rx = state.hub.subscribe();
    let first = note(&state, "bob", "tb", sealed, "react", bob_env())
        .await
        .expect("reacted");
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|e| matches!(e,
        WsEvent::E2eeAnnotation { message_id, annotation, .. } if message_id == sealed && annotation.id == first)));
    for _ in 1..20 {
        note(&state, "bob", "tb", sealed, "react", bob_env())
            .await
            .expect("within the cap");
    }
    assert_eq!(
        refused(note(&state, "bob", "tb", sealed, "react", bob_env()).await),
        Some((StatusCode::BAD_REQUEST, "Too many reactions".to_string()))
    );
    for _ in 0..3 {
        note(&state, "bob", "tb", sealed, "vote", bob_env())
            .await
            .expect("voted");
    }
    let votes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_annotations WHERE message_id = $1 AND kind = 'vote'",
    )
    .bind(sealed)
    .fetch_one(&state.db)
    .await
    .expect("votes");
    assert_eq!(votes, 1, "a new vote replaces the last");
    assert_eq!(
        refused(note(&state, "bob", "tb", sealed, "poll_close", bob_env()).await).map(|r| r.0),
        Some(StatusCode::FORBIDDEN)
    );
    let page = |after: i64| {
        let state = state.clone();
        async move {
            list(
                State(state),
                Authed(mem_user("alice", false)),
                Path(sealed),
                Query(AnnotationsQuery { after, kind: None }),
            )
            .await
            .expect("page")
        }
    };
    let first_page = page(0).await;
    assert_eq!(first_page.0.len(), 22);
    assert_eq!(first_page.1, None);
    remove(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path((sealed, first)),
    )
    .await
    .err()
    .expect("only its author");
    let _ = remove(
        State(state.clone()),
        Authed(mem_user("bob", false)),
        Path((sealed, first)),
    )
    .await
    .expect("removed");
    assert_eq!(page(0).await.0.len(), 21);
    done(state, path).await;
}
