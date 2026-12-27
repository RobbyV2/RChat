//! In-memory Logos Delivery REST emulator. A test build never executes
//! the network request, even if operator settings are present.
use super::*;
use axum::http::Method;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Exchange = (Method, String, Option<Value>);
type Replies = std::collections::VecDeque<(StatusCode, Vec<u8>)>;

#[derive(Clone, Default)]
pub(super) struct Emulator {
    calls: Arc<Mutex<Vec<Exchange>>>,
    replies: Arc<Mutex<Replies>>,
}

impl Emulator {
    pub(super) fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<(StatusCode, Vec<u8>), ApiError> {
        let body = body.map(|b| serde_json::from_slice::<Value>(&b).unwrap());
        self.calls
            .lock()
            .unwrap()
            .push((method, path.to_owned(), body.clone()));
        if let Some(reply) = self.replies.lock().unwrap().pop_front() {
            return Ok(reply);
        }
        let response = match path {
            "/filter/v2/subscriptions" => {
                json!({"requestId":body.unwrap()["requestId"],"statusDesc":"OK"})
            }
            "/lightpush/v3/message" => json!({"relayPeerCount":1}),
            s if s.starts_with("/filter/v2/messages/") => json!([]),
            _ => panic!("unexpected REST operation"),
        };
        Ok((StatusCode::OK, serde_json::to_vec(&response).unwrap()))
    }
}

#[test]
fn private_operator_entries_only() {
    let valid = r#"[{"name":"studio","uid":42,"port":8645,"cluster":66,"shard":0}]"#;
    let cfg = Config::parse(valid).unwrap();
    assert_eq!(cfg.choices(42).len(), 1);
    assert!(cfg.choices(43).is_empty());
    assert!(cfg.chosen(43, &cfg.choices(42)[0]).is_err());
    assert!(!format!("{cfg:?}").contains("studio"));
    for (key, bad) in [
        ("66", "1"),
        ("8645", "0"),
        ("42", "0"),
        ("studio", "https://public.test"),
        ("\"shard\":0", "\"shard\":1024"),
    ] {
        assert!(Config::parse(&valid.replace(key, bad)).is_err());
    }
}

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rchat_mesh::body::{Message, Prepared};
use rchat_mesh::frame::EPOCH_UNIX;
use rchat_mesh::keys::{KeyId, Reader, Scope, room_mesh_topic};
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store};

const NOW: u64 = EPOCH_UNIX + 3 * 86400 + 720;

struct Reservation;
impl Store for Reservation {
    fn reserve(
        &mut self,
        _: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        update(Some(111), None)
    }
}

// Use the real encrypted P2P frame codec with a single test reservation.
fn sealed() -> (Reader, WakuFrame) {
    let reader = Reader::room(
        &[11; 32],
        &[12; 32],
        &Scope::parse("p:local:room").unwrap(),
        3,
    );
    let at = reader.address();
    let node = Node::connected(true, Some(false), 30).unwrap();
    let make = Send {
        node: &node,
        reader: &reader,
        authority: Authority::Room,
        highest_accepted: None,
        now_unix: NOW,
    };
    let text = Message::Text {
        reply: None,
        text: "private radio text".into(),
    };
    let bytes = make
        .seal(&Prepared::new(&text, true).unwrap(), &mut Reservation)
        .unwrap();
    let frame = WakuFrame {
        topic: room_mesh_topic(at.route, at.day),
        payload: STANDARD.encode(bytes),
    };
    (reader, frame)
}

impl Emulator {
    fn answer(&self, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .push_back((StatusCode::OK, serde_json::to_vec(&body).unwrap()));
    }
}

#[tokio::test]
async fn private_filter_and_lightpush_round_trip_only_the_sealed_frame() {
    use crate::api::test_util::{done, temp_state};
    let (mut state, path) = temp_state("waku_private").await;
    state.clock = crate::clock::Clock::fixed(NOW as i64);
    db::NewUser::plain("alice").add(&state.db).await;
    let user = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    let emulator = Emulator::default();
    state.waku = Config::isolated(user.uid, emulator.clone());
    let session = Session {
        user,
        token: "first-login".into(),
        created_at: NOW as i64,
    };
    for token in ["first-login", "another-login"] {
        sqlx::query("INSERT INTO tokens(token,username,created_at,last_used_at,session_id) VALUES($1,'alice',$2,$2,$3)")
            .bind(db::secret_key(token)).bind(state.clock.unix()).bind(token)
            .execute(&state.db).await.unwrap();
    }
    let auth = || AuthedSession(session.clone());
    let info = waku_nodes(State(state.clone()), auth())
        .await
        .unwrap()
        .0
        .nodes
        .pop()
        .unwrap();
    let (reader, packet) = sealed();
    let topic = packet.topic.clone();
    let request = |action: &str| WakuMeshRequest {
        node: info.clone(),
        handle: "ab".repeat(16),
        consent: action != "close",
        action: action.into(),
        topics: if action == "subscribe" {
            vec![topic.clone()]
        } else {
            vec![]
        },
        frame: (action == "push").then(|| WakuFrame {
            topic: topic.clone(),
            payload: packet.payload.clone(),
        }),
    };
    let call = |login, operation| waku_mesh(State(state.clone()), login, Json(operation));
    let mut changed = request("subscribe");
    changed.node.cluster = 1;
    assert!(call(auth(), changed).await.is_err());
    let mut off = request("subscribe");
    off.consent = false;
    assert!(call(auth(), off).await.is_err());
    assert!(call(auth(), request("push")).await.is_err());
    assert!(emulator.calls.lock().unwrap().is_empty());
    let _ = call(auth(), request("subscribe")).await.unwrap();
    let mut other = auth();
    other.0.token = "another-login".to_owned();
    assert!(call(other, request("poll")).await.is_err());
    let _ = call(auth(), request("push")).await.unwrap();
    let _ = call(auth(), request("push")).await.unwrap();
    let pushed = {
        let calls = emulator.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, Method::POST);
        assert_eq!(calls[0].1, "/filter/v2/subscriptions");
        let filter = calls[0].2.as_ref().unwrap();
        assert_eq!(filter["contentFilters"], json!([topic]));
        assert_eq!(filter["pubsubTopic"], "/waku/2/rs/99/7");
        assert_eq!(calls[1].0, Method::POST);
        assert_eq!(calls[1].1, "/lightpush/v3/message");
        let send = calls[1].2.as_ref().unwrap();
        assert_eq!(
            send,
            &json!({"pubsubTopic":"/waku/2/rs/99/7","message":{
                "contentTopic":topic,"payload":packet.payload,"version":0,"ephemeral":true,"timestamp":NOW * 1_000_000_000
            }})
        );
        for text in ["alice", "first-login", "private radio text", "p:local:room"] {
            assert!(!send.to_string().contains(text));
        }
        send["message"].clone()
    };
    let mut wrong = pushed.clone();
    wrong["contentTopic"] = json!("/rchat/1/m-01234567-3/proto");
    emulator.answer(json!([pushed, wrong]));
    let frames = call(auth(), request("poll")).await.unwrap().0.frames;
    assert_eq!(frames.len(), 1);
    let mut bytes = STANDARD.decode(&frames[0].payload).unwrap();
    assert!(reader.open(&bytes).is_some());
    *bytes.last_mut().unwrap() ^= 1;
    assert!(reader.open(&bytes).is_none());
    sqlx::query("INSERT INTO settings(key,value) VALUES('mesh_uplink','0') ON CONFLICT(key) DO UPDATE SET value='0'").execute(&state.db).await.unwrap();
    assert!(call(auth(), request("push")).await.is_err());
    let _ = call(auth(), request("close")).await.unwrap();
    {
        let calls = emulator.calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[2].0, Method::GET);
        assert_eq!(
            calls[2].1,
            format!("/filter/v2/messages/{}", topic.replace('/', "%2F"))
        );
        assert!(calls[2].2.is_none());
        assert_eq!(calls[3].0, Method::DELETE);
        assert_eq!(calls[3].1, "/filter/v2/subscriptions");
        assert_eq!(
            calls[3].2.as_ref().unwrap()["contentFilters"],
            json!([topic])
        );
    }
    done(state, path).await;
}

#[tokio::test]
async fn rejects_false_receipts_redirects_oversize_responses_and_bad_frames() {
    let emu = Emulator::default();
    let mut client = rest::Client::new(8645, 66, 0).unwrap();
    client.emulator = Some(emu.clone());
    let (_, mut packet) = sealed();
    let now = rest::current(NOW as i64).unwrap();
    for reply in [
        json!({"relayPeerCount":0}),
        json!({"statusDesc":"OK"}),
        json!({"relayPeerCount":1,"statusDesc":"error"}),
    ] {
        emu.answer(reply);
        assert!(client.push(&packet, NOW as i64 * 1000).await.is_err());
    }
    emu.answer(json!({"requestId":"replayed","statusDesc":"OK"}));
    assert!(
        client
            .filter(std::slice::from_ref(&packet.topic), true)
            .await
            .is_err()
    );
    for reply in [
        (StatusCode::FOUND, b"[]".to_vec()),
        (StatusCode::OK, vec![b' '; 32769]),
    ] {
        emu.replies.lock().unwrap().push_back(reply);
        assert!(client.poll(&packet.topic, now).await.is_err());
    }
    assert!(!rest::topic_ok("/rchat/1/m-01234567-1/proto", now));
    assert!(!rest::topic_ok("/rchat/1/m-01234567-03/proto", now));
    assert!(!rest::topic_ok("/rchat/1/r-0123456789abcdef/proto", now));
    assert!(packet.check(now - 11).is_err());
    assert!(packet.check(now).is_ok());
    let mut bytes = STANDARD.decode(&packet.payload).unwrap();
    bytes[0] = 0x41;
    packet.payload = STANDARD.encode(bytes);
    assert!(packet.check(now).is_err());
}
