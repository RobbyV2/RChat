use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::get};
use rchat_client::{Client, Error, RawBody, Secret};
use serde_json::json;
use std::collections::BTreeMap;

#[tokio::test]
async fn dynamic_calls_preserve_operation_boundaries_and_response_cursors() {
    let app = Router::new().route(
        "/api/v1/servers/{name}",
        get(
            |OriginalUri(uri): OriginalUri, headers: HeaderMap| async move {
                assert_eq!(uri.path(), "/api/v1/servers/tea%20room");
                assert_eq!(uri.query(), Some("tag=one&tag=two"));
                assert_eq!(headers["x-guest-grant"], "guest-proof");
                (
                    [("x-next-cursor", "next")],
                    Json(json!({"name":"tea room"})),
                )
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = Client::builder(format!("http://{}", listener.local_addr().unwrap()))
        .build()
        .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let api = client.api();
    let empty = BTreeMap::new();
    let path = BTreeMap::from([("name".into(), "tea room".into())]);
    for (name, parts) in [("unknown", &empty), ("me", &path), ("get_server", &empty)] {
        assert!(matches!(
            api.call(name, parts, &json!({}), RawBody::Empty),
            Err(Error::Path)
        ));
    }
    let call = || {
        api.call(
            "get_server",
            &path,
            &json!({"tag":["one","two"]}),
            RawBody::Empty,
        )
        .unwrap()
    };
    assert!(matches!(
        call().header("Host", Secret::new("unlisted".into())),
        Err(Error::Path)
    ));
    let reply = call()
        .header("X-Guest-Grant", Secret::new("guest-proof".into()))
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(reply.next_cursor.as_deref(), Some("next"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&reply.value).unwrap(),
        json!({"name":"tea room"})
    );
    task.abort();
}
