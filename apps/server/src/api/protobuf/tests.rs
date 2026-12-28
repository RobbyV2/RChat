use super::*;
use axum::{Json, Router, body::Bytes, middleware::from_fn, routing::post};
use rchat_fed::pb::api::ACCEPT;
use serde_json::{Value, json};
use tower_service::Service;

const BODY: &[u8] = br#"{"scope":"c2","last_read":7}"#;

fn post_to(path: &str, mime: &str, accept: &str, data: impl Into<Body>) -> Request {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT, accept)
        .header(header::AUTHORIZATION, "Bearer abc")
        .body(data.into())
        .unwrap()
}

async fn checked(req: Request, next: Next) -> Response {
    assert_eq!(req.headers()[header::AUTHORIZATION], "Bearer abc");
    assert_eq!(req.headers()[header::CONTENT_TYPE], JSON);
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, 128).await.unwrap();
    if let Some(length) = parts.headers.get(header::CONTENT_LENGTH) {
        assert_eq!(length, &bytes.len().to_string());
    }
    assert_eq!(&bytes[..], BODY);
    next.run(Request::from_parts(parts, Body::from(bytes)))
        .await
}

fn app() -> Router {
    let api = Router::new()
        .route(
            "/read",
            post(|Json(data): Json<Value>| async move {
                (
                    [("x-next-cursor", "page"), ("x-trust-remaining", "10")],
                    Json(data),
                )
            })
            .layer(from_fn(checked)),
        )
        .route(
            "/auth/login",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("x-trust-required", "signin"), ("retry-after", "9")],
                    Json(json!({"error":"slow down"})),
                )
            }),
        )
        .route(
            "/webhooks/{id}/{token}",
            post(|body: Bytes| async move { ([(header::CONTENT_TYPE, JSON)], body) }),
        )
        .route("/media", post(|body: Bytes| async move { body }))
        .layer(from_fn(negotiate));
    Router::new().nest("/api/v1", api)
}

#[tokio::test]
async fn negotiate_each_direction_independently_before_checks_and_after_extraction() {
    let wire = encode(BODY, MAX_BYTES).unwrap();
    for (mime, input) in [(JSON, BODY), (MEDIA_TYPE, &wire[..])] {
        for (accept, want) in [
            (ACCEPT, MEDIA_TYPE),
            ("*/*", JSON),
            ("application/vnd.rchat.v1+protobuf;q=0", JSON),
            (
                "application/json, application/vnd.rchat.v1+protobuf;q=0.5",
                JSON,
            ),
        ] {
            let mut req = post_to("/api/v1/read", mime, accept, input.to_vec());
            req.headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(input.len()));
            let res = app().call(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let (parts, body) = res.into_parts();
            assert_eq!(parts.headers[header::VARY], "Accept");
            assert_eq!(parts.headers[header::CONTENT_TYPE], want);
            assert_eq!(parts.headers["x-next-cursor"], "page");
            assert_eq!(parts.headers["x-trust-remaining"], "10");
            let bytes = to_bytes(body, 512).await.unwrap();
            let json = if want == MEDIA_TYPE {
                assert_eq!(
                    parts.headers[header::CONTENT_LENGTH],
                    bytes.len().to_string()
                );
                decode(&bytes, MAX_BYTES).unwrap()
            } else {
                bytes.to_vec()
            };
            assert_eq!(
                serde_json::from_slice::<Value>(&json).unwrap(),
                json!({"scope":"c2","last_read":7})
            );
        }
    }
}

#[tokio::test]
async fn refuse_bad_writes_before_dispatch_and_preserve_challenges() {
    for (bad, status) in [
        (vec![18, 4, 24, 1, 24, 0], StatusCode::BAD_REQUEST),
        (vec![0; MAX_BYTES + 1], StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let req = post_to("/api/v1/read", MEDIA_TYPE, ACCEPT, bad);
        let res = app().call(req).await.unwrap();
        assert_eq!(res.status(), status);
        assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_TYPE);
    }
    let req = post_to(
        "/api/v1/auth/login",
        MEDIA_TYPE,
        ACCEPT,
        encode(b"{}", 128).unwrap(),
    );
    let res = app().call(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.headers()["x-trust-required"], "signin");
    assert_eq!(res.headers()[header::RETRY_AFTER], "9");
    assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_TYPE);
}

#[tokio::test]
async fn preserve_raw_and_external_inputs_and_bodies_with_representation_headers() {
    for (uri, mime) in [
        ("/api/v1/webhooks/1/t", JSON),
        ("/api/v1/media", "multipart/form-data;boundary=a"),
        ("/api/v1/media", MEDIA_TYPE),
    ] {
        let res = app().call(post_to(uri, mime, ACCEPT, BODY)).await.unwrap();
        assert_eq!(to_bytes(res.into_body(), 128).await.unwrap(), BODY);
    }
    for (key, value) in [
        (header::ETAG, "\"abc\""),
        (header::CONTENT_ENCODING, "gzip"),
        (header::CONTENT_DISPOSITION, "attachment"),
    ] {
        let mut response = Json(json!({"ok":true})).into_response();
        response
            .headers_mut()
            .insert(key, HeaderValue::from_static(value));
        let res = answer(response, true).await;
        assert_eq!(res.headers()[header::CONTENT_TYPE], JSON);
    }
    let stream = futures_util::stream::pending::<Result<Bytes, std::io::Error>>();
    let body = ([(header::CONTENT_TYPE, JSON)], Body::from_stream(stream)).into_response();
    assert_eq!(
        answer(body, true).await.headers()[header::CONTENT_TYPE],
        JSON
    );
}

#[tokio::test]
async fn a_negotiated_account_change_is_visible_to_a_json_client() {
    use crate::api::test_util::{each_db, identity};
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    for (state, temp) in each_db("protobuf_me").await {
        let mut api = identity::app(&state);
        let token = identity::register(&api, "alice").await;
        let patch = encode(br#"{"appear_offline":true}"#, 1024).unwrap();
        for (credential, expected) in [
            ("", StatusCode::UNAUTHORIZED),
            (token.as_str(), StatusCode::OK),
        ] {
            let mut req = Request::builder()
                .method("PATCH")
                .uri("/api/v1/me")
                .header(header::ACCEPT, ACCEPT)
                .header(header::CONTENT_TYPE, MEDIA_TYPE)
                .extension(ConnectInfo(
                    "203.0.113.51:8080".parse::<SocketAddr>().unwrap(),
                ));
            if !credential.is_empty() {
                req = req.header(header::AUTHORIZATION, format!("Bearer {credential}"));
            }
            let res = api
                .call(req.body(Body::from(patch.clone())).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), expected);
            assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_TYPE);
            let wire = to_bytes(res.into_body(), MAX_BYTES).await.unwrap();
            let value: Value = serde_json::from_slice(&decode(&wire, MAX_BYTES).unwrap()).unwrap();
            if expected.is_success() {
                assert_eq!(value["username"], "alice");
                assert_eq!(value["appear_offline"], true);
            } else {
                assert!(value["error"].is_string());
            }
        }
        let me = identity::ok_body(&api, "GET", "/me", &token, Value::Null).await;
        assert_eq!(me["appear_offline"], true);
        drop(api);
        temp.done(state).await;
    }
}
