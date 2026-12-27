use super::*;

const OUR: &str = "https://local.example";
const THEM: &str = "https://remote.example/ap/users/ava";
const NOTE: &str = "https://remote.example/users/ava/statuses/3";

fn local_actor() -> String {
    actor(OUR, "bob")
}
fn activity(n: i64, kind: &str, target: Value) -> Value {
    json!({"id":format!("https://remote.example/activities/{n}"),"type":kind,
        "actor":THEM,"object":target,"to":[PUBLIC]})
}

fn create() -> Value {
    activity(
        1,
        "Create",
        json!({"type":"Note","attributedTo":THEM,"id":NOTE,
        "content":"<p>hello &amp; <b>goodbye</b></p>","to":[PUBLIC],
        "published":"2026-01-01T12:00:00Z"}),
    )
}

#[test]
fn private_ambiguous_unbound_or_sensitive_notes_are_refused() {
    assert!(wire::decode(br#"{"actor":"one","actor":"two"}"#).is_err());
    assert!(wire::decode(br#"{"object":{"sensitive":true,"sensitive":false}}"#).is_err());
    let valid = |v: &Value| Activity::parse(v, OUR, &local_actor(), 1_800_000_000).is_ok();
    assert!(valid(&create()));
    let mut warning = create();
    warning["summary"] = json!("warning");
    assert!(!valid(&warning));
    for (path, replacement) in [
        ("/to", json!([local_actor()])),
        ("/object/to", json!([local_actor()])),
        ("/object/id", json!("https://elsewhere.example/1")),
        ("/actor", json!("https://elsewhere.example/users/ava")),
        (
            "/object/attributedTo",
            json!([THEM, "https://remote.example/users/eve"]),
        ),
        ("/object/type", json!("Article")),
    ] {
        let mut post = create();
        *post.pointer_mut(path).unwrap() = replacement;
        assert!(!valid(&post), "{path}");
    }
    for (key, value) in [
        ("bcc", json!([THEM])),
        ("sensitive", json!(true)),
        ("summary", json!("warning")),
        ("inReplyTo", json!("https://local.example/ap/posts/003")),
        ("url", json!("http://remote.example/post")),
    ] {
        let mut post = create();
        post["object"][key] = value;
        assert!(!valid(&post), "{key}");
    }
}

#[test]
fn original_destination_and_key_owner_are_not_transitive() {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/activity+json".parse().unwrap());
    headers.insert("host", "local.example".parse().unwrap());
    let uri: Uri = "/ap/users/bob/inbox?raw=x%20y".parse().unwrap();
    destination(OUR, &local_actor(), &uri, &headers).unwrap();
    let wrong: Uri = "https://other.example/ap/users/bob/inbox".parse().unwrap();
    assert!(destination(OUR, &local_actor(), &wrong, &headers).is_err());
    headers.append("host", "local.example".parse().unwrap());
    assert!(destination(OUR, &local_actor(), &uri, &headers).is_err());
    let follow = activity(4, "Follow", json!(local_actor()));
    let mut undo = activity(5, "Undo", follow);
    undo["object"]["actor"] = json!("https://remote.example/users/eve");
    assert!(Activity::parse(&undo, OUR, &local_actor(), 1_800_000_000).is_err());
}

use crate::{api::test_util::done, clock::Clock, instance::Instance, ws::Hub};
use axum::{body::Body, http::Request};
use std::path::PathBuf;
use tower::ServiceExt;

const NOW: i64 = 1_800_000_000;
const PATH: &str = "/ap/users/bob/inbox?raw=x%20y";

async fn instance(tag: &str, url: &str, name: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(url))
        .with_clock(Clock::fixed(NOW));
    for (key, value) in [
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("guests_enabled", "1"),
        ("fed_allowlist", "0"),
        ("profile_posts", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("activitypub", "1"),
    ] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(value).execute(&state.db).await.unwrap();
    }
    Settings::forget(&state.db);
    db::NewUser::plain(name).hash("x").add(&state.db).await;
    sqlx::query(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
        SELECT username,uid,$2,1 FROM users WHERE username=$1",
    )
    .bind(name)
    .bind(
        json!({"activitypub":true,"activitypub_publish":true,"activitypub_receive":true})
            .to_string(),
    )
    .execute(&state.db)
    .await
    .unwrap();
    (state, path)
}

struct Pair {
    sender: AppState,
    receiver: AppState,
    paths: (PathBuf, PathBuf),
    uid: i64,
}

impl Pair {
    async fn new(tag: &str) -> Self {
        let (sender, a) = instance(&format!("{tag}_origin"), "https://remote.example", "ava").await;
        let (receiver, b) = instance(&format!("{tag}_receiver"), OUR, "bob").await;
        let uid = account(&receiver, "bob").await.unwrap();
        let key = signatures::public_key(&sender, "ava").await.unwrap();
        // Both clocks are fixed. Only the exact cached actor is used, with
        // the real public key from the sender and no DNS or live endpoint.
        assert!(receiver.limits.fed_profile_ttl_secs > 0);
        sqlx::query(
            "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
            VALUES($1,'remote.example','ava','Ava',$2,$3,$4,$5)",
        )
        .bind(THEM)
        .bind(format!("{THEM}/inbox"))
        .bind(format!("{THEM}#main-key"))
        .bind(key)
        .bind(NOW)
        .execute(&receiver.db)
        .await
        .unwrap();
        Self {
            sender,
            receiver,
            paths: (a, b),
            uid,
        }
    }

    async fn close(self) {
        done(self.sender, self.paths.0).await;
        done(self.receiver, self.paths.1).await;
    }

    async fn request(&self, value: &Value) -> Request<Body> {
        assert_eq!(value["actor"], THEM);
        let body = serde_json::to_vec(value).unwrap();
        let url = Url::parse(&format!("{OUR}{PATH}")).unwrap();
        let mut headers = signatures::sign(&self.sender, "ava", &Method::POST, &url, &body)
            .await
            .unwrap();
        headers.insert("content-type", "application/activity+json".parse().unwrap());
        let mut req = Request::post(PATH).body(Body::from(body)).unwrap();
        *req.headers_mut() = headers;
        req
    }

    async fn dispatch(&self, req: Request<Body>) -> StatusCode {
        routes()
            .with_state(self.receiver.clone())
            .oneshot(req)
            .await
            .unwrap()
            .status()
    }

    async fn deliver(&self, value: &Value) -> StatusCode {
        self.dispatch(self.request(value).await).await
    }

    async fn number(&self, query: &'static str) -> i64 {
        sqlx::query_scalar(query)
            .fetch_one(&self.receiver.db)
            .await
            .unwrap()
    }

    async fn following(&self, kind: &str) -> String {
        let id = fresh_id(OUR, "bob").unwrap();
        sqlx::query(
            "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
            VALUES($1,$2,'out',$3,$4,1)",
        )
        .bind(self.uid)
        .bind(THEM)
        .bind(kind)
        .bind(&id)
        .execute(&self.receiver.db)
        .await
        .unwrap();
        id
    }
}

#[tokio::test]
async fn signed_notes_enforce_full_target_actor_consent_and_monotonic_versions() {
    let pair = Box::pin(Pair::new("ap_signed_notes")).await;
    let mut req = pair.request(&create()).await;
    *req.uri_mut() = "/ap/users/bob/inbox?raw=x+y".parse().unwrap();
    assert_eq!(pair.dispatch(req).await, StatusCode::UNAUTHORIZED);
    let mut req = pair.request(&create()).await;
    *req.body_mut() = Body::from(format!("{} ", create()));
    assert_eq!(pair.dispatch(req).await, StatusCode::UNAUTHORIZED);
    // No accepted follow yet. A failed delivery cannot poison a later
    // valid one with the same id.
    assert!(pair.deliver(&create()).await.is_client_error());
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_received").await, 0);
    pair.following("accepted").await;
    for _ in 0..2 {
        assert_eq!(pair.deliver(&create()).await, StatusCode::ACCEPTED);
    }
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_received").await, 1);
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_feed").await, 1);
    let stored =
        || sqlx::query_scalar::<_, String>("SELECT body FROM ap_posts WHERE id=$1").bind(NOTE);
    assert_eq!(
        stored().fetch_one(&pair.receiver.db).await.unwrap(),
        "hello & goodbye"
    );

    let mut update = activity(2, "Update", create()["object"].clone());
    update["object"]["content"] = json!("<p>updated</p>");
    update["object"]["updated"] = json!("2026-01-03T00:00:00Z");
    assert_eq!(pair.deliver(&update).await, StatusCode::ACCEPTED);
    let mut late = activity(3, "Update", create()["object"].clone());
    late["object"]["updated"] = json!("2026-01-02T00:00:00Z");
    assert_eq!(pair.deliver(&late).await, StatusCode::ACCEPTED);
    assert_eq!(
        stored().fetch_one(&pair.receiver.db).await.unwrap(),
        "updated"
    );

    let boost = activity(4, "Announce", json!(NOTE));
    assert_eq!(pair.deliver(&boost).await, StatusCode::ACCEPTED);
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_feed").await, 2);
    assert_eq!(
        pair.deliver(&activity(5, "Undo", boost)).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_feed").await, 1);

    sqlx::query(
        "INSERT INTO ap_moderation(local_uid,remote,kind,created_at) VALUES($1,$2,'mute',1)",
    )
    .bind(pair.uid)
    .bind(THEM)
    .execute(&pair.receiver.db)
    .await
    .unwrap();
    let mut next = activity(6, "Create", create()["object"].clone());
    next["object"]["id"] = json!(format!("{NOTE}/next"));
    assert!(pair.deliver(&next).await.is_client_error());
    let deleted = activity(
        7,
        "Delete",
        json!({"type":"Tombstone","id":NOTE,"formerType":"Note"}),
    );
    assert_eq!(pair.deliver(&deleted).await, StatusCode::ACCEPTED);
    assert_eq!(stored().fetch_one(&pair.receiver.db).await.unwrap(), "");
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_feed").await, 0);
    sqlx::query("DELETE FROM ap_moderation")
        .execute(&pair.receiver.db)
        .await
        .unwrap();
    assert!(
        pair.deliver(&activity(8, "Create", create()["object"].clone()))
            .await
            .is_client_error()
    );
    sqlx::query("UPDATE social_preferences SET preferences=$1 WHERE username='bob'")
        .bind(json!({"activitypub":true,"activitypub_publish":true}).to_string())
        .execute(&pair.receiver.db)
        .await
        .unwrap();
    assert!(pair.deliver(&next).await.is_client_error());
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_posts").await, 1);
    pair.close().await;
}

#[tokio::test]
async fn follows_answers_and_undo_are_bound_to_one_direction_and_one_request() {
    let pair = Box::pin(Pair::new("ap_signed_follows")).await;
    let follow = activity(10, "Follow", json!(local_actor()));
    for _ in 0..2 {
        assert_eq!(pair.deliver(&follow).await, StatusCode::ACCEPTED);
    }
    assert_eq!(
        pair.number("SELECT COUNT(*) FROM ap_deliveries WHERE kind='Accept'")
            .await,
        1
    );
    let offered = pair.following("pending").await;
    let mut answer = activity(
        11,
        "Accept",
        json!({"type":"Follow","id":offered,
        "actor":local_actor(),"object":THEM}),
    );
    answer["object"]["object"] = json!("https://remote.example/users/eve");
    assert!(pair.deliver(&answer).await.is_client_error());
    answer["object"]["object"] = json!(THEM);
    assert_eq!(pair.deliver(&answer).await, StatusCode::ACCEPTED);
    assert_eq!(
        pair.number("SELECT COUNT(*) FROM ap_follows WHERE state='accepted'")
            .await,
        2
    );
    assert!(
        pair.deliver(&activity(12, "Reject", json!(offered)))
            .await
            .is_client_error()
    );

    let another = activity(13, "Follow", json!(local_actor()));
    assert_eq!(pair.deliver(&another).await, StatusCode::ACCEPTED);
    assert!(
        pair.deliver(&activity(14, "Undo", follow))
            .await
            .is_client_error()
    );
    assert_eq!(
        pair.deliver(&activity(15, "Undo", another)).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        pair.number("SELECT COUNT(*) FROM ap_follows WHERE direction='in'")
            .await,
        0
    );
    assert_eq!(
        pair.number("SELECT COUNT(*) FROM ap_follows WHERE direction='out'")
            .await,
        1
    );
    sqlx::query("DELETE FROM ap_follows")
        .execute(&pair.receiver.db)
        .await
        .unwrap();
    let fresh = pair.following("pending").await;
    assert_eq!(
        pair.deliver(&activity(16, "Reject", json!(fresh))).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_follows").await, 0);
    pair.close().await;
}

#[tokio::test]
async fn likes_and_replies_require_the_original_live_publication() {
    let pair = Box::pin(Pair::new("ap_signed_targets")).await;
    pair.following("accepted").await;
    let db = &pair.receiver.db;
    let post: i64 = sqlx::query_scalar(
        "INSERT INTO profile_posts(author,author_uid,body,audience,created_at)
        VALUES('bob',$1,'a public update','public',$2) RETURNING id",
    )
    .bind(pair.uid)
    .bind(NOW)
    .fetch_one(db)
    .await
    .unwrap();
    let target = object(OUR, post);
    let like = activity(20, "Like", json!(target));
    // A public audience by itself did not opt this post into federation.
    assert!(pair.deliver(&like).await.is_client_error());
    sqlx::query("INSERT INTO profile_post_publications(post_id,activitypub) VALUES($1,1)")
        .bind(post)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ap_publications(post,username,uid,activity,kind,created_at,updated_at)
        VALUES($1,'bob',$2,'11111111111111111111111111111111','Create',$3,$3)",
    )
    .bind(post)
    .bind(pair.uid)
    .bind(NOW)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(pair.deliver(&like).await, StatusCode::ACCEPTED);
    let mut undo = activity(21, "Undo", like);
    undo["object"]["object"] = json!(object(OUR, post + 1));
    assert!(pair.deliver(&undo).await.is_client_error());
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_reactions").await, 1);
    undo["object"]["object"] = json!(target);
    assert_eq!(pair.deliver(&undo).await, StatusCode::ACCEPTED);
    let mut reply = create();
    reply["object"]["inReplyTo"] = json!(target);
    reply["object"]["cc"] = json!([local_actor()]);
    assert_eq!(pair.deliver(&reply).await, StatusCode::ACCEPTED);
    let recorded: String = sqlx::query_scalar("SELECT reply_to FROM ap_posts WHERE id=$1")
        .bind(NOTE)
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(recorded, target);
    sqlx::query("UPDATE profile_posts SET audience='private' WHERE id=$1")
        .bind(post)
        .execute(db)
        .await
        .unwrap();
    assert!(
        pair.deliver(&activity(22, "Announce", json!(target)))
            .await
            .is_client_error()
    );
    assert_eq!(pair.number("SELECT COUNT(*) FROM ap_reactions").await, 0);
    pair.close().await;
}
