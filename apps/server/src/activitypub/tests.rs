use super::*;
use crate::{
    api::test_util::{done, temp_state},
    instance::Instance,
};
use axum::{body::Body, http::Request};
use tower::ServiceExt;

#[test]
fn account_paths_are_independent_of_a_clients_request_url() {
    let base = "https://chat.example:8443";
    let id = actor(base, "r&d-z_name.ext ~");
    assert_eq!(
        id,
        "https://chat.example:8443/ap/users/r%26d-z_name.ext%20~"
    );
    assert_eq!(object(base, 119), "https://chat.example:8443/ap/posts/119");
    let a = fresh_id(base, "alice").unwrap();
    let b = fresh_id(base, "alice").unwrap();
    assert_ne!(a, b);
    assert!(a.starts_with("https://chat.example:8443/ap/users/alice/activities/"));
    assert_eq!(a.rsplit('/').next().unwrap().len(), 32);
}

#[tokio::test]
async fn a_disabled_site_cannot_resolve_or_accept_an_actor() {
    let (state, path) = temp_state("activitypub_closed").await;
    let state = state.with_instance(Instance::ephemeral_at("https://chat.example"));
    db::NewUser::plain("alice").add(&state.db).await;
    sqlx::query("INSERT INTO settings(key,value) VALUES('activitypub','0') ON CONFLICT(key) DO UPDATE SET value='0'")
        .execute(&state.db).await.unwrap();
    assert!(account(&state, "alice").await.is_err());
    let public = routes().with_state(state.clone());
    for path in [
        "/.well-known/webfinger?resource=acct%3Aalice%40chat.example",
        "/ap/users/alice",
        "/ap/users/alice/outbox",
        "/ap/users/alice/followers",
        "/ap/posts/1",
    ] {
        let request = Request::builder()
            .uri(path)
            .header("host", "chat.example")
            .header("accept", "*/*")
            .body(Body::empty())
            .unwrap();
        let reply = public.clone().oneshot(request).await.unwrap();
        assert_eq!(reply.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let request = Request::builder()
        .method(Method::POST)
        .uri("/ap/users/alice/inbox")
        .header("host", "chat.example")
        .header("content-type", "application/activity+json")
        .body(Body::from("{}"))
        .unwrap();
    assert!(
        public
            .oneshot(request)
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    done(state, path).await;
}

#[tokio::test]
async fn account_removal_and_retention_keep_other_users_timelines() {
    let (state, path) = temp_state("activitypub_cleanup").await;
    for name in ["alice", "bob"] {
        db::NewUser::plain(name).add(&state.db).await;
    }
    let old = state.clock.unix() - 40 * 86400;
    for id in ["kept", "expired"] {
        sqlx::query(
            "INSERT INTO ap_posts(id,actor,body,url,published_at,updated_at)
                    VALUES($1,'peer','hello',$1,$2,$2)",
        )
        .bind(id)
        .bind(old)
        .execute(&state.db)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO ap_feed(local_uid,post,actor,activity,kind,received_at)
       SELECT uid,'kept','peer','delivery','Create',$1 FROM users WHERE username IN ('alice','bob')")
       .bind(old).execute(&state.db).await.unwrap();
    sqlx::query(
        "INSERT INTO ap_received(local_uid,activity,actor,received_at)
       SELECT uid,'delivery','peer',$1 FROM users WHERE username IN ('alice','bob')",
    )
    .bind(old)
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ap_publications(post,username,uid,activity,kind,created_at,updated_at)
       SELECT 8,'bob',uid,'retired','Delete',$1,$1 FROM users WHERE username='bob'",
    )
    .bind(old)
    .execute(&state.db)
    .await
    .unwrap();
    let mut tx = db::begin_write(&state.db).await.unwrap();
    forget(&mut tx, "alice").await.unwrap();
    tx.commit().await.unwrap();
    sweep(&state).await.unwrap();
    let left: Vec<(String, String)> = sqlx::query_as(
        "SELECT u.username,p.id FROM ap_posts p
       LEFT JOIN ap_feed f ON f.post=p.id LEFT JOIN users u ON u.uid=f.local_uid",
    )
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(left, vec![("bob".into(), "kept".into())]);
    let count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM ap_received)+(SELECT COUNT(*) FROM ap_publications)",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(count, 0);
    done(state, path).await;
}
