use super::*;
use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Redirect, Response},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Cursor,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;
use tokio_util::io::ReaderStream;

const SENDER: &str = "@garden:example.org";
const ROOM: &str = "!garden/a%2F?x#y:example.org";
const TEXT: &str = "  First line\n\n\"Hello\" 🌱 @room\n";
const TXN: &str = "post/123?%#";

fn account() -> Response {
    Json(json!({"user_id": SENDER, "device_id": "123"})).into_response()
}

fn state() -> Value {
    json!([
        {"room_id": ROOM, "type": "m.room.create", "state_key": "",
         "sender": "@other:example.org", "content": {"room_version": "11"}},
        {"room_id": ROOM, "type": "m.room.member", "state_key": SENDER, "sender": SENDER,
         "content": {"membership": "join", "displayname": "Garden"}, "unsigned": {"age": 10}}
    ])
}

struct Call {
    route: String,
    authorized: bool,
    json: bool,
    body: Bytes,
}

async fn publish(script: Vec<Response>) -> (Result<(), &'static str>, Vec<Call>) {
    let replies = Arc::new(Mutex::new(VecDeque::from(script)));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let record = calls.clone();
    let app = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            record.lock().unwrap().push(Call {
                route: format!("{method} {uri}"),
                authorized: headers
                    .get(AUTHORIZATION)
                    .is_some_and(|h| h == "Bearer fixture"),
                json: headers
                    .get(CONTENT_TYPE)
                    .is_some_and(|h| h == "application/json"),
                body,
            });
            let reply = replies.lock().unwrap().pop_front();
            async move { reply.unwrap_or_else(|| StatusCode::BAD_REQUEST.into_response()) }
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let result = send(&http, &url, SENDER, "fixture", ROOM, TEXT, TXN).await;
    server.abort();
    let calls = std::mem::take(&mut *calls.lock().unwrap());
    (result, calls)
}

#[test]
fn only_full_senders_and_room_ids_are_accepted() {
    assert!(validate(SENDER, "!garden:example.org").is_ok());
    assert!(validate(SENDER, &format!("!{}", "a".repeat(43))).is_ok());
    for sender in ["garden", "@garden", "@:example.org", "@garden:"] {
        assert!(validate(sender, ROOM).is_err());
    }
    for room in [
        "#garden:example.org",
        "!",
        "!:example.org",
        "!garden:",
        "!bad\nid",
    ] {
        assert!(validate(SENDER, room).is_err());
    }
}

#[tokio::test]
async fn exact_text_and_transaction_are_reused_without_discovery_or_joining() {
    for _ in 0..2 {
        let (result, calls) = publish(vec![
            account(),
            Json(state()).into_response(),
            Json(json!({"event_id": "$accepted"})).into_response(),
        ])
        .await;
        result.unwrap();
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|c| c.authorized));
        assert_eq!(calls[0].route, "GET /_matrix/client/v3/account/whoami");
        let room = "/_matrix/client/v3/rooms/!garden%2Fa%252F%3Fx%23y:example.org";
        assert_eq!(calls[1].route, format!("GET {room}/state"));
        assert!(calls[0].body.is_empty() && calls[1].body.is_empty());
        assert_eq!(
            calls[2].route,
            format!("PUT {room}/send/m.room.message/post%2F123%3F%25%23")
        );
        assert!(calls[2].json);
        assert_eq!(
            serde_json::from_slice::<Value>(&calls[2].body).unwrap(),
            json!({"msgtype":"m.text", "body":TEXT, "m.mentions":{}})
        );
    }
}

#[tokio::test]
async fn mismatched_guest_and_ambiguous_accounts_stop_before_room_access() {
    for response in [
        Json(json!({"user_id":"@Garden:example.org"})).into_response(),
        Json(json!({"user_id":SENDER,"is_guest":true})).into_response(),
        Json(json!({"user_id":SENDER,"errcode":"M_FORBIDDEN"})).into_response(),
        Json(json!([SENDER, false])).into_response(),
        r#"{"user_id":"@other:example.org","user_id":"@garden:example.org"}"#.into_response(),
        Redirect::temporary("/elsewhere").into_response(),
    ] {
        let (result, calls) = publish(vec![response]).await;
        assert_eq!(result, Err(ACCOUNT));
        assert_eq!(calls.len(), 1);
    }
}

#[tokio::test]
async fn any_encryption_event_blocks_plaintext_even_if_redacted() {
    for (key, content) in [("", json!({})), ("other", json!({"algorithm":"unknown"}))] {
        let mut events = state();
        events.as_array_mut().unwrap().push(json!({
            "type":"m.room.encryption", "state_key":key, "room_id":ROOM,
            "sender":SENDER, "content":content
        }));
        let (result, calls) = publish(vec![account(), Json(events).into_response()]).await;
        assert_eq!(result, Err(ENCRYPTED));
        assert_eq!(calls.len(), 2);
    }
}

#[test]
fn state_requires_one_creation_and_exact_joined_membership_in_one_room() {
    let [create, member] = serde_json::from_value::<[Value; 2]>(state()).unwrap();
    for invalid in [
        json!([]),
        json!([create]),
        json!([member]),
        json!([create, member, member]),
        json!([create, create, member]),
    ] {
        let events = serde_json::from_value::<Vec<StateEvent>>(invalid).unwrap();
        assert_eq!(check_state(&events, ROOM, SENDER), Err(STATE));
    }
    for (field, value) in [
        ("room_id", json!("!other:example.org")),
        ("sender", json!("@other:example.org")),
        ("state_key", json!("@other:example.org")),
        ("content", json!({"membership":"invite"})),
        ("content", json!({"membership":"leave"})),
        ("content", json!({})),
    ] {
        let mut events = state();
        events[1][field] = value;
        let events = serde_json::from_value::<Vec<StateEvent>>(events).unwrap();
        assert_eq!(check_state(&events, ROOM, SENDER), Err(STATE));
    }
}

#[tokio::test]
async fn ambiguous_partial_or_oversized_state_never_reaches_the_send_endpoint() {
    let state = state().to_string();
    let oversized = format!("{state}{}", " ".repeat(1024 * 1024));
    for response in [
        (
            StatusCode::NOT_FOUND,
            Json(json!({"errcode":"M_NOT_FOUND"})),
        )
            .into_response(),
        (StatusCode::PARTIAL_CONTENT, state.clone()).into_response(),
        ([(CONTENT_RANGE, "bytes 0-9/100")], state.clone()).into_response(),
        state
            .replace(
                r#""membership":"join""#,
                r#""membership":"leave","membership":"join""#,
            )
            .into_response(),
        state
            .replace(
                r#""type":"m.room.create""#,
                r#""type":"m.room.encryption","type":"m.room.create""#,
            )
            .into_response(),
        oversized.clone().into_response(),
        Body::from_stream(ReaderStream::new(Cursor::new(oversized))).into_response(),
    ] {
        let (result, calls) = publish(vec![account(), response]).await;
        assert_eq!(result, Err(STATE));
        assert_eq!(calls.len(), 2);
    }
}

#[tokio::test]
async fn delivery_requires_a_direct_success_and_event_id_without_fallback() {
    for response in [
        Redirect::temporary("/elsewhere").into_response(),
        (StatusCode::FORBIDDEN, "server detail").into_response(),
        Json(json!({})).into_response(),
        Json(json!({"event_id":"$"})).into_response(),
        Json(json!({"event_id":"invalid"})).into_response(),
        Json(json!({"event_id":"$event","errcode":"M_FORBIDDEN"})).into_response(),
        Json(json!(["$event"])).into_response(),
    ] {
        let (result, calls) =
            publish(vec![account(), Json(state()).into_response(), response]).await;
        assert_eq!(result, Err(UNCONFIRMED));
        assert_eq!(calls.len(), 3);
    }
}
