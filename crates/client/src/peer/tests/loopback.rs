//! Only signaling is simulated. Both identities use their native WebRTC
//! links, signed sessions and independent persistent device stores.
use super::*;
use axum::{
    Router,
    extract::{Query, State, WebSocketUpgrade, ws::Message as Frame},
    response::Response as HttpResponse,
    routing::get,
};
use std::{collections::HashMap, net::Ipv4Addr, path::Path};
use tokio::{net::TcpListener, time::timeout};

async fn relay(
    State(bus): State<broadcast::Sender<Value>>,
    Query(query): Query<HashMap<String, String>>,
    socket: WebSocketUpgrade,
) -> HttpResponse {
    let id = query["id"].clone();
    socket.on_upgrade(move |mut ws| async move {
        let mut messages = bus.subscribe();
        if ws
            .send(Frame::Text(r#"{"type":"OPEN"}"#.into()))
            .await
            .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                next = ws.recv() => {
                    let Some(Ok(Frame::Text(raw))) = next else { return };
                    let mut signal: Value = serde_json::from_str(&raw).unwrap();
                    if signal["dst"].is_string() {
                        signal["src"] = id.clone().into();
                        let _ = bus.send(signal);
                    }
                }
                next = messages.recv() => {
                    let Ok(signal) = next else { return };
                    if signal["dst"] == id
                        && ws.send(Frame::Text(signal.to_string().into())).await.is_err()
                    {
                        return;
                    }
                }
            }
        }
    })
}

async fn start(client: &Client, path: &Path, mode: Start) -> Identity {
    let mut config = Config::direct(client.peer_origin().unwrap(), Ipv4Addr::LOCALHOST.into());
    config.limits = limits::registry().local([("acl.workers", 1.)]);
    Identity::launch(client, config, Slot::test(path.to_owned()), mode, true)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_queued_file_survives_restart_and_has_a_durable_storage_receipt() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/peerjs/peerjs", get(relay))
        .with_state(broadcast::channel::<Value>(128).0);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("writer");
    let b = tmp.path().join("reader");
    let client = Client::builder(origin).build().unwrap();
    let writer = start(&client, &a, Start::Create("Writer".into())).await;
    let reader = start(&client, &b, Start::Create("Reader".into())).await;
    let place = writer.add_contact(reader.card()).await.unwrap();
    let room = place.id();
    reader.add_contact(writer.card()).await.unwrap();
    reader.close().await;

    let bytes = vec![7; (1024 * 1024) + 31];
    let file = ("hello.bin".into(), bytes.clone());
    let id = writer
        .enqueue(room, room, room, "hello", Some(file))
        .await
        .unwrap();
    assert_eq!(
        writer.pending().await.unwrap(),
        [(room.to_owned(), id.clone())]
    );
    writer.close().await;

    let reader = start(&client, &b, Start::Open).await;
    let writer = start(&client, &a, Start::Open).await;
    timeout(Duration::from_secs(20), writer.wait_stored(room, &id))
        .await
        .unwrap()
        .unwrap();
    assert!(writer.pending().await.unwrap().is_empty());
    let (name, got) = timeout(Duration::from_secs(20), reader.download(room, &id, 0, room))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(name, "hello.bin");
    assert_eq!(got.expose(), &bytes);
    writer.close().await;
    let writer = start(&client, &a, Start::Open).await;
    assert!(writer.pending().await.unwrap().is_empty());
    let saved = reader.room(room).await.unwrap().channels()[0]
        .history(None)
        .await
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id(), id);
    assert!(saved[0].peer_permanent());
    writer.close().await;
    reader.close().await;
    server.abort();
}

#[tokio::test]
async fn direct_calls_require_consent_and_signal_only_inside_the_contact_session() {
    use PeerCallEvent as CallEvent;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (bus, mut observed) = broadcast::channel::<Value>(128);
    let app = Router::new()
        .route("/peerjs/peerjs", get(relay))
        .with_state(bus);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let client = Client::builder(origin).build().unwrap();
    let a = start(
        &client,
        &tmp.path().join("a"),
        Start::Create("Alice".into()),
    )
    .await;
    let b = start(&client, &tmp.path().join("b"), Start::Create("Bob".into())).await;
    let dm = a.add_contact(b.card()).await.unwrap();
    let room = dm.id();
    assert!(b.call(room, true).await.is_err());
    b.add_contact(a.card()).await.unwrap();
    timeout(Duration::from_secs(20), async {
        let mut listener = b.call(room, true).await.unwrap();
        assert_eq!(listener.peer(), a.id());
        assert!(listener.accept().await.is_err());
        assert!(b.call(room, true).await.is_err());
        let mut caller = a.call(room, false).await.unwrap();
        assert!(matches!(
            listener.next().await,
            Some(CallEvent::Incoming { video: false })
        ));
        assert!(caller.signal(json!({"muted":true})).await.is_err());
        assert!(listener.signal(json!({"muted":true})).await.is_err());
        listener.hangup().await.unwrap();
        assert!(matches!(caller.next().await, Some(CallEvent::Declined)));

        let mut listener = b.call(room, true).await.unwrap();
        let mut next = a.call(room, false).await.unwrap();
        assert!(matches!(
            listener.next().await,
            Some(CallEvent::Incoming { .. })
        ));
        assert!(caller.hangup().await.is_err());
        listener.accept().await.unwrap();
        assert!(matches!(
            listener.next().await,
            Some(CallEvent::Accepted(_))
        ));
        let Some(CallEvent::Accepted(plan)) = next.next().await else {
            panic!("missing authenticated media plan");
        };
        assert!(plan.open().await.unwrap().direct_ipv4());
        let payload = json!({"description":{"type":"offer","sdp":"private-dm-media"},"sid":"abc"});
        next.signal(payload.clone()).await.unwrap();
        assert!(matches!(listener.next().await, Some(CallEvent::Signal(p)) if p == payload));
        listener
            .signal(json!({"muted":true,"extra":"ignore"}))
            .await
            .unwrap();
        assert!(
            matches!(next.next().await, Some(CallEvent::Signal(p)) if p == json!({"muted":true}))
        );
        drop(next);
        assert!(matches!(listener.next().await, Some(CallEvent::Ended)));
        assert!(listener.signal(json!({"muted":false})).await.is_err());
    })
    .await
    .unwrap();
    let mut saw_registration = false;
    while let Ok(signal) = observed.try_recv() {
        saw_registration = true;
        assert!(!signal.to_string().contains("private-dm-media"));
        assert_ne!(signal["payload"]["type"], "media");
    }
    assert!(saw_registration);
    a.close().await;
    b.close().await;
    server.abort();
}
