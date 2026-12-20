//! Session-backed HTTP calls shared by token and application management tests.
use std::net::SocketAddr;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::Request,
};
use serde_json::{Value, json};
use tower_service::Service;

use crate::{
    config::Roles,
    server::client_ip::{ClientIp, ProxyTrust},
    state::AppState,
};
use axum::http::{StatusCode, header};

pub(crate) fn app(state: &AppState) -> Router {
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

pub(crate) async fn call(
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
    if code.is_success()
        && method != "DELETE"
        && (path.starts_with("/me/tokens")
            || (path.starts_with("/applications")
                && !path.ends_with("/public")
                && !path.ends_with("/icon")))
    {
        assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");
    }
    let bytes = to_bytes(answer.into_body(), 1024 * 1024).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (code, body)
}

pub(crate) async fn ok_body(
    app: &Router,
    method: &str,
    path: &str,
    bearer: &str,
    data: Value,
) -> Value {
    let (status, body) = call(app, method, path, bearer, data).await;
    assert_eq!(status, StatusCode::OK, "{method} {path} {}", body["error"]);
    body
}

pub(crate) async fn register(app: &Router, name: &str) -> String {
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
