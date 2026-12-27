use super::*;
use crate::{
    api::{Settings, SettingsExt},
    instance::Instance,
    ws::Hub,
};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;

mod publications;

const BASE: &str = "https://home.example";
const FINGER: &str = "/.well-known/webfinger?resource=acct%3Aalice%40home.example";
const ALICE: &str = "https://home.example/ap/users/alice";
const OUTBOX: &str = "/ap/users/alice/outbox";

#[test]
fn note_escapes_user_content_and_links_only_the_gated_attachment() {
    let mut post = LocalPost {
        id: 42,
        text: "<b>not markup</b>\r\nA & B".into(),
        created_at: 0,
        updated_at: None,
        attachment: None,
        sensitive: false,
        summary: None,
    };
    let text = note(BASE, "first_last", &post);
    assert_eq!(
        text["url"],
        "https://home.example/users/first_last/posts/42/"
    );
    assert_eq!(text["id"], "https://home.example/ap/posts/42");
    assert_eq!(text["to"], json!([PUBLIC]));
    assert_eq!(
        text["content"],
        "<p>&lt;b&gt;not markup&lt;/b&gt;<br>A &amp; B</p>"
    );
    assert_eq!(text["published"], "1970-01-01T00:00:00Z");
    assert!(text.get("updated").is_none() && text.get("summary").is_none());
    assert!(text.get("attachment").is_none());
    let attachment = json!({"type":"Document","mediaType":"image/png",
        "url":"https://home.example/api/v1/users/alice/posts/42/media?revision=current","name":"A garden"});
    post.attachment = Some(attachment.clone());
    post.updated_at = Some(60);
    post.sensitive = true;
    post.summary = Some("Garden & insects".into());
    let media = note(BASE, "alice", &post);
    assert_eq!(media["attributedTo"], ALICE);
    assert_eq!(media["attachment"], json!([attachment]));
    assert_eq!(media["summary"], "Garden & insects");
    assert_eq!(media["sensitive"], true);
    assert_eq!(media["updated"], "1970-01-01T00:01:00Z");
    assert_eq!(
        note(BASE, "renée", &post)["url"],
        "https://home.example/users/ren%C3%A9e/posts/42/"
    );
}

async fn state() -> AppState {
    let path = db::temp_db_path("ap_publish");
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(BASE));
    for (key, value) in [
        ("guests_enabled", "1"),
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("activitypub", "1"),
        ("profile_posts", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("post_follows", "1"),
    ] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(key).bind(value).execute(&state.db).await.unwrap();
    }
    Settings::forget(&state.db);
    db::NewUser::plain("alice")
        .shown("Alice")
        .hash("x")
        .add(&state.db)
        .await;
    consent(&state, true).await;
    state
}

async fn consent(state: &AppState, publish: bool) {
    sqlx::query(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
       SELECT username,uid,$1,1 FROM users WHERE username='alice'
       ON CONFLICT(username) DO UPDATE SET preferences=excluded.preferences",
    )
    .bind(
        json!({"activitypub":true,"activitypub_publish":publish,"activitypub_receive":true})
            .to_string(),
    )
    .execute(&state.db)
    .await
    .unwrap();
}

async fn request(state: &AppState, path: &str, accept: &str, status: StatusCode) -> Value {
    let req = Request::builder()
        .uri(path)
        .header(header::HOST, "bogus.invalid")
        .header("x-forwarded-host", "bogus.invalid")
        .header("x-guest-grant", "not-a-public-grant")
        .header(header::AUTHORIZATION, "Bearer ignored")
        .header(header::IF_NONE_MATCH, "*")
        .header(header::ACCEPT, accept)
        .body(Body::empty())
        .unwrap();
    let response = routes()
        .with_state(state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(response.status(), status, "{path}");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    if status == StatusCode::OK {
        let mime = if path.starts_with("/.well-known/webfinger") {
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            JRD
        } else if accept == LINKED {
            LINKED
        } else {
            ACTIVITY
        };
        assert_eq!(response.headers()[header::CONTENT_TYPE], mime, "{path}");
    }
    let body = to_bytes(response.into_body(), 512 * 1024).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(!value.to_string().contains("bogus.invalid"));
    value
}

async fn shown(state: &AppState, path: &str) -> Value {
    request(state, path, ACTIVITY, StatusCode::OK).await
}

async fn denied(state: &AppState, path: &str) {
    let value = request(state, path, ACTIVITY, StatusCode::NOT_FOUND).await;
    assert!(!value.to_string().contains("alice"));
}

#[tokio::test]
async fn webfinger_and_actor_publish_only_current_anonymous_profile_fields() {
    let state = state().await;
    let web = shown(&state, FINGER).await;
    assert_eq!(web["subject"], "acct:alice@home.example");
    assert_eq!(
        web["links"][0],
        json!({"rel":"self","type":ACTIVITY,"href":ALICE})
    );
    let only = shown(&state, &format!("{FINGER}&rel=self&rel=unrelated")).await;
    assert_eq!(only["links"], json!([web["links"][0]]));
    let reverse = shown(&state, &format!("/.well-known/webfinger?resource={ALICE}")).await;
    assert_eq!(web, reverse);
    denied(
        &state,
        "/.well-known/webfinger?resource=acct:alice@bogus.invalid",
    )
    .await;
    request(
        &state,
        &format!("{FINGER}&resource=acct:bob@home.example"),
        JRD,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let person = request(&state, "/ap/users/alice", LINKED, StatusCode::OK).await;
    assert_eq!(person["type"], "Person");
    assert_eq!(person["name"], "Alice");
    assert_eq!(person["preferredUsername"], "alice");
    assert_eq!(person["id"], ALICE);
    assert_eq!(person["inbox"], format!("{ALICE}/inbox"));
    assert_eq!(person["publicKey"]["owner"], ALICE);
    assert_eq!(person["publicKey"]["id"], format!("{ALICE}#main-key"));
    assert!(
        person["publicKey"]["publicKeyPem"]
            .as_str()
            .unwrap()
            .starts_with("-----BEGIN PUBLIC KEY-----")
    );
    assert!(!person.to_string().contains("PRIVATE KEY"));
    for hidden in ["password_hash", "uid", "secret", "avatar_image"] {
        assert!(person.get(hidden).is_none());
    }
    consent(&state, false).await;
    denied(&state, FINGER).await;
    denied(&state, "/ap/users/alice").await;
    sqlx::query("UPDATE settings SET value='0' WHERE key='activitypub'")
        .execute(&state.db)
        .await
        .unwrap();
    denied(&state, "/.well-known/webfinger").await;
    db::close(&state.db).await;
}

#[tokio::test]
async fn signup_profile_restrictions_win_over_public_preferences_and_a_stale_reader() {
    let primary = state().await;
    let replica = state().await;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO profiles(name,name_key,created_at,updated_at)
        VALUES('Restricted','restricted',1,1) RETURNING id",
    )
    .fetch_one(&primary.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'profile_visibility',$2)",
    )
    .bind(id)
    .bind(json!("shared").to_string())
    .execute(&primary.db)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET profile_id=$1 WHERE username='alice'")
        .bind(id)
        .execute(&primary.db)
        .await
        .unwrap();
    let lagged = primary.clone().with_reader(replica.db.clone());
    for path in [
        FINGER,
        "/ap/users/alice",
        "/ap/users/alice/followers",
        "/ap/users/alice/following",
        OUTBOX,
    ] {
        denied(&lagged, path).await;
    }
    let keys: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_keys")
        .fetch_one(&primary.db)
        .await
        .unwrap();
    assert_eq!(keys, 0);
    drop(lagged);
    db::close(&primary.db).await;
    db::close(&replica.db).await;
}

#[tokio::test]
async fn collections_publish_counts_without_relationships() {
    let state = state().await;
    let db = &state.db;
    for (actor, direction, status) in [
        ("one", "in", "accepted"),
        ("two", "in", "pending"),
        ("three", "out", "accepted"),
        ("four", "out", "accepted"),
        ("blocked", "in", "accepted"),
    ] {
        sqlx::query(
            "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
            SELECT uid,$1,$2,$3,$4,1 FROM users WHERE username='alice'",
        )
        .bind(format!("https://peer.example/{actor}"))
        .bind(direction)
        .bind(status)
        .bind(format!("https://peer.example/{actor}/follow"))
        .execute(db)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO ap_moderation(local_uid,remote,kind,created_at)
         SELECT uid,'https://peer.example/blocked','block',1 FROM users WHERE username='alice'",
    )
    .execute(db)
    .await
    .unwrap();
    for (path, n) in [("followers", 1), ("following", 2)] {
        let collection = shown(&state, &format!("/ap/users/alice/{path}")).await;
        assert_eq!(collection["totalItems"], n);
        assert!(!collection.to_string().contains("peer.example"));
    }
    db::close(db).await;
}
