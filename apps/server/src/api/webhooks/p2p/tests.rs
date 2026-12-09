use axum::body::Body;
use axum::http::Request as HttpRequest;
use serde_json::{Value, json};

use super::*;
use crate::api::test_util::{done, each_db_keyed, mem_user, site_sets, temp_state};

const ROOM: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const HOOK: &str = "BBBBBBBBBBBBBBBBBBBBBB";

fn ik() -> String {
    use base64::Engine;
    let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes())
}

type Refused = (StatusCode, String);

fn refused(ApiError(code, text, _): ApiError) -> Refused {
    (code, text)
}

async fn create(state: &AppState, who: &str, hook: &str) -> Result<P2pHookSecret, Refused> {
    create_hook(
        State(state.clone()),
        Authed(mem_user(who, false)),
        Json(NewP2pHook {
            ik: ik(),
            room: ROOM.to_string(),
            hook: hook.to_string(),
        }),
    )
    .await
    .map(|Json(made)| made)
    .map_err(refused)
}

async fn send(
    state: &AppState,
    id: i64,
    token: &str,
    kind: &str,
    body: Vec<u8>,
) -> Result<i64, Refused> {
    let req = HttpRequest::builder()
        .method("POST")
        .header(header::CONTENT_TYPE, kind)
        .body(Body::from(body))
        .expect("request");
    let res = execute_hook(
        State(state.clone()),
        Path((id.to_string(), token.to_string())),
        req,
    )
    .await
    .map_err(refused)?;
    assert_eq!(res.status(), StatusCode::ACCEPTED);
    let bytes = axum::body::to_bytes(res.into_body(), 1024)
        .await
        .expect("body");
    let queued: P2pPostQueued = serde_json::from_slice(&bytes).expect("json");
    Ok(queued.id)
}

async fn post(state: &AppState, id: i64, token: &str, body: Value) -> Result<i64, Refused> {
    let body = serde_json::to_vec(&body).expect("json");
    send(state, id, token, "application/json", body).await
}

async fn waiting(state: &AppState, who: &str, id: i64) -> Result<Vec<P2pHookPost>, Refused> {
    list_posts(State(state.clone()), Authed(mem_user(who, false)), Path(id))
        .await
        .map(|Json(posts)| posts)
        .map_err(refused)
}

async fn ack(state: &AppState, who: &str, id: i64, ids: Vec<i64>) -> Result<(), Refused> {
    ack_posts(
        State(state.clone()),
        Authed(mem_user(who, false)),
        Path(id),
        Json(P2pPostAck { ids }),
    )
    .await
    .map(|_| ())
    .map_err(refused)
}

fn loose(limits: crate::limits::Limits) -> crate::limits::Limits {
    crate::limits::Limits {
        webhook_hook_burst: 10_000,
        ..limits
    }
}

async fn people(state: &AppState) {
    for name in ["alice", "bob"] {
        crate::db::NewUser::plain(name).add(&state.db).await;
    }
}

#[tokio::test]
async fn a_post_waits_for_its_owner_and_goes_when_acknowledged() {
    let (state, path) = temp_state("p2p_hook_flow").await;
    let state = state.with_limits(std::sync::Arc::new(loose(Default::default())));
    people(&state).await;
    site_sets(&state, json!({"profanity_filter": true})).await;
    let made = create(&state, "alice", HOOK).await.expect("made");
    assert_eq!(
        made.path,
        format!("/api/v1/p2p/hooks/{}/{}", made.webhook.id, made.token)
    );
    let id = made.webhook.id;
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM p2p_hooks WHERE id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .expect("hash");
    assert!(!stored.contains(&made.token), "only a keyed hash is kept");

    let mut rx = state.hub.subscribe();
    let first = post(
        &state,
        id,
        &made.token,
        json!({"content": "fuck this build", "username": "ignored", "embeds": [{"title": "shit"}]}),
    )
    .await
    .expect("the instance filter never reads P2P posts");
    let mut heard = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let WsEvent::P2pHookQueued {
            username,
            hook_id,
            pending,
        } = ev
        {
            heard.push((username, hook_id, pending));
        }
    }
    assert_eq!(heard, [("alice".to_string(), id, 1)]);

    assert_eq!(
        post(&state, id, "wrong", json!({"content": "x"})).await,
        Err((StatusCode::NOT_FOUND, "Unknown webhook".to_string()))
    );
    assert_eq!(
        post(&state, id + 9, &made.token, json!({"content": "x"})).await,
        Err((StatusCode::NOT_FOUND, "Unknown webhook".to_string()))
    );
    assert_eq!(
        post(&state, id, &made.token, json!({"content": "  "}))
            .await
            .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST)
    );
    assert_eq!(
        post(
            &state,
            id,
            &made.token,
            json!({"embeds": [{}, {}, {}, {}, {}, {}]})
        )
        .await
        .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST),
        "a room shows at most 5 embeds"
    );
    assert_eq!(
        send(
            &state,
            id,
            &made.token,
            "multipart/form-data; boundary=x",
            b"--x--".to_vec()
        )
        .await,
        Err((
            StatusCode::BAD_REQUEST,
            "Send JSON. Webhooks of P2P servers take no files".to_string()
        ))
    );

    assert_eq!(
        waiting(&state, "bob", id).await.map(|p| p.len()),
        Err((StatusCode::NOT_FOUND, "Not found".to_string())),
        "another account reads nothing"
    );
    assert_eq!(
        ack(&state, "bob", id, vec![first]).await,
        Err((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    let posts = waiting(&state, "alice", id).await.expect("posts");
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].id, first);
    let body = posts[0].body.as_ref().expect("body");
    assert_eq!(body.content, "fuck this build");
    assert_eq!(body.embeds[0].title.as_deref(), Some("shit"));

    let listed = list_hooks(State(state.clone()), Authed(mem_user("alice", false)))
        .await
        .expect("list")
        .0;
    assert_eq!(
        listed
            .iter()
            .map(|h| (h.id, h.room.as_str(), h.hook.as_str(), h.pending))
            .collect::<Vec<_>>(),
        [(id, ROOM, HOOK, 1)]
    );
    assert!(listed[0].last_used_at.is_some());
    let bobs = list_hooks(State(state.clone()), Authed(mem_user("bob", false)))
        .await
        .expect("list")
        .0;
    assert!(bobs.is_empty());

    ack(&state, "alice", id, vec![first, first + 50])
        .await
        .expect("acknowledged");
    assert!(
        waiting(&state, "alice", id)
            .await
            .expect("posts")
            .is_empty()
    );
    assert_eq!(
        ack(&state, "alice", id, (0..51).collect())
            .await
            .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST)
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_queue_the_size_the_time_and_the_pace_are_capped() {
    let (state, path) = temp_state("p2p_hook_caps").await;
    let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        p2p_hook_queue_max: 2,
        p2p_hook_post_bytes: 300,
        p2p_hooks_per_account: 1,
        ..loose(Default::default())
    }));
    people(&state).await;
    let made = create(&state, "alice", HOOK).await.expect("made");
    let (id, token) = (made.webhook.id, made.token);
    assert_eq!(
        create(&state, "alice", "CCCCCCCCCCCCCCCCCCCCCC")
            .await
            .map(|_| ())
            .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST),
        "one webhook per account here"
    );
    assert_eq!(
        post(&state, id, &token, json!({"content": "x".repeat(400)}))
            .await
            .map_err(|e| e.0),
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    );
    let first = post(&state, id, &token, json!({"content": "one"}))
        .await
        .expect("one");
    post(&state, id, &token, json!({"content": "two"}))
        .await
        .expect("two");
    assert_eq!(
        post(&state, id, &token, json!({"content": "three"})).await,
        Err((
            StatusCode::TOO_MANY_REQUESTS,
            "Too many posts are waiting for this webhook".to_string()
        ))
    );
    sqlx::query("UPDATE p2p_hook_posts SET expires_at = $1 WHERE id = $2")
        .bind(state.clock.unix() - 1)
        .bind(first)
        .execute(&state.db)
        .await
        .expect("aged");
    let left = waiting(&state, "alice", id).await.expect("posts");
    assert_eq!(left.len(), 1, "a post past its time is not handed out");
    post(&state, id, &token, json!({"content": "three"}))
        .await
        .expect("an expired post frees its place");
    assert_eq!(
        sweep(&state.db, state.clock.unix()).await.expect("sweep"),
        1
    );

    let again = create(&state, "alice", HOOK).await.expect("a new URL");
    assert_eq!(again.webhook.id, id);
    assert_eq!(again.webhook.pending, 0, "a new URL starts empty");
    assert_eq!(
        post(&state, id, &token, json!({"content": "x"})).await,
        Err((StatusCode::NOT_FOUND, "Unknown webhook".to_string())),
        "the old URL is dead"
    );
    let reset = reset_hook_token(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
    )
    .await
    .expect("reset")
    .0;
    assert_eq!(
        post(&state, id, &again.token, json!({"content": "x"}))
            .await
            .map_err(|e| e.0),
        Err(StatusCode::NOT_FOUND)
    );
    post(&state, id, &reset.token, json!({"content": "x"}))
        .await
        .expect("the newest URL posts");
    assert!(
        reset_hook_token(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Path(id)
        )
        .await
        .is_err()
    );
    assert!(
        delete_hook(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Path(id)
        )
        .await
        .is_err()
    );
    let _ = delete_hook(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
    )
    .await
    .expect("deleted");
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM p2p_hooks) + (SELECT COUNT(*) FROM p2p_hook_posts)",
    )
    .fetch_one(&state.db)
    .await
    .expect("count");
    assert_eq!(rows, 0);

    let strict = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        webhook_hook_burst: 1,
        ..Default::default()
    }));
    let paced = create(&strict, "bob", HOOK).await.expect("made");
    post(
        &strict,
        paced.webhook.id,
        &paced.token,
        json!({"content": "x"}),
    )
    .await
    .expect("first");
    assert_eq!(
        post(
            &strict,
            paced.webhook.id,
            &paced.token,
            json!({"content": "x"})
        )
        .await
        .map_err(|e| e.0),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    done(strict, path).await;
}

#[tokio::test]
async fn the_switches_close_every_route() {
    let (state, path) = temp_state("p2p_hook_off").await;
    let state = state.with_limits(std::sync::Arc::new(loose(Default::default())));
    people(&state).await;
    let made = create(&state, "alice", HOOK).await.expect("made");
    for off in ["incoming_webhooks", "p2p"] {
        site_sets(&state, json!({ off: false })).await;
        assert_eq!(
            create(&state, "alice", HOOK)
                .await
                .map(|_| ())
                .map_err(|e| e.0),
            Err(StatusCode::NOT_FOUND),
            "{off}"
        );
        assert_eq!(
            post(
                &state,
                made.webhook.id,
                &made.token,
                json!({"content": "x"})
            )
            .await
            .map_err(|e| e.0),
            Err(StatusCode::NOT_FOUND),
            "{off}"
        );
        assert_eq!(
            waiting(&state, "alice", made.webhook.id)
                .await
                .map(|_| ())
                .map_err(|e| e.0),
            Err(StatusCode::NOT_FOUND),
            "{off}"
        );
        assert!(
            list_hooks(State(state.clone()), Authed(mem_user("alice", false)))
                .await
                .is_err(),
            "{off}"
        );
        site_sets(&state, json!({ off: true })).await;
    }
    post(
        &state,
        made.webhook.id,
        &made.token,
        json!({"content": "x"}),
    )
    .await
    .expect("on again");
    done(state, path).await;
}

#[tokio::test]
async fn waiting_posts_are_sealed_while_the_site_requires_it() {
    for (state, temp) in each_db_keyed("p2p_hook_sealed").await {
        let state = state.with_limits(std::sync::Arc::new(loose(Default::default())));
        let require = |on: bool| {
            let state = state.clone();
            async move {
                crate::api::seal::require_site(
                    &state,
                    crate::api::admin::SiteAdmin::of(mem_user("root", true)).expect("site admin"),
                    on,
                )
                .await
                .map(|_| ())
                .expect("site");
            }
        };
        people(&state).await;
        let made = create(&state, "alice", HOOK).await.expect("made");
        let id = made.webhook.id;
        post(&state, id, &made.token, json!({"content": "plain"}))
            .await
            .expect("plain");
        require(true).await;
        post(&state, id, &made.token, json!({"content": "secret"}))
            .await
            .expect("sealed");
        let rows: Vec<(Option<String>, Option<Vec<u8>>)> =
            sqlx::query_as("SELECT body, body_sealed FROM p2p_hook_posts ORDER BY id")
                .fetch_all(&state.db)
                .await
                .expect("rows");
        assert!(rows[0].0.as_deref().is_some_and(|b| b.contains("plain")));
        assert!(rows[0].1.is_none());
        assert!(rows[1].0.is_none(), "no plain copy of a sealed post");
        let record = rows[1].1.as_ref().expect("record");
        assert!(!String::from_utf8_lossy(record).contains("secret"));
        let read: Vec<String> = waiting(&state, "alice", id)
            .await
            .expect("posts")
            .into_iter()
            .map(|p| p.body.expect("opens").content)
            .collect();
        assert_eq!(read, ["plain", "secret"]);
        temp.done(state).await;
    }
}

#[test]
fn a_new_hook_names_a_key_and_plain_ids() {
    let ik = ik();
    assert!(P2pHookTarget::parse(&ik, ROOM, HOOK).is_ok());
    assert!(P2pHookTarget::parse("not a key", ROOM, HOOK).is_err());
    assert!(P2pHookTarget::parse(&ik, "", HOOK).is_err());
    assert!(P2pHookTarget::parse(&ik, "room/1", HOOK).is_err());
    assert!(P2pHookTarget::parse(&ik, ROOM, &"h".repeat(ID_MAX + 1)).is_err());
}
