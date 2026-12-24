use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as T;

use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{
    AT, DEVICE_A, DEVICE_B, Served, Who, general, get, serve, sign_up, store, turn_on,
};
use crate::state::AppState;

type Client =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const WAIT: Duration = Duration::from_secs(20);

async fn started(tag: &str) -> (AppState, std::path::PathBuf, Served) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    state.trust.set_rent_every(Duration::from_millis(50));
    turn_on(&state).await;
    let served = serve(&state).await;
    (state, path, served)
}

/// A socket from `who`, before its first frame.
async fn dial(served: &Served, who: &Who) -> Client {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{}/ws", served.addr)
        .into_client_request()
        .expect("request");
    let headers = req.headers_mut();
    headers.insert("x-forwarded-for", who.from.parse().expect("header"));
    headers.insert("user-agent", who.agent.parse().expect("header"));
    if let Some(id) = who.client {
        headers.insert("x-trust-client", id.parse().expect("header"));
    }
    tokio_tungstenite::connect_async(req).await.expect("dial").0
}

/// A socket from `who`, signed in with its session (if any) and the trust token `trust`.
async fn open(served: &Served, who: &Who, trust: Option<&str>) -> Client {
    let mut ws = dial(served, who).await;
    let first = json!({"type": "auth", "token": who.bearer, "trust": trust});
    ws.send(T::text(first.to_string())).await.expect("auth");
    ws
}

/// The next frame whose type is `kind`, or the close code when the socket closes first.
async fn next_of(ws: &mut Client, kind: &str) -> Result<Value, u16> {
    let until = tokio::time::Instant::now() + WAIT;
    loop {
        match tokio::time::timeout_at(until, ws.next()).await {
            Err(_) => panic!("no {kind} frame"),
            Ok(Some(Ok(T::Text(text)))) => {
                let frame: Value = serde_json::from_str(&text).expect("json");
                if frame["type"] == kind {
                    return Ok(frame);
                }
            }
            Ok(Some(Ok(T::Close(frame)))) => return Err(frame.map_or(1005, |f| f.code.into())),
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(_)) | None) => return Err(1006),
        }
    }
}

async fn remaining(served: &Served, who: &Who) -> u64 {
    let status = get(served, who, "/pow/status").await;
    status.body["token"]["remaining"]
        .as_u64()
        .expect("remaining")
}

#[tokio::test]
async fn a_socket_without_a_token_is_told_why_and_closed_with_4029() {
    let (state, path, served) = started("ws_trust_refused").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let mut ws = open(&served, &guest, None).await;
    let refused = next_of(&mut ws, "error").await.expect("error frame");
    assert_eq!(refused["reason"]["kind"], "trust_required");
    assert_eq!(next_of(&mut ws, "never").await, Err(4029));
    let mut forged = open(&served, &guest, Some("t1.1.e30.AAAAAAAAAAAAAAAAAAAAAA")).await;
    assert!(next_of(&mut forged, "error").await.is_ok());
    done(state, path).await;
}

#[tokio::test]
async fn a_browser_guest_names_its_client_id_in_the_first_frame() {
    let (state, path, served) = started("ws_trust_browser").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let token = general(&served, &guest).await;
    let browser = Who {
        client: None,
        ..guest
    };
    for (client, answer) in [
        (Some(DEVICE_A), "guest_name"),
        (Some(DEVICE_B), "error"),
        (None, "error"),
    ] {
        let mut ws = dial(&served, &browser).await;
        let first = json!({"type": "auth", "trust": token, "client": client});
        ws.send(T::text(first.to_string())).await.expect("auth");
        assert!(next_of(&mut ws, answer).await.is_ok(), "{client:?}");
    }
    done(state, path).await;
}

#[tokio::test]
async fn a_socket_pays_five_at_sign_in_and_one_per_five_minutes_open() {
    let (state, path, served) = started("ws_trust_rent").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let token = general(&served, &guest).await;
    let held = guest.with(&token);
    let mut ws = open(&served, &guest, Some(&token)).await;
    assert!(next_of(&mut ws, "guest_name").await.is_ok());
    assert_eq!(remaining(&served, &held).await, 3000 - 5);
    state.clock.advance(299);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(remaining(&served, &held).await, 3000 - 5);
    state.clock.advance(1);
    let deadline = tokio::time::Instant::now() + WAIT;
    while remaining(&served, &held).await != 3000 - 6 {
        assert!(tokio::time::Instant::now() < deadline, "no rent");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    state.clock.advance(600);
    let deadline = tokio::time::Instant::now() + WAIT;
    while remaining(&served, &held).await != 3000 - 8 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no rent for two periods"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    done(state, path).await;
}

#[tokio::test]
async fn a_socket_whose_token_runs_out_is_warned_renews_or_is_asked_to_reconnect() {
    let (state, path, served) = started("ws_trust_low").await;
    store(&state, &[("pow_guest_budget", "10")]).await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let token = general(&served, &guest).await;
    let mut ws = open(&served, &guest, Some(&token)).await;
    assert!(next_of(&mut ws, "guest_name").await.is_ok());
    assert_eq!(remaining(&served, &guest.with(&token)).await, 5);
    state.clock.advance(900);
    assert!(
        next_of(&mut ws, "trust_low").await.is_ok(),
        "past four fifths"
    );
    let fresh = general(&served, &guest).await;
    ws.send(T::text(
        json!({"type": "trust", "trust": "not a token"}).to_string(),
    ))
    .await
    .expect("bad renewal");
    ws.send(T::text(
        json!({"type": "trust", "trust": fresh}).to_string(),
    ))
    .await
    .expect("renewal");
    state.clock.advance(1500);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let renewed = guest.with(&fresh);
    assert!(
        remaining(&served, &renewed).await < 10,
        "rent moved to the new token"
    );

    let third = general(&served, &guest).await;
    let mut late = open(&served, &guest, Some(&third)).await;
    assert!(next_of(&mut late, "guest_name").await.is_ok());
    state.clock.advance(3600 + 60);
    assert!(next_of(&mut late, "trust_low").await.is_ok());
    state.clock.advance(600);
    let reconnect = next_of(&mut late, "reconnect").await.expect("reconnect");
    assert!(reconnect["after_ms"].as_u64().expect("after") <= 30_000);
    assert_eq!(next_of(&mut late, "never").await, Err(4029));
    done(state, path).await;
}

#[tokio::test]
async fn a_guest_pays_one_per_server_it_subscribes_to() {
    let (state, path, served) = started("ws_trust_subscribe").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let token = general(&served, &guest).await;
    let held = guest.with(&token);
    let mut ws = open(&served, &guest, Some(&token)).await;
    assert!(next_of(&mut ws, "guest_name").await.is_ok());
    let before = remaining(&served, &held).await;
    ws.send(T::text(
        json!({"type": "subscribe", "servers": ["rchat", "other", "third"]}).to_string(),
    ))
    .await
    .expect("subscribe");
    let deadline = tokio::time::Instant::now() + WAIT;
    while remaining(&served, &held).await != before - 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no subscribe charge"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    done(state, path).await;
}

#[tokio::test]
async fn nothing_is_asked_of_a_socket_while_proof_of_work_is_off_or_of_an_exempt_account() {
    let (state, path, served) = started("ws_trust_off").await;
    let session = sign_up(&served, "192.0.2.1", "oak").await;
    let account = Who::account("192.0.2.1", &session);
    store(&state, &[("pow", "0")]).await;
    let mut ws = open(&served, &account, None).await;
    state.clock.advance(3600);
    tokio::time::sleep(Duration::from_millis(300)).await;
    ws.send(T::Ping(Default::default()))
        .await
        .expect("still open");
    store(
        &state,
        &[("pow", "1"), ("pow_exempt_ranges", "192.0.2.0/24")],
    )
    .await;
    let mut exempt = open(&served, &account, None).await;
    exempt
        .send(T::text(
            json!({"type": "viewing", "server": null}).to_string(),
        ))
        .await
        .expect("open");
    tokio::time::sleep(Duration::from_millis(300)).await;
    exempt
        .send(T::Ping(Default::default()))
        .await
        .expect("still open");
    done(state, path).await;
}
