use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect};
use axum::{
    Json, Router,
    routing::{get, post},
};
use rchat_client::{Client, Error, Method, ReasonKind, Secret, multipart::Form, wire};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;
use tokio::net::TcpListener;

#[test]
fn credentials_and_origins_are_explicit() {
    let secret = Secret::new("local-test-value".to_owned());
    assert_eq!(format!("{secret:?}"), "[redacted]");
    for raw in [
        "https://name@chat.example",
        "https://chat.example/?query",
        "http://example.com",
    ] {
        assert!(matches!(Client::builder(raw).build(), Err(Error::Origin)));
    }
    for token in ["", "with space", "line\nbreak"] {
        assert!(matches!(
            Client::builder("https://chat.example")
                .token(Secret::new(token.to_owned()))
                .build(),
            Err(Error::Credential)
        ));
    }
    assert!(matches!(
        Client::builder("chat.example")
            .proxy(Secret::new("file:///not-a-proxy".to_owned()))
            .build(),
        Err(Error::Proxy)
    ));
}

async fn observed(OriginalUri(uri): OriginalUri, headers: HeaderMap) -> impl IntoResponse {
    let private = "rchat-test-account";
    assert!(!uri.to_string().contains("test-session"));
    assert_eq!(headers["authorization"], "Bearer test-session");
    assert_eq!(
        headers["user-agent"],
        concat!("rchat-client/", env!("CARGO_PKG_VERSION"))
    );
    assert!(
        !headers
            .values()
            .any(|v| v.to_str().unwrap().contains(private))
    );
    assert_eq!(uri.path(), "/api/v1/people/rchat-test-account");
    assert_eq!(uri.query(), Some("cursor=a%2Bb%26c"));
    (
        [
            ("x-next-cursor", "after:42"),
            ("date", "Sun, 06 Nov 1994 08:49:37 GMT"),
        ],
        Json(json!({"ok":true})),
    )
}

#[tokio::test]
async fn requests_stay_on_the_chosen_instance_and_keep_structured_refusals() {
    let followed = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/api/v1/people/{name}", get(observed))
        .route(
            "/api/v1/redirect",
            get(|| async { Redirect::temporary("/untrusted") }),
        )
        .route(
            "/untrusted",
            get(|State(count): State<Arc<AtomicUsize>>| async move {
                count.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .route(
            "/api/v1/new",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({"error":"private reply","reason":{"kind":"future_kind"}})),
                )
            }),
        )
        .route(
            "/api/v1/wait",
            get(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({"error":"private reply","reason":{"kind":"rate","retry_after":3}})),
                )
            }),
        )
        .route("/api/v1/invalid", get(|| async { "not json" }))
        .with_state(followed.clone());
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let data = tempfile::tempdir().unwrap();
    let client = Client::builder(format!("http://localhost:{port}"))
        .clock(|| UNIX_EPOCH)
        .proxy(Secret::new("http://127.0.0.1:1".to_owned()))
        .data_dir(data.path())
        .token(Secret::new("test-session".to_owned()))
        .build()
        .unwrap();
    assert_eq!(client.data_dir(), Some(data.path()));
    let result = client
        .request::<Value>(
            Method::GET,
            &["people", "rchat-test-account"],
            &[("cursor", "a+b&c")],
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.value, json!({"ok":true}));
    assert_eq!(result.next_cursor.as_deref(), Some("after:42"));
    assert_eq!(client.clone().server_time_ms(), 784111777000);
    for bad in ["..", "/api/v2", "%2e%2e", "evil\\path", ""] {
        assert!(matches!(
            client
                .request::<Value>(Method::GET, &[bad], &[], None)
                .await,
            Err(Error::Path)
        ));
    }
    for (path, status, kind) in [
        ("redirect", 307, None),
        ("wait", 429, Some(ReasonKind::Known(wire::ReasonKind::Rate))),
        (
            "new",
            403,
            Some(ReasonKind::Other("future_kind".to_owned())),
        ),
    ] {
        let err = client
            .request::<Value>(Method::GET, &[path], &[], None)
            .await
            .err()
            .unwrap();
        assert_eq!(format!("{err:?}"), format!("RChat returned HTTP {status}"));
        let Error::Api(e) = err else {
            panic!("expected refusal")
        };
        assert_eq!(e.api.status, status);
        assert_eq!(e.kind, kind);
        if path == "wait" {
            assert_eq!(e.api.body.reason.unwrap().retry_after, Some(3));
        }
    }
    assert!(matches!(
        client
            .request::<Value>(Method::GET, &["invalid"], &[], None)
            .await,
        Err(Error::Decode)
    ));
    assert_eq!(followed.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn multipart_uploads_only_proceed_after_a_definite_trust_answer() {
    let disabled = json!({"error":"Disabled","reason":{"kind":"off_site","control":"pow"}});
    let needs = |general: bool| json!({"enabled":true,"needs":{"general":general,"signin":true}});
    for (status, body, refusal) in [
        (404, disabled.clone(), None),
        (200, needs(false), None),
        (404, json!({"error":"Not found"}), Some(404)),
        (
            404,
            json!({"error":"Disabled","reason":{"kind":"off_site","control":"uploads"}}),
            Some(404),
        ),
        (
            404,
            json!({"error":"Denied","reason":{"kind":"perm","control":"pow"}}),
            Some(404),
        ),
        (403, disabled.clone(), Some(403)),
        (
            429,
            json!({"error":"Wait","reason":{"kind":"rate"}}),
            Some(429),
        ),
        // The same 404 from /pow/challenge must not override a required token.
        (200, needs(true), Some(404)),
    ] {
        let uploads = Arc::new(AtomicUsize::new(0));
        let received = uploads.clone();
        let challenge = disabled.clone();
        let app = Router::new()
            .route(
                "/api/v1/pow/status",
                get(move || async move { (StatusCode::from_u16(status).unwrap(), Json(body)) }),
            )
            .route(
                "/api/v1/pow/challenge",
                post(move || async move { (StatusCode::NOT_FOUND, Json(challenge)) }),
            )
            .route(
                "/api/v1/media",
                post(move |headers: HeaderMap| async move {
                    received.fetch_add(1, Ordering::SeqCst);
                    assert!(!headers.contains_key("x-trust-token"));
                    Json(wire::MediaRef::server(
                        "ab".repeat(16),
                        "file".into(),
                        4,
                        false,
                        None,
                    ))
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::builder(format!("http://{}", listener.local_addr().unwrap()))
            .build()
            .unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = client
            .api()
            .upload_media(&Default::default(), Form::new().text("file", "data"))
            .send()
            .await;
        assert_eq!(
            uploads.load(Ordering::SeqCst),
            usize::from(refusal.is_none())
        );
        match refusal {
            None => {
                result.unwrap();
            }
            Some(code) => assert!(matches!(result, Err(Error::Api(e)) if e.api.status == code)),
        }
        task.abort();
    }
}
