use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Uri},
    response::Redirect,
    routing::post,
};
use serde_json::json;
use std::time::Duration;

const TEXT: &str = "Résumé + notes\n&visibility=private #update";

async fn publish(app: Router) -> Result<(), &'static str> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let result = send(&http, &endpoint, "test-token", TEXT, "post-7").await;
    server.abort();
    result
}

#[tokio::test]
async fn posts_exact_text_as_a_single_public_status_with_an_idempotency_key() {
    let app = Router::new().route(
        "/api/v1/statuses",
        post(|uri: Uri, headers: HeaderMap, body: Bytes| async move {
            assert!(uri.query().is_none());
            assert_eq!(headers["authorization"], "Bearer test-token");
            assert_eq!(headers["idempotency-key"], "post-7");
            assert_eq!(headers[CONTENT_TYPE], "application/x-www-form-urlencoded");
            let fields: Vec<_> = form_urlencoded::parse(&body).into_owned().collect();
            assert_eq!(
                fields,
                [
                    ("status".to_owned(), TEXT.to_owned()),
                    ("visibility".to_owned(), "public".to_owned()),
                ]
            );
            Json(json!({"id":"7","visibility":"public","url":"https://unused.invalid/"}))
        }),
    );
    assert_eq!(publish(app).await, Ok(()));
}

#[tokio::test]
async fn rejects_nonpublic_incomplete_and_oversized_receipts_without_echoing_them() {
    for receipt in [
        json!({"id":"7","visibility":"unlisted"}),
        json!({"id":"","visibility":"public"}),
        json!({"visibility":"public"}),
        json!(["7", "public", null]),
        json!({"id":"7","visibility":"public","error":"test-token"}),
        json!({"id":"7","visibility":"public","padding":"x".repeat(1024 * 1024)}),
    ] {
        let app = Router::new().route(
            "/api/v1/statuses",
            post(move || async move { Json(receipt) }),
        );
        assert_eq!(publish(app).await, Err(UNCONFIRMED));
    }
}

#[tokio::test]
async fn a_redirect_cannot_confirm_a_status() {
    let app = Router::new()
        .route(
            "/api/v1/statuses",
            post(|| async { Redirect::temporary("/elsewhere") }),
        )
        .route(
            "/elsewhere",
            post(|| async { Json(json!({"id":"7","visibility":"public"})) }),
        );
    assert_eq!(publish(app).await, Err(UNCONFIRMED));
}
