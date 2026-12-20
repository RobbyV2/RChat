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
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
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
    for expected in ["auth", "viewing", "subscribe"] {
        let Message::Text(raw) = socket.recv().await.unwrap().unwrap() else {
            panic!()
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
        socket
            .send(Message::Text(duplicate.to_string().into()))
            .await
            .unwrap();
    }
    socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: "".into(),
        })))
        .await
        .unwrap();
}
