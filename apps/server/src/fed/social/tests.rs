use super::*;
use crate::{
    api::test_util::{
        done,
        identity::{app, call, ok_body},
        temp_state,
    },
    db::{NewUser, secret_key},
    fed::tests::introduce,
    instance::Instance,
};
use axum::{
    body::{Body, to_bytes},
    http::Request as HttpRequest,
};
use rchat_fed::call::{Call, Signer, sign_call};
use serde_json::{Value, json};
use tower::ServiceExt;

const HOME: &str = "https://home.example";
const PEER: &str = "https://elsewhere.example";

fn page() -> Request {
    Request {
        reader: "bob".into(),
        username: "alice".into(),
        limit: 1,
        ..Default::default()
    }
}

#[test]
fn reject_foreign_names_inverted_pages_and_wrong_account_responses() {
    assert_eq!(Service::of_method(METHOD), Some(Service::Profiles));
    assert!(target("elsewhere.example:8443", "Alice").is_ok());
    assert!(target("elsewhere.example/path", "alice").is_err());
    assert!(target("elsewhere.example", "alice@local.example").is_err());
    let mut request = page();
    request.reader = "bob@forged.example".into();
    assert!(!valid(&request));
    let mut request = page();
    request.limit = PAGE + 1;
    assert!(!valid(&request));
    request.limit = 2;
    request.before = 10;
    let post = pb::PublicProfilePost {
        id: 9,
        created_at: 10,
        body: "current".into(),
        ..Default::default()
    };
    let mut reply = Reply {
        username: "alice".into(),
        account: "1".repeat(32),
        posts: vec![post.clone()],
        next_before: post.id,
        ..Default::default()
    };
    assert!(matches_request(&request, &reply));
    reply.username = "eve".into();
    assert!(!matches_request(&request, &reply));
    reply.username = "alice".into();
    reply.posts.push(post);
    assert!(!matches_request(&request, &reply));
    reply.posts[1].id = 8;
    assert!(!matches_request(&request, &reply));
    reply.next_before = 8;
    assert!(matches_request(&request, &reply));
    reply.posts[0].content_warning = "x".repeat(201);
    assert!(!matches_request(&request, &reply));
}

async fn send(state: &AppState, signer: &Signer, request: &Request) -> Response {
    let body = request.encode_to_vec();
    let signed = sign_call(
        signer,
        &Call {
            aud: PEER,
            method: METHOD,
            body: &body,
            now: state.clock.unix(),
            jti: rchat_crypto::random::array().unwrap(),
            stamp: &[],
        },
    );
    protocol_routes()
        .with_state(state.clone())
        .oneshot(
            HttpRequest::post(format!("/fed{METHOD}"))
                .header(header::AUTHORIZATION, signed.authorization)
                .header(header::CONTENT_TYPE, "application/proto")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn read_page(state: &AppState, signer: &Signer, request: &Request) -> Reply {
    let response = send(state, signer, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    Reply::decode(to_bytes(response.into_body(), REPLY_BYTES).await.unwrap()).unwrap()
}

async fn setting(state: &AppState, key: &str, value: &str) {
    sqlx::query("UPDATE settings SET value=$1 WHERE key=$2")
        .bind(value)
        .bind(key)
        .execute(&state.db)
        .await
        .unwrap();
    Settings::forget(&state.db);
}

async fn account(state: &AppState, name: &str) {
    NewUser::plain(name).hash("x").add(&state.db).await;
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,$2,$3)")
        .bind(secret_key(name))
        .bind(name)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn signed_pages_require_current_visibility_and_original_publication_consent() {
    let (home, a) = temp_state("social_reader").await;
    let (peer, b) = temp_state("social_author").await;
    let home = home.with_instance(Instance::ephemeral_at(HOME));
    let peer = peer.with_instance(Instance::ephemeral_at(PEER));
    let signer = introduce(&home, &peer).await;
    let api = app(&peer);
    account(&peer, "alice").await;
    setting(&peer, "profile_visibility", "everyone").await;
    setting(&peer, "profile_choices", "any").await;
    setting(&peer, "guests_enabled", "1").await;
    sqlx::query("INSERT INTO privacy(username,profile_remote) VALUES ('alice','everyone')")
        .execute(&peer.db)
        .await
        .unwrap();
    let unsigned = protocol_routes()
        .with_state(peer.clone())
        .oneshot(
            HttpRequest::post(format!("/fed{METHOD}"))
                .header(header::CONTENT_TYPE, "application/proto")
                .body(Body::from(page().encode_to_vec()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!unsigned.status().is_success());
    let old = ok_body(
        &api,
        "POST",
        "/me/posts",
        "alice",
        json!({"body":"old","audience":"public"}),
    )
    .await;
    let old_path = format!("/me/posts/{}", old["id"]);
    assert!(
        !call(&api, "PATCH", &old_path, "alice", json!({"remote":true}))
            .await
            .0
            .is_success()
    );
    assert_eq!(read_page(&peer, &signer, &page()).await, Reply::default());
    for (body, audience, share) in [
        ("first", "public", true),
        ("private", "private", false),
        ("unshared", "public", false),
        ("latest", "public", true),
    ] {
        ok_body(
            &api,
            "POST",
            "/me/posts",
            "alice",
            json!({
                "body":body, "audience":audience, "remote":share,
                "sensitive":body=="latest", "content_warning":if body=="latest" {"Spoilers"} else {""}
            }),
        )
        .await;
    }
    let first = read_page(&peer, &signer, &page()).await;
    assert_eq!(first.posts.len(), 1);
    assert_eq!(first.posts[0].body, "latest");
    assert!(first.posts[0].sensitive);
    assert_eq!(first.posts[0].content_warning, "Spoilers");
    assert_eq!(first.next_before, first.posts[0].id);
    let older = read_page(
        &peer,
        &signer,
        &Request {
            before: first.next_before,
            ..page()
        },
    )
    .await;
    assert_eq!(older.account, first.account);
    assert_eq!(older.posts[0].body, "first");
    assert_eq!(older.next_before, 0);
    sqlx::query("UPDATE privacy SET profile_remote='known' WHERE username='alice'")
        .execute(&peer.db)
        .await
        .unwrap();
    assert_eq!(read_page(&peer, &signer, &page()).await, Reply::default());
    sqlx::query(
        "INSERT INTO fed_known_hosts(username,host,since) VALUES('alice','home.example',1)",
    )
    .execute(&peer.db)
    .await
    .unwrap();
    assert_eq!(read_page(&peer, &signer, &page()).await, first);
    let follow = Request {
        follow: true,
        ..page()
    };
    assert!(read_page(&peer, &signer, &follow).await.can_follow);
    setting(&peer, "post_follows", "0").await;
    assert_eq!(read_page(&peer, &signer, &follow).await, Reply::default());
    assert!(!read_page(&peer, &signer, &page()).await.can_follow);
    setting(&peer, "post_follows", "1").await;
    for sql in [
        "UPDATE privacy SET profile_remote='nobody' WHERE username='alice'",
        "UPDATE privacy SET profile_remote='everyone',profile='friends' WHERE username='alice'",
    ] {
        sqlx::query(sql).execute(&peer.db).await.unwrap();
        assert_eq!(read_page(&peer, &signer, &page()).await, Reply::default());
    }
    sqlx::query("UPDATE privacy SET profile='everyone' WHERE username='alice'")
        .execute(&peer.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO letter_blocks(username,pattern,created_at) VALUES('alice','bob@home.example',1)").execute(&peer.db).await.unwrap();
    assert_eq!(read_page(&peer, &signer, &page()).await, Reply::default());
    let other = Request {
        reader: "carol".into(),
        ..page()
    };
    assert_eq!(read_page(&peer, &signer, &other).await, first);
    ok_body(
        &api,
        "PATCH",
        &format!("/me/posts/{}", first.next_before),
        "alice",
        json!({"remote":false}),
    )
    .await;
    assert_eq!(
        read_page(&peer, &signer, &other).await.posts[0].body,
        "first"
    );
    for control in [
        "guests_enabled",
        "guest_posts",
        "public_posts",
        "profile_posts",
    ] {
        setting(&peer, control, "0").await;
        assert_eq!(read_page(&peer, &signer, &other).await, Reply::default());
        setting(&peer, control, "1").await;
    }
    setting(&peer, "fed_profiles", "0").await;
    assert!(!send(&peer, &signer, &other).await.status().is_success());
    done(home, a).await;
    done(peer, b).await;
}

#[tokio::test]
async fn own_subscriptions_can_be_removed_with_federation_disabled() {
    let (state, path) = temp_state("remote_unfollow").await;
    account(&state, "bob").await;
    account(&state, "carol").await;
    sqlx::query(
        "INSERT INTO profile_remote_follows(follower,follower_uid,host,username,instance_id,account)
         SELECT username,uid,'elsewhere.example','alice','other','pin' FROM users WHERE username='bob'",
    ).execute(&state.db).await.unwrap();
    setting(&state, "fed", "0").await;
    let api = app(&state);
    let list = "/profile-posts/remote/following";
    let path_to_follow = "/profile-posts/remote/elsewhere.example/alice/follow";
    assert_eq!(
        ok_body(&api, "GET", list, "carol", Value::Null).await["accounts"],
        json!([])
    );
    ok_body(&api, "DELETE", path_to_follow, "carol", Value::Null).await;
    assert_eq!(
        ok_body(&api, "GET", list, "bob", Value::Null).await["accounts"],
        json!([{"host":"elsewhere.example","username":"alice"}])
    );
    for _ in 0..2 {
        ok_body(&api, "DELETE", path_to_follow, "bob", Value::Null).await;
    }
    assert_eq!(
        ok_body(&api, "GET", list, "bob", Value::Null).await["accounts"],
        json!([])
    );
    done(state, path).await;
}
