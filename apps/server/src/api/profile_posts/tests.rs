use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower_service::Service;

use crate::api::admin::SiteAdmin;
use crate::api::seal::jobs::{self, Direction, Target};
use crate::api::test_util::identity::{app, call, ok_body};
use crate::api::test_util::{add_member, each_db, each_db_keyed, mem_user, test_grant};
use crate::api::{Settings, SettingsExt, seal};
use crate::db::{Db, NewUser, secret_key};
use crate::state::AppState;

mod feeds;
mod notices;
mod polls;
mod publications;
mod reactions;
mod replies;
mod tags;

const POSTS: &str = "/users/alice/posts";
const RSS: &str = "/users/alice/posts.rss";
const FOLLOW: &str = "/users/alice/follow";
const FEED: &str = "/me/following/posts";

async fn account(state: &AppState, name: &str, token: &str) {
    NewUser::plain(name).hash("x").add(&state.db).await;
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, $3)")
        .bind(secret_key(token))
        .bind(name)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .unwrap();
}

async fn setting(db: &Db, key: &str, value: &str) {
    sqlx::query("UPDATE settings SET value=$1 WHERE key=$2")
        .bind(value)
        .bind(key)
        .execute(db)
        .await
        .unwrap();
    Settings::forget(db);
}

async fn setup(state: &AppState) -> Router {
    setting(&state.db, "profile_visibility", "everyone").await;
    setting(&state.db, "profile_choices", "any").await;
    setting(&state.db, "guests_enabled", "1").await;
    for name in ["alice", "bob", "carol"] {
        account(state, name, name).await;
    }
    app(state)
}

async fn get(app: &Router, path: &str, token: &str) -> Value {
    ok_body(app, "GET", path, token, Value::Null).await
}

async fn post(app: &Router, token: &str, text: &str, audience: &str) -> i64 {
    let created = ok_body(
        app,
        "POST",
        "/me/posts",
        token,
        json!({"body": text, "audience": audience}),
    )
    .await;
    assert_eq!(created["author"]["username"], token);
    assert_eq!(created["edited_at"], Value::Null);
    created["id"].as_i64().unwrap()
}

async fn hidden(app: &Router, path: &str, token: &str) {
    let denied = call(app, "GET", path, token, Value::Null).await;
    assert_eq!(
        denied,
        (StatusCode::NOT_FOUND, json!({"error":"Not found"})),
        "{path}"
    );
}

fn ids(result: &Value) -> Vec<i64> {
    result["posts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn audiences_apply_before_pagination_and_on_permalinks() {
    for (state, temp) in each_db("profile_posts_visibility").await {
        let app = setup(&state).await;
        let first = ok_body(
            &app,
            "POST",
            "/me/posts",
            "alice",
            json!({"body":"  first  "}),
        )
        .await;
        assert_eq!(first["body"], "first");
        assert_eq!(first["audience"], "profile");
        let first = first["id"].as_i64().unwrap();
        let public = post(&app, "alice", "hello", "public").await;
        let private = post(&app, "alice", "mine", "private").await;
        assert_eq!(
            ids(&get(&app, POSTS, "alice").await),
            [private, public, first]
        );
        assert_eq!(ids(&get(&app, POSTS, "bob").await), [public, first]);
        assert_eq!(ids(&get(&app, POSTS, "").await), [public]);
        let page = get(&app, "/users/Alice/posts?limit=1", "bob").await;
        assert_eq!(ids(&page), [public]);
        assert_eq!(page["next_before"], public);
        let page = get(&app, &format!("{POSTS}?limit=1&before={public}"), "bob").await;
        assert_eq!(ids(&page), [first]);
        assert_eq!(page["next_before"], Value::Null);
        hidden(&app, &format!("{POSTS}/{private}"), "bob").await;
        hidden(&app, &format!("{POSTS}/{first}"), "").await;
        hidden(&app, &format!("/users/bob/posts/{public}"), "bob").await;
        let link = format!("{POSTS}/{public}");
        let original = get(&app, &link, "").await;
        let own = format!("/me/posts/{public}");
        for method in ["PATCH", "DELETE"] {
            assert_eq!(
                call(&app, method, &own, "bob", json!({"body":"wrong author"}))
                    .await
                    .0,
                StatusCode::NOT_FOUND
            );
        }
        let changed = ok_body(&app, "PATCH", &own, "alice", json!({"body":"changed"})).await;
        assert_eq!(changed["id"], public);
        assert_eq!(changed["created_at"], original["created_at"]);
        assert!(changed["edited_at"].is_i64());
        assert_eq!(get(&app, &link, "").await, changed);
        ok_body(&app, "PATCH", &own, "alice", json!({"audience":"private"})).await;
        hidden(&app, &link, "").await;
        hidden(&app, &link, "bob").await;
        assert_eq!(get(&app, &link, "alice").await["body"], "changed");
        assert_eq!(
            ids(&get(&app, POSTS, "alice").await),
            [private, public, first]
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn follows_are_per_account_and_never_grant_visibility() {
    for (state, temp) in each_db("profile_posts_following").await {
        let app = setup(&state).await;
        let db = &state.db;
        let a = post(&app, "alice", "a", "public").await;
        let b = post(&app, "bob", "b", "profile").await;
        post(&app, "bob", "hidden", "private").await;
        let link = format!("{POSTS}/{a}");
        assert_eq!(
            call(&app, "PUT", FOLLOW, "alice", Value::Null).await.0,
            StatusCode::BAD_REQUEST
        );
        for path in [FOLLOW, FOLLOW, "/users/bob/follow"] {
            ok_body(&app, "PUT", path, "carol", Value::Null).await;
        }
        assert_eq!(get(&app, POSTS, "carol").await["following"], true);
        assert_eq!(get(&app, POSTS, "bob").await["following"], false);
        assert!(ids(&get(&app, FEED, "bob").await).is_empty());
        let page = get(&app, &format!("{FEED}?limit=1"), "carol").await;
        assert_eq!(ids(&page), [b]);
        assert_eq!(page["next_before"], b);
        assert_eq!(
            ids(&get(&app, &format!("{FEED}?before={b}"), "carol").await),
            [a]
        );
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('alice','friends')")
            .execute(db)
            .await
            .unwrap();
        hidden(&app, POSTS, "carol").await;
        hidden(&app, &link, "carol").await;
        assert_eq!(ids(&get(&app, FEED, "carol").await), [b]);
        // The same rule applies to the server context of a visible membership.
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        add_member(db, "rchat", "carol", 0, 0, 1).await;
        hidden(&app, &format!("{POSTS}?server=rchat"), "carol").await;
        hidden(&app, &format!("{link}?server=rchat"), "carol").await;
        sqlx::query("DELETE FROM privacy WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        for (blocker, blocked) in [("alice", "carol"), ("carol", "alice")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(db)
                .await
                .unwrap();
            for path in [POSTS, &link, RSS] {
                hidden(&app, path, "carol").await;
            }
            for method in ["PUT", "DELETE"] {
                assert_eq!(
                    call(&app, method, FOLLOW, "carol", Value::Null).await.0,
                    StatusCode::NOT_FOUND
                );
            }
            assert_eq!(ids(&get(&app, FEED, "carol").await), [b]);
            assert_eq!(get(&app, &link, "").await["body"], "a");
            sqlx::query("DELETE FROM blocks").execute(db).await.unwrap();
        }
        assert_eq!(ids(&get(&app, FEED, "carol").await), [b, a]);
        for _ in 0..2 {
            ok_body(&app, "DELETE", FOLLOW, "carol", Value::Null).await;
        }
        assert_eq!(get(&app, POSTS, "carol").await["following"], false);
        assert_eq!(ids(&get(&app, FEED, "carol").await), [b]);
        temp.done(state).await;
    }
}

async fn conditional_rss(app: &Router, status: StatusCode) -> String {
    let request = Request::builder()
        .uri(format!("/api/v1{RSS}"))
        .header(header::HOST, "localhost")
        .header(header::IF_NONE_MATCH, "*")
        .header(header::IF_MODIFIED_SINCE, "Thu, 31 Dec 2099 23:59:59 GMT")
        .extension(ConnectInfo(
            "203.0.113.51:8080".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().call(request).await.unwrap();
    assert_eq!(response.status(), status);
    if status == StatusCode::OK {
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/rss+xml; charset=utf-8"
        );
    }
    let body = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn guest_grants_open_the_profile_but_cannot_make_it_public_rss() {
    for (state, temp) in each_db("profile_posts_grants").await {
        let app = setup(&state).await;
        let db = &state.db;
        setting(db, "profile_visibility", "shared").await;
        let public = post(&app, "alice", "for guests", "public").await;
        let signed_in = post(&app, "alice", "only signed in", "profile").await;
        sqlx::query("INSERT INTO servers(name,display_name,creator,password_hash,created_at) VALUES('vault','Vault','alice','hash',0)")
            .execute(db).await.unwrap();
        add_member(db, "vault", "alice", 1, 0, 1).await;
        let grant = test_grant("posts");
        sqlx::query(r#"INSERT INTO guest_grants("grant",server,created_at,last_used_at) VALUES($1,'vault',0,4000000000)"#)
            .bind(secret_key(&grant)).execute(db).await.unwrap();
        hidden(&app, POSTS, "").await;
        for (path, expected) in [
            (POSTS.to_owned(), StatusCode::OK),
            (format!("{POSTS}/{public}"), StatusCode::OK),
            (format!("{POSTS}/{signed_in}"), StatusCode::NOT_FOUND),
            (format!("{RSS}?server=vault"), StatusCode::NOT_FOUND),
        ] {
            let request = Request::builder()
                .uri(format!("/api/v1{path}"))
                .header("x-guest-grant", grant.as_str())
                .extension(ConnectInfo(
                    "203.0.113.51:8080".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().call(request).await.unwrap();
            assert_eq!(response.status(), expected, "{path}");
            let bytes = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(!text.contains("only signed in"));
            assert_eq!(text.contains("for guests"), expected.is_success());
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn rss_requires_unassisted_guest_access_and_tracks_edits_and_deletion() {
    for (state, temp) in each_db("profile_posts_rss").await {
        let app = setup(&state).await;
        let db = &state.db;
        let id = post(&app, "alice", "a & <img src='x'>", "public").await;
        post(&app, "alice", "only signed in", "profile").await;
        post(&app, "alice", "only me", "private").await;
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        let original = conditional_rss(&app, StatusCode::OK).await;
        assert_eq!(original.matches("<item>").count(), 1);
        assert!(original.contains(&format!("/users/alice/posts/{id}/</link>")));
        assert!(original.contains("a &amp;amp; &amp;lt;img"));
        assert!(!original.contains("<img"));
        assert!(!original.contains("only"));
        assert_eq!(
            get(&app, RSS, "alice").await.as_str(),
            Some(original.as_str())
        );
        let guid = format!("rchat:{}:post:{id}", state.instance.id);
        assert!(original.contains(&guid));
        let own = format!("/me/posts/{id}");
        ok_body(&app, "PATCH", &own, "alice", json!({"body":"new text"})).await;
        let changed = conditional_rss(&app, StatusCode::OK).await;
        assert!(changed.contains(&guid) && changed.contains("new text"));
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('alice','friends')")
            .execute(db)
            .await
            .unwrap();
        conditional_rss(&app, StatusCode::NOT_FOUND).await;
        hidden(&app, RSS, "alice").await;
        sqlx::query("DELETE FROM privacy WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        setting(db, "guests_enabled", "0").await;
        conditional_rss(&app, StatusCode::UNAUTHORIZED).await;
        assert_eq!(
            call(&app, "GET", RSS, "alice", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        setting(db, "guests_enabled", "1").await;
        ok_body(&app, "PATCH", &own, "alice", json!({"audience":"profile"})).await;
        assert!(!conditional_rss(&app, StatusCode::OK).await.contains(&guid));
        ok_body(&app, "PATCH", &own, "alice", json!({"audience":"public"})).await;
        assert!(conditional_rss(&app, StatusCode::OK).await.contains(&guid));
        ok_body(&app, "DELETE", &own, "alice", Value::Null).await;
        hidden(&app, &format!("{POSTS}/{id}"), "alice").await;
        assert!(!ids(&get(&app, FEED, "bob").await).contains(&id));
        assert!(!ids(&get(&app, POSTS, "alice").await).contains(&id));
        assert!(!conditional_rss(&app, StatusCode::OK).await.contains(&guid));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn live_account_policy_ownership_and_input_are_checked_on_writes() {
    for (state, temp) in each_db("profile_posts_writes").await {
        let app = setup(&state).await;
        for (method, path) in [
            ("POST", "/me/posts"),
            ("PATCH", "/me/posts/1"),
            ("DELETE", "/me/posts/1"),
            ("PUT", FOLLOW),
            ("DELETE", FOLLOW),
            ("GET", FEED),
        ] {
            assert_eq!(
                call(&app, method, path, "", json!({"body":"guest"}))
                    .await
                    .0,
                StatusCode::UNAUTHORIZED
            );
        }
        for body in [
            " \t ".into(),
            "x\u{0}y".into(),
            "x\u{fffe}y".into(),
            "x\u{ffff}y".into(),
            "🌈".repeat(501),
        ] {
            assert_eq!(
                call(&app, "POST", "/me/posts", "alice", json!({"body":body}))
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        for input in [
            json!({"author":"bob", "body":"forged"}),
            json!({"body":"unknown", "audience":"everyone"}),
            json!({"body":"file", "media_id":"another conversation"}),
        ] {
            assert_eq!(
                call(&app, "POST", "/me/posts", "alice", input).await.0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let id = post(&app, "alice", &"🌈".repeat(500), "public").await;
        let own = format!("/me/posts/{id}");
        for input in [
            json!({}),
            json!({"body":" "}),
            json!({"body":"a".repeat(501)}),
        ] {
            assert_eq!(
                call(&app, "PATCH", &own, "alice", input).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'profile_edits','false',1 FROM users WHERE username='alice'")
            .execute(&state.db).await.unwrap();
        for (method, path) in [
            ("POST", "/me/posts"),
            ("PATCH", own.as_str()),
            ("DELETE", own.as_str()),
        ] {
            assert_eq!(
                call(&app, method, path, "alice", json!({"body":"denied"}))
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            get(&app, &format!("{POSTS}/{id}"), "alice").await["body"],
            "🌈".repeat(500)
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn recycled_names_inherit_neither_posts_nor_follows() {
    for (state, temp) in each_db("profile_posts_reuse").await {
        let app = setup(&state).await;
        let db = &state.db;
        let old = crate::db::get_user(db, "alice").await.unwrap().unwrap();
        let id = post(&app, "alice", "old author", "public").await;
        post(&app, "bob", "old subscription", "public").await;
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        ok_body(&app, "PUT", "/users/bob/follow", "alice", Value::Null).await;
        sqlx::query("DELETE FROM tokens WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE users SET password_hash='!purging' WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        hidden(&app, POSTS, "bob").await;
        assert!(ids(&get(&app, FEED, "bob").await).is_empty());
        sqlx::query("DELETE FROM users WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        account(&state, "alice", "new-alice").await;
        assert!(ids(&get(&app, POSTS, "new-alice").await).is_empty());
        assert!(ids(&get(&app, FEED, "new-alice").await).is_empty());
        assert_eq!(get(&app, POSTS, "bob").await["following"], false);
        hidden(&app, &format!("{POSTS}/{id}"), "new-alice").await;
        let fresh = ok_body(
            &app,
            "POST",
            "/me/posts",
            "new-alice",
            json!({"body":"fresh"}),
        )
        .await;
        let new_id = fresh["id"].as_i64().unwrap();
        assert!(new_id > id);
        assert!(super::store::delete(db, &old, new_id).await.is_err());
        assert!(ids(&get(&app, FEED, "bob").await).is_empty());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM profile_follows")
                .fetch_one(db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM profile_posts")
                .fetch_one(db)
                .await
                .unwrap(),
            2
        );
        temp.done(state).await;
    }
}

async fn site_job(state: &AppState, direction: Direction) {
    let job = jobs::begin(state, &Target::All, direction, None)
        .await
        .unwrap();
    assert!(jobs::run_job(state, job.id).await);
    let status: String = sqlx::query_scalar("SELECT state FROM seal_jobs WHERE id=$1")
        .bind(job.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(status, "done");
}

#[tokio::test]
async fn site_seal_and_unseal_preserve_post_text_and_audiences() {
    for (state, temp) in each_db_keyed("profile_posts_sealed").await {
        let app = setup(&state).await;
        let private = post(&app, "alice", "before sealing", "private").await;
        seal::require_site(&state, SiteAdmin::of(mem_user("root", true)).unwrap(), true)
            .await
            .unwrap();
        site_job(&state, Direction::Seal).await;
        let id = post(&app, "alice", "original", "public").await;
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        assert_eq!(
            get(&app, POSTS, "bob").await["posts"][0]["body"],
            "original"
        );
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{id}"),
            "alice",
            json!({"body":"updated"}),
        )
        .await;
        let (plain, sealed): (Option<String>, Option<Vec<u8>>) =
            sqlx::query_as("SELECT body,body_sealed FROM profile_posts WHERE id=$1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert!(plain.is_none() && sealed.is_some());
        assert_eq!(get(&app, FEED, "bob").await["posts"][0]["body"], "updated");
        assert_eq!(
            get(&app, &format!("{POSTS}/{id}"), "").await["body"],
            "updated"
        );
        assert!(
            conditional_rss(&app, StatusCode::OK)
                .await
                .contains("updated")
        );
        assert_eq!(
            jobs::still_sealed(&state.db, &Target::All).await.unwrap(),
            2
        );
        let own = get(&app, POSTS, "alice").await;
        assert_eq!(ids(&own), [id, private]);
        let public = conditional_rss(&app, StatusCode::OK).await;
        assert!(!public.contains("before sealing"));

        seal::require_site(
            &state,
            SiteAdmin::of(mem_user("root", true)).unwrap(),
            false,
        )
        .await
        .unwrap();
        site_job(&state, Direction::Unseal).await;
        assert_eq!(
            jobs::still_sealed(&state.db, &Target::All).await.unwrap(),
            0
        );
        let restored: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id,body FROM profile_posts WHERE body_sealed IS NULL ORDER BY id",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(
            restored,
            [
                (private, "before sealing".to_owned()),
                (id, "updated".to_owned())
            ]
        );
        assert_eq!(get(&app, POSTS, "alice").await, own);
        assert_eq!(ids(&get(&app, FEED, "bob").await), [id]);
        assert_eq!(ids(&get(&app, POSTS, "").await), [id]);
        hidden(&app, &format!("{POSTS}/{private}"), "bob").await;
        assert_eq!(conditional_rss(&app, StatusCode::OK).await, public);
        temp.done(state).await;
    }
}
