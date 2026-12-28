use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use rchat_client::{Client, Error, Method, RawBody, ReasonKind, Secret, api::ReadReq};
use rchat_fed::pb::api::{ACCEPT, MAX_BYTES, MEDIA_TYPE, decode, encode};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};

async fn serve(app: Router) -> (Client, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = Client::builder(format!("http://{}", listener.local_addr().unwrap()))
        .build()
        .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (client, task)
}

fn binary(value: Value) -> impl IntoResponse {
    let bytes = encode(&serde_json::to_vec(&value).unwrap(), MAX_BYTES).unwrap();
    ([("content-type", MEDIA_TYPE)], bytes)
}

fn read(headers: &HeaderMap, bytes: &[u8]) -> Value {
    assert_eq!(headers["content-type"], MEDIA_TYPE);
    serde_json::from_slice(&decode(bytes, MAX_BYTES).unwrap()).unwrap()
}

#[tokio::test]
async fn typed_and_dynamic_writes_share_negotiation_without_replaying_a_refusal() {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app = Router::new().route(
        "/api/v1/read",
        post(move |headers: HeaderMap, body: Bytes| async move {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["accept"], ACCEPT);
            let value = match n {
                0 | 1 | 2 | 5 => {
                    assert_eq!(headers["content-type"], "application/json");
                    serde_json::from_slice(&body).unwrap()
                }
                3 | 4 => read(&headers, &body),
                _ => panic!("unexpected write"),
            };
            assert_eq!(
                value,
                json!({"last_read":i64::MAX, "scope":"c2", "pings_until":null})
            );
            match n {
                1 => binary(value).into_response(),
                3 => {
                    assert_eq!(headers["x-audit-reason"], "test");
                    ([("x-next-cursor", "next")], binary(value)).into_response()
                }
                4 => (
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    binary(json!({"error":"private reply","reason":{"kind":"future_kind"}})),
                )
                    .into_response(),
                _ => Json(value).into_response(),
            }
        }),
    );
    let (client, task) = serve(app).await;
    let body = ReadReq {
        last_read: i64::MAX,
        pings_until: Some(None),
        scope: "c2".into(),
    };
    for _ in 0..2 {
        let answer = client.api().mark_read(&body).send().await.unwrap();
        assert_eq!(answer.value.last_read, body.last_read);
    }
    // Another client starts with JSON even after this one has opted in.
    Client::builder(client.origin())
        .build()
        .unwrap()
        .api()
        .mark_read(&body)
        .send()
        .await
        .unwrap();
    let raw = serde_json::to_value(&body).unwrap();
    let reply = client
        .clone()
        .api()
        .call(
            "mark_read",
            &Default::default(),
            &json!({}),
            RawBody::Json(raw.clone()),
        )
        .unwrap()
        .header("x-audit-reason", Secret::new("test".into()))
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(reply.next_cursor.as_deref(), Some("next"));
    assert_eq!(serde_json::from_slice::<Value>(&reply.value).unwrap(), raw);
    let error = client.api().mark_read(&body).send().await.err().unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 5);
    assert_eq!(format!("{error:?}"), "RChat returned HTTP 415");
    let Error::Api(refusal) = error else {
        panic!("expected refusal")
    };
    assert_eq!(refusal.kind, Some(ReasonKind::Other("future_kind".into())));
    assert_eq!(refusal.api.body.error, "private reply");
    client.api().mark_read(&body).send().await.unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 6);
    task.abort();
}

#[tokio::test]
async fn sign_in_trust_reads_the_original_username_before_transport_encoding() {
    let app = Router::new()
        .route(
            "/api/v1/health",
            get(|| async { binary(json!({"ok":true})) }),
        )
        .route(
            "/api/v1/auth/login",
            post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(read(&headers, &body)["username"], "alice");
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("x-trust-required", "signin")],
                )
            }),
        )
        .route(
            "/api/v1/pow/challenge",
            post(|headers: HeaderMap, body: Bytes| async move {
                let ask = read(&headers, &body);
                assert_eq!(ask["username"], "alice");
                assert_eq!(ask["class"], "signin");
                assert!(ask.get("password").is_none());
                (
                    StatusCode::FORBIDDEN,
                    binary(json!({"error":"test refusal"})),
                )
            }),
        );
    let (client, task) = serve(app).await;
    assert!(client.api().health().send().await.unwrap().value.ok);
    let result = client
        .sign_in("alice", Secret::new("example".into()), |_| async { None })
        .await;
    assert!(
        matches!(result, Err(Error::Api(e)) if e.api.status == 403 && e.api.body.error == "test refusal")
    );
    task.abort();
}

#[tokio::test]
async fn bad_and_oversized_protobuf_stays_bounded_and_cannot_enable_writes() {
    let app = Router::new()
        .route(
            "/api/v1/health",
            get(|| async { ([("content-type", MEDIA_TYPE)], r#"{"ok":true}"#) }),
        )
        .route(
            "/api/v1/too-large",
            get(|| async {
                let stream = futures_util::stream::iter([
                    Ok::<_, std::convert::Infallible>(vec![0; MAX_BYTES]),
                    Ok(vec![0]),
                ]);
                ([("content-type", MEDIA_TYPE)], Body::from_stream(stream))
            }),
        )
        .route(
            "/api/v1/error",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    [("content-type", MEDIA_TYPE)],
                    vec![0; (1 << 20) + 1],
                )
            }),
        )
        .route(
            "/api/v1/read",
            post(|Json(value): Json<Value>| async move { Json(value) }),
        );
    let (client, task) = serve(app).await;
    assert!(matches!(
        client.api().health().send().await,
        Err(Error::Decode)
    ));
    for path in ["too-large", "error"] {
        assert!(matches!(
            client
                .request::<Value>(Method::GET, &[path], &[], None)
                .await,
            Err(Error::TooLarge)
        ));
    }
    let mark = json!({"scope":"c2","last_read":1});
    assert_eq!(
        client
            .request::<Value>(Method::POST, &["read"], &[], Some(&mark))
            .await
            .unwrap()
            .value,
        mark
    );
    task.abort();
}

#[tokio::test]
async fn forms_external_hooks_and_downloads_keep_their_own_formats() {
    let app = Router::new()
        .route(
            "/api/v1/health",
            get(|| async { binary(json!({"ok":true})) }),
        )
        .route(
            "/api/v1/pow/pass",
            post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
                assert_eq!(body, "a=b");
                "done"
            }),
        )
        .route(
            "/api/v1/webhooks/1/example",
            post(|Json(value): Json<Value>| async move { Json(value) }),
        )
        .route(
            "/api/v1/media/example",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["accept"], "*/*");
                ([("content-type", MEDIA_TYPE)], "file contents")
            }),
        );
    let (client, task) = serve(app).await;
    client.api().health().send().await.unwrap();
    let data = json!({"content":"example"});
    let reply = client
        .request::<Value>(
            Method::POST,
            &["webhooks", "1", "example"],
            &[],
            Some(&data),
        )
        .await
        .unwrap();
    assert_eq!(reply.value, data);
    let reply = client.api().pow_pass(&[("a", "b")]).send().await.unwrap();
    assert_eq!(reply.value, b"done");
    let file = client.api().download_media("example").send().await.unwrap();
    assert_eq!(file.value, b"file contents");
    task.abort();
}
