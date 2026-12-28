use super::*;
use crate::Secret;
use axum::{
    Json, Router,
    extract::{
        Query, WebSocketUpgrade,
        ws::{CloseFrame, Message},
    },
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use rchat_fed::pb::realtime;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

fn message(id: i64) -> Value {
    json!({"id":id, "channel_id":1, "author":{"username":"dawn","display_name":"Dawn","avatar_kind":"identicon"},
        "content":"hello","created_at":42,"reply_count":0,"embeds":[],"kind":"user"})
}

async fn history(Query(q): Query<BTreeMap<String, i64>>) -> Json<Vec<Value>> {
    assert_eq!(q["limit"], 100);
    let after = q["after"];
    Json(
        ((after + 1)..=(after + 100).min(105))
            .map(message)
            .collect(),
    )
}

#[tokio::test]
async fn subscriptions_survive_limits_and_delivery_overlaps_recovery() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let attempts = count.clone();
    let codes = [4001, 4008, 4029, 1012, 4403];
    let app = Router::new()
        .route("/api/v1/channels/1/messages", get(history))
        .route(
            "/api/v1/ws",
            get(
                move |headers: reqwest::header::HeaderMap, ws: WebSocketUpgrade| async move {
                    assert!(!headers.contains_key("authorization"));
                    assert_eq!(headers["sec-websocket-protocol"], realtime::PROTOCOL);
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    // Reconnect through a mix of old and new gateways.
                    let ws = if n % 2 == 1 {
                        ws.protocols([realtime::PROTOCOL])
                    } else {
                        ws
                    };
                    ws.on_upgrade(move |socket| serve(socket, codes[n], n == 1))
                },
            ),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::builder(format!("http://{address}"))
        .token(Secret::new("test-bearer".into()))
        .build()
        .unwrap();
    let subscriptions = Subscriptions::default().viewing("room").watch("room", 1, 1);
    let mut gateway = client.connect(
        subscriptions.clone(),
        backoff::Timings {
            floor_ms: 1,
            base_ms: 2,
            cap_ms: 10,
        },
        0,
    );
    timeout(Duration::from_secs(10), async {
        let mut latest = 1;
        for (index, code) in codes.into_iter().enumerate() {
            loop {
                match gateway.next().await.unwrap().unwrap() {
                    GatewayEvent::Connected => assert_eq!(index, 0),
                    GatewayEvent::Resumed { .. } => {
                        assert!(index > 0);
                        assert_eq!(latest, 105);
                    }
                    GatewayEvent::Event { event, catch_up } => {
                        let WsEvent::Message { message, .. } = *event else {
                            panic!()
                        };
                        assert!(catch_up);
                        latest += 1;
                        assert_eq!(message.id, latest);
                    }
                    GatewayEvent::Disconnected { code: actual } => {
                        assert_eq!(code, actual);
                        if actual == 4008 {
                            sleep(Duration::from_millis(40)).await;
                            assert_eq!(count.load(Ordering::SeqCst), index + 1);
                            gateway.update(subscriptions.clone()).unwrap();
                        }
                        break;
                    }
                }
            }
        }
        assert_eq!(latest, 105);
        assert!(gateway.next().await.is_none());
    })
    .await
    .unwrap();
    task.abort();
}

async fn serve(mut socket: axum::extract::ws::WebSocket, code: u16, duplicate: bool) {
    let binary = socket.protocol().is_some();
    for expected in ["auth", "viewing", "subscribe"] {
        let raw = match socket.recv().await.unwrap().unwrap() {
            Message::Text(text) if !binary => text.to_string(),
            Message::Binary(bytes) if binary => realtime::decode_command(&bytes, 65536).unwrap(),
            _ => panic!("wrong frame encoding"),
        };
        let frame: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(frame["type"], expected);
        match expected {
            "auth" => assert_eq!(frame["token"], "test-bearer"),
            "viewing" => assert_eq!(frame["server"], "room"),
            _ => assert_eq!(frame["servers"], json!(["room"])),
        }
    }
    let Message::Ping(_) = socket.recv().await.unwrap().unwrap() else {
        panic!()
    };
    socket.flush().await.unwrap();
    if duplicate {
        let duplicate =
            json!({"type":"message","server":"room","channel_id":1,"message":message(105)});
        assert!(binary);
        let bytes = realtime::encode_event(&duplicate.to_string()).unwrap();
        socket.send(Message::Binary(bytes.into())).await.unwrap();
    }
    socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: "".into(),
        })))
        .await
        .unwrap();
}

#[test]
fn every_public_realtime_vector_roundtrips_through_the_native_wire_types() {
    let all: Value =
        serde_json::from_str(include_str!("../../../fed/tests/vectors/realtime.json")).unwrap();
    for pair in all["commands"].as_array().unwrap() {
        let raw = &pair[1];
        let kind = raw["type"].as_str().unwrap();
        if !matches!(kind, "group_ready" | "group_fallback" | "widget_auth") {
            let msg = serde_json::from_value::<ClientMsg>(raw.clone())
                .unwrap_or_else(|e| panic!("{kind}: {e}"));
            let text = serde_json::to_string(&msg).unwrap();
            let bytes = realtime::encode_command(&text).unwrap_or_else(|| panic!("{kind}"));
            let decoded = realtime::decode_command(&bytes, 65536).unwrap();
            let got = serde_json::from_str::<ClientMsg>(&decoded).unwrap();
            assert_eq!(
                serde_json::to_value(got).unwrap(),
                serde_json::to_value(msg).unwrap(),
                "{kind}"
            );
        }
    }
    for pair in all["events"].as_array().unwrap() {
        let raw = &pair[1];
        let kind = raw["type"].as_str().unwrap();
        if matches!(
            kind,
            "hello" | "placement_changed" | "reconnect" | "trust_low"
        ) || kind.starts_with("widget_")
            || (kind == "ping" && raw.get("at").is_some())
        {
            continue;
        }
        let event = serde_json::from_value::<WsEvent>(raw.clone())
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
        let text = serde_json::to_string(&event).unwrap();
        let bytes = realtime::encode_event(&text).unwrap_or_else(|| panic!("{kind}"));
        let decoded = realtime::decode_event(&bytes, 65536).unwrap();
        let got =
            serde_json::from_str::<WsEvent>(&decoded).unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert_eq!(
            serde_json::to_value(got).unwrap(),
            serde_json::to_value(event).unwrap(),
            "{kind}"
        );
    }
}

#[test]
fn fully_populated_server_events_keep_the_same_client_view() {
    // These existing server fixtures include every public nested field and
    // a separate bus view with the private routing fields.
    let all: Value = serde_json::from_str(include_str!(
        "../../../../apps/server/src/ws/tests/wire_vectors.json"
    ))
    .unwrap();
    for (name, views) in all.as_object().unwrap() {
        let view = views["client"].as_str().unwrap();
        let encoded =
            realtime::encode_event(view).unwrap_or_else(|| panic!("{name}: fell back to text"));
        let decoded = realtime::decode_event(&encoded, 8 << 20).unwrap();
        let event: WsEvent =
            serde_json::from_str(&decoded).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(serde_json::to_string(&event).unwrap(), view, "{name}");
    }
}
