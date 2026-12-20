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

pub(crate) async fn enable_codes(
    state: &AppState,
    name: &str,
    token: String,
) -> (String, Vec<String>) {
    use crate::api::{reauth::Session, two_factor};
    use rchat_identity::totp;
    let db = &state.db;
    let password = "a long enough password";
    let hash = crate::api::auth::hash_password(password).await.unwrap();
    sqlx::query("UPDATE users SET password_hash=$1 WHERE username=$2")
        .bind(hash)
        .bind(name)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(crate::api::seal::COPIES).bind(env!("CARGO_PKG_VERSION"))
            .execute(db).await.unwrap();
    let session = Session {
        user: crate::db::get_user(db, name).await.unwrap().unwrap(),
        token,
        created_at: state.clock.unix(),
    };
    let reauth = serde_json::from_value(json!({"password":password})).unwrap();
    let t = state.clock.unix() - 60;
    let setup = two_factor::begin_at(state, &session, reauth, t)
        .await
        .expect("begin");
    let key = totp::Secret::from_base32(&setup.key.replace(' ', "")).unwrap();
    let code = totp::totp(key.bytes(), t, totp::DIGITS, totp::Algo::Sha1).unwrap();
    let codes = two_factor::confirm_at(
        state,
        &session,
        two_factor::TotpConfirm {
            enrolment: setup.enrolment,
            code,
            sign_out_others: Some(false),
        },
        t,
    )
    .await
    .expect("confirm");
    (setup.key, codes.recovery_codes)
}
