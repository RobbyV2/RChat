use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::Request,
};
use serde_json::{Value, json};
use tower_service::Service;

use super::*;
use crate::{
    api::test_util::each_db,
    config::Roles,
    server::client_ip::{ClientIp, ProxyTrust},
};

const NOW: i64 = 1_800_000_000;
const LIST: &str = "/me/tokens";

#[test]
fn configured_expiries_and_presets() {
    for days in [1, 7, 30, 90, 365] {
        assert_eq!(
            expiration(NOW, Some(days), None, false).unwrap(),
            Some(NOW + 86400 * days)
        );
    }
    assert_eq!(expiration(NOW, None, None, true).unwrap(), None);
    assert_eq!(
        expiration(NOW, None, Some(NOW + 1), false).unwrap(),
        Some(NOW + 1)
    );
    assert!(expiration(NOW, None, Some(NOW), false).is_err());
    assert!(expiration(NOW, Some(30), None, true).is_err());
    assert!(expiration(NOW, Some(2), None, false).is_err());
    let read = permissions(TokenLevel::Read, None).unwrap();
    let write = permissions(TokenLevel::Write, None).unwrap();
    assert!(read.iter().all(|scope| write.contains(scope)));
    assert!(read.iter().any(|s| s == "messages.read"));
    assert!(!read.iter().any(|s| s == "messages.send"));
    assert!(write.iter().any(|s| s == "messages.send"));
    for scope in [
        "admin",
        "openid",
        "offline_access",
        "encrypted.read",
        "unknown",
    ] {
        assert!(permissions(TokenLevel::Write, Some(vec![scope.to_owned()])).is_err());
    }
    assert!(name_of("  ").is_err());
    assert!(name_of("h\u{202e}idden").is_err());
}

fn app(state: &AppState) -> Router {
    let routes = crate::api::routes(
        state.clone(),
        &Roles::ALL,
        ClientIp(ProxyTrust::default()),
        None,
    );
    Router::new()
        .nest("/api/v1", routes)
        .with_state(state.clone())
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    data: Value,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .extension(ConnectInfo(
            "203.0.113.51:8080".parse::<SocketAddr>().unwrap(),
        ));
    if !bearer.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let req = req
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(data.to_string()))
        .unwrap();
    let answer = app.clone().call(req).await.unwrap();
    let code = answer.status();
    if code.is_success() && method != "DELETE" && path.starts_with(LIST) {
        assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");
    }
    let bytes = to_bytes(answer.into_body(), 1024 * 1024).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (code, body)
}

async fn ok_body(app: &Router, method: &str, path: &str, bearer: &str, data: Value) -> Value {
    let (status, body) = call(app, method, path, bearer, data).await;
    assert_eq!(status, StatusCode::OK, "{method} {path} {}", body["error"]);
    body
}

async fn register(app: &Router, name: &str) -> String {
    ok_body(
        app,
        "POST",
        "/auth/register",
        "",
        json!({"username":name,"password":"pw","avatar_kind":"identicon"}),
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn session_creates_edits_rotates_and_revokes_own_tokens() {
    for (state, temp) in each_db("token_manager").await {
        let state = state.with_clock(crate::clock::Clock::fixed(NOW));
        let app = app(&state);
        let session = register(&app, "alice").await;
        let stranger = register(&app, "charles").await;
        let reauth = json!({"password":"pw"});
        let issued = ok_body(
            &app,
            "POST",
            LIST,
            &session,
            json!({"name":"Script","scopes":["account"],"servers":[],"never":true,"reauth":reauth}),
        )
        .await;
        let secret = issued["secret"].as_str().unwrap();
        assert!(secret.starts_with("rcp_"));
        assert!(issued["token"]["expires_at"].is_null());
        let id = issued["token"]["id"].as_i64().unwrap();
        let handle = format!("{LIST}/{id}");
        let path = format!("{handle}/rotate");
        let raw: String = sqlx::query_scalar("SELECT key FROM grant_tokens WHERE grant_id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(raw, secret_key(secret));
        assert_ne!(raw, secret);
        assert_eq!(
            ok_body(&app, "GET", "/me", secret, Value::Null).await["username"],
            "alice"
        );
        let list = ok_body(&app, "GET", LIST, &session, Value::Null).await;
        assert!(!list.to_string().contains(secret));
        assert_eq!(list[0]["last_used_at"], NOW);
        assert_eq!(list[0]["last_address"], "203.0.113.51");
        let others = ok_body(&app, "GET", LIST, &stranger, Value::Null).await;
        assert_eq!(others, json!([]));
        assert_eq!(
            call(&app, "DELETE", &handle, &stranger, Value::Null)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        for (method, path) in [
            ("GET", LIST),
            ("DELETE", LIST),
            ("POST", LIST),
            ("GET", "/me/sessions"),
            ("GET", "/admin/overview"),
            ("POST", "/auth/logout"),
            ("PATCH", "/me"),
        ] {
            let (status, body) = call(&app, method, path, secret, json!({})).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
            assert_eq!(body["error"], "insufficient_scope");
        }
        state.clock.advance(5);
        let update=ok_body(&app,"PATCH",&handle,&session,json!({"name":"New name","level":"write","scopes":["friends"],"all_servers":true,"reauth":reauth})).await;
        assert_eq!(update["name"], "New name");
        assert!(update["servers"].is_null());
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
        ok_body(&app, "GET", "/friends", secret, Value::Null).await;
        state.clock.advance(5);
        let replacement = ok_body(&app, "POST", &path, &session, json!({"reauth":reauth})).await;
        let fresh = replacement["secret"].as_str().unwrap();
        assert_ne!(fresh, secret);
        assert_eq!(replacement["token"]["id"], id);
        assert_eq!(
            call(&app, "GET", "/friends", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        ok_body(&app, "GET", "/friends", fresh, Value::Null).await;
        ok_body(&app, "DELETE", &handle, &session, Value::Null).await;
        assert_eq!(
            call(&app, "GET", "/friends", fresh, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            ok_body(&app, "GET", LIST, &session, Value::Null).await,
            json!([])
        );
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn token_controls_step_up_expiry_and_limit() {
    for (state, temp) in each_db("token_limits").await {
        let state = state
            .with_clock(crate::clock::Clock::fixed(NOW))
            .with_limits(Arc::new(crate::limits::Limits {
                personal_tokens_per_account: 1,
                ..Default::default()
            }));
        let app = app(&state);
        let session = register(&app, "alice").await;
        let request = json!({"name":"Test","days":1,"reauth":{"password":"pw"}});
        let mut wrong = request.clone();
        wrong["reauth"] = json!({"password":"wrong"});
        assert!(
            !call(&app, "POST", LIST, &session, wrong)
                .await
                .0
                .is_success()
        );
        state.clock.advance(5);
        let token = ok_body(&app, "POST", LIST, &session, request.clone()).await;
        assert_eq!(token["token"]["expires_at"], state.clock.unix() + 86400);
        let secret = token["secret"].as_str().unwrap();
        state.clock.advance(5);
        let (status, body) = call(&app, "POST", LIST, &session, request.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["reason"]["kind"], "limit");
        state.clock.advance(86400);
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        let token = ok_body(&app, "POST", LIST, &session, request).await;
        let secret = token["secret"].as_str().unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('personal_tokens','0') ON CONFLICT(key) DO UPDATE SET value='0'").execute(&state.db).await.unwrap();
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        ok_body(&app, "DELETE", LIST, &session, Value::Null).await;
        assert_eq!(
            ok_body(&app, "GET", LIST, &session, Value::Null).await,
            json!([])
        );
        drop(app);
        temp.done(state).await;
    }
}
