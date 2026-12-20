use crate::api::SettingsExt as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as T;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::api::test_util::{site_sets, temp_state};
use crate::config::Roles;
use crate::server::client_ip::{ClientIp, ProxyTrust};
use crate::state::AppState;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const CEILING: Duration = Duration::from_secs(30);

struct Served {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(state: &AppState) -> Served {
    let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let app = crate::api::routes(state.clone(), &Roles::ALL, ClientIp(trusted), None)
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    Served { addr, task }
}

async fn post(served: &Served, path: &str, from: &str, body: Value) -> (u16, Value) {
    let res = reqwest::Client::new()
        .post(format!("http://{}{path}", served.addr))
        .header("x-forwarded-for", from)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("answered");
    let status = res.status().as_u16();
    let bytes = res.bytes().await.expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn dial(served: &Served, slot: &Value, seat: &Value) -> Result<Ws, u16> {
    let req = format!(
        "ws://{}/move/relay?slot={}&seat={}",
        served.addr,
        slot.as_str().expect("slot"),
        seat.as_str().expect("seat")
    )
    .into_client_request()
    .expect("request");
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) => Err(res.status().as_u16()),
        Err(other) => panic!("no HTTP answer: {other}"),
    }
}

enum Got {
    Text(Value),
    Bytes(Vec<u8>),
    Closed(Option<(u16, String)>),
}

async fn next(ws: &mut Ws) -> Got {
    loop {
        match tokio::time::timeout(CEILING, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(T::Text(t))) => return Got::Text(serde_json::from_str(&t).expect("json")),
            Some(Ok(T::Binary(b))) => return Got::Bytes(b.to_vec()),
            Some(Ok(T::Close(frame))) => {
                return Got::Closed(frame.map(|f| (u16::from(f.code), f.reason.to_string())));
            }
            Some(Err(_)) | None => return Got::Closed(None),
            Some(Ok(_)) => {}
        }
    }
}

async fn joined(ws: &mut Ws) -> Value {
    match next(ws).await {
        Got::Text(v) if v["type"] == "joined" => v,
        _ => panic!("joined"),
    }
}

#[tokio::test]
async fn two_devices_meet_by_code_and_frames_cross_unchanged() {
    let (state, _path) = temp_state("move_relay_meet").await;
    let served = serve(&state).await;
    let (status, made) = post(&served, "/move/slots", "10.1.0.1", json!({})).await;
    assert_eq!(status, 200, "{made}");
    let code = made["code"].as_str().expect("code").to_lowercase();
    let typed = format!("{}-{}", &code[..4], &code[4..]);
    let mut new = dial(&served, &made["slot"], &made["seat"])
        .await
        .expect("new seat");
    let (status, claim) = post(
        &served,
        "/move/claims",
        "10.2.0.1",
        json!({ "code": typed }),
    )
    .await;
    assert_eq!(status, 200, "{claim}");
    assert_eq!(claim["slot"], made["slot"]);
    assert_eq!(claim["limit_bytes"], json!(64 * 1024 * 1024));
    let (status, again) = post(
        &served,
        "/move/claims",
        "10.3.0.1",
        json!({ "slot": made["slot"] }),
    )
    .await;
    assert_eq!(
        (status, again["error"].clone()),
        (404, json!("Not found")),
        "one claim"
    );
    let mut old = dial(&served, &claim["slot"], &claim["seat"])
        .await
        .expect("old seat");
    assert_eq!(joined(&mut new).await["slot"], made["slot"]);
    joined(&mut old).await;
    let frame = vec![1u8, 2, 3, 250];
    new.send(T::Binary(frame.clone().into()))
        .await
        .expect("sent");
    assert!(matches!(next(&mut old).await, Got::Bytes(b) if b == frame));
    old.send(T::Binary(vec![9u8; 60_000].into()))
        .await
        .expect("sent");
    assert!(matches!(next(&mut new).await, Got::Bytes(b) if b == vec![9u8; 60_000]));
    drop(old);
    assert!(matches!(next(&mut new).await, Got::Text(v) if v["type"] == "left"));
    let mut back = dial(&served, &claim["slot"], &claim["seat"])
        .await
        .expect("the old seat again");
    joined(&mut new).await;
    joined(&mut back).await;
    assert_eq!(
        dial(&served, &claim["slot"], &made["slot"]).await.err(),
        Some(404),
        "a wrong seat"
    );
}

#[tokio::test]
async fn a_move_past_its_bytes_closes_both_sockets() {
    let (state, _path) = temp_state("move_relay_cap").await;
    let limits = crate::limits::Limits::load(&|name| {
        (name == "DEVICE_MOVE_RELAY_ANON_MIB").then(|| "1".to_string())
    })
    .expect("limits");
    let state = state.with_limits(Arc::new(limits));
    let served = serve(&state).await;
    let (_, made) = post(&served, "/move/slots", "10.1.0.1", json!({})).await;
    let (_, claim) = post(
        &served,
        "/move/claims",
        "10.2.0.1",
        json!({ "slot": made["slot"] }),
    )
    .await;
    assert_eq!(claim["limit_bytes"], json!(1024 * 1024));
    let mut new = dial(&served, &made["slot"], &made["seat"])
        .await
        .expect("new");
    let mut old = dial(&served, &claim["slot"], &claim["seat"])
        .await
        .expect("old");
    joined(&mut new).await;
    joined(&mut old).await;
    let reader = tokio::spawn(async move {
        let mut seen = 0;
        while seen < 16 * 64 * 1024 {
            match next(&mut old).await {
                Got::Bytes(b) => seen += b.len(),
                Got::Closed(c) => return (seen, c, None),
                Got::Text(_) => {}
            }
        }
        (seen, None, Some(old))
    });
    for _ in 0..16 {
        new.send(T::Binary(vec![0u8; 64 * 1024].into()))
            .await
            .expect("within limit");
    }
    let (seen, early, old) = reader.await.expect("read");
    assert!(early.is_none(), "closed early: {early:?}");
    assert_eq!(seen, 16 * 64 * 1024);
    let mut old = old.expect("still open at the limit");
    let _ = new.send(T::Binary(vec![0u8; 64 * 1024].into())).await;
    let closed = loop {
        match next(&mut old).await {
            Got::Closed(c) => break c,
            Got::Bytes(_) | Got::Text(_) => {}
        }
    };
    let (code, reason) = closed.expect("a close frame");
    assert_eq!(code, 4008);
    assert_eq!(
        serde_json::from_str::<Value>(&reason).expect("json"),
        json!({"type": "closed", "reason": "limit"})
    );
    assert!(matches!(next(&mut new).await, Got::Closed(Some((4008, _)))));
}

#[tokio::test]
async fn moves_off_refuse_codes_claims_and_the_relay() {
    let (state, _path) = temp_state("move_relay_off").await;
    let served = serve(&state).await;
    let (_, made) = post(&served, "/move/slots", "10.1.0.1", json!({})).await;
    site_sets(&state, json!({"device_move": false})).await;
    crate::api::Settings::forget(&state.db);
    let (status, body) = post(&served, "/move/slots", "10.1.0.1", json!({})).await;
    assert_eq!(status, 404);
    assert_eq!(
        body["reason"],
        json!({"kind": "off_site", "control": "device_move"})
    );
    let (status, _) = post(
        &served,
        "/move/claims",
        "10.2.0.1",
        json!({ "slot": made["slot"] }),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        dial(&served, &made["slot"], &made["seat"]).await.err(),
        Some(404)
    );
    let (status, body) = post(&served, "/move/claims", "10.2.0.1", json!({})).await;
    assert_eq!(
        (status, body["reason"]["kind"].clone()),
        (404, json!("off_site"))
    );
}

#[tokio::test]
async fn codes_from_one_network_are_counted_by_the_hour() {
    let (state, _path) = temp_state("move_relay_rate").await;
    let served = serve(&state).await;
    for n in 0..20 {
        let (status, _) = post(&served, "/move/slots", &format!("2001:db8::{n}"), json!({})).await;
        assert_eq!(status, 200, "{n}");
    }
    let (status, body) = post(&served, "/move/slots", "2001:db8::ff", json!({})).await;
    assert_eq!(status, 429, "one /64 is one network");
    assert_eq!(body["reason"]["kind"], json!("rate"));
    let (status, _) = post(&served, "/move/slots", "2001:db9::1", json!({})).await;
    assert_eq!(status, 200);
}
