use super::*;
use crate::api::test_util::{done, temp_state};
use crate::instance::Instance;
use tokio::time::timeout;

#[test]
fn only_local_channel_frames_cross_a_link() {
    for msg in [
        json!({"type":"auth","token":"x"}),
        json!({"type":"subscribe","servers":["other"]}),
        json!({"type":"remote","host":"other","channel_id":7,"msg":{}}),
        json!({"type":"voice_join","channel_id":8}),
        json!({"type":"typing","scope":"t7"}),
        json!({"type":"typing_stop","scope":"d7"}),
        json!({"type":"rtc_signal","channel_id":7,"dm_id":5,"to":"bob","payload":{}}),
    ] {
        assert!(channel_msg(7, &msg).is_none(), "{msg}");
    }
    for msg in [
        json!({"type":"typing","scope":"c7"}),
        json!({"type":"voice_join","channel_id":7}),
        json!({"type":"rtc_signal","channel_id":7,"to":"bob","payload":{}}),
    ] {
        assert!(channel_msg(7, &msg).is_some(), "{msg}");
    }
}

#[test]
fn gap_or_restart_requests_a_reset_and_duplicates_are_noops() {
    let request = |epoch, seq| pb::PushRequest {
        stream: vec![2; 16],
        epoch,
        resync: seq == 0,
        items: if seq == 0 {
            vec![]
        } else {
            vec![pb::Item {
                seq,
                event: br#"{"type":"changed","channel_id":7}"#.to_vec(),
                to: vec![vec![3; 8]],
            }]
        },
    };
    let mut cursor = Cursor::default();
    let mut delivered = 0;
    for (epoch, seq, gap) in [
        (1, 1, true),
        (1, 0, false),
        (1, 1, false),
        (1, 1, false),
        (1, 3, true),
        (2, 0, false),
        (1, 2, true),
        (2, 1, false),
    ] {
        let reply = cursor
            .accept(request(epoch, seq), |_| {
                delivered += 1;
                true
            })
            .ok()
            .unwrap();
        assert_eq!(reply.unknown_epoch, gap);
    }
    assert_eq!(delivered, 4);
}

#[tokio::test]
async fn signed_push_reaches_only_the_holder_scoped_connection() {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use rchat_fed::call::{Call, sign_call};
    use tower::ServiceExt;
    let (a, ap) = temp_state("stream_a").await;
    let (h, hp) = temp_state("stream_h").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member.example"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder.example"));
    let signer = crate::fed::tests::introduce(&h, &a).await;
    let conn = vec![4u8; 8];
    let mut own = a.hub.open(
        1,
        &[
            Topic::Remote(door::target("holder.example", &conn)),
            Topic::Remote("holder.example".into()),
        ]
        .into_iter()
        .collect(),
    );
    let mut other = a.hub.open(
        2,
        &[Topic::Remote(door::target("other.example", &conn))]
            .into_iter()
            .collect(),
    );
    for seq in [0, 1, 1, 3] {
        let body = pb::PushRequest {
            stream: vec![3; 16],
            epoch: 1,
            resync: seq == 0,
            items: if seq == 0 {
                vec![]
            } else {
                vec![pb::Item {
                    seq,
                    event: codec::encode_event(
                        Payload::Protobuf,
                        &json!({"type":"changed","channel_id":7}),
                        media::encode_event,
                    )
                    .unwrap()
                    .0,
                    to: vec![conn.clone()],
                }]
            },
        }
        .encode_to_vec();
        let signed = sign_call(
            &signer,
            &Call {
                aud: "https://member.example",
                method: PUSH,
                body: &body,
                now: a.clock.unix(),
                jti: rchat_crypto::random::array().unwrap(),
                stamp: &[],
            },
        );
        let req = Request::post(format!("/fed{PUSH}"))
            .header(header::AUTHORIZATION, signed.authorization)
            .header(header::CONTENT_TYPE, "application/proto")
            .body(Body::from(body))
            .unwrap();
        let res = crate::fed::routes(a.clone()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let reply: pb::PushResponse =
            pb::decode(&to_bytes(res.into_body(), BODY).await.unwrap(), BODY).unwrap();
        assert_eq!(reply.unknown_epoch, seq == 3);
    }
    for channel in [0, 7] {
        let item = timeout(Duration::from_secs(1), own.rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(&item.ev, WsEvent::Remote { channel_id, .. } if *channel_id==channel));
        let client = serde_json::to_value(&item.ev).unwrap();
        assert!(client.get("target").is_none());
    }
    assert!(own.rx.try_recv().is_err() && other.rx.try_recv().is_err());
    a.hub.close(1);
    a.hub.close(2);
    done(a, ap).await;
    done(h, hp).await;
}

#[tokio::test]
async fn leaving_refreshes_only_the_account_that_left() {
    let (state, path) = temp_state("stream_leave").await;
    let mut mine = state
        .hub
        .open(1, &[Topic::User("alice".into())].into_iter().collect());
    let mut other = state.hub.open(
        2,
        &[
            Topic::User("bob".into()),
            Topic::Remote("holder.example".into()),
        ]
        .into_iter()
        .collect(),
    );
    membership_changed(&state, "holder.example", "alice");
    let event = timeout(Duration::from_secs(1), mine.rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&event.ev,WsEvent::Remote{host,channel_id:0,ev,..} if host == "holder.example" && ev["type"]=="resync")
    );
    assert!(!serde_json::to_string(&event.ev).unwrap().contains("alice"));
    assert!(other.rx.try_recv().is_err());
    state.hub.close(1);
    state.hub.close(2);
    done(state, path).await;
}

#[tokio::test]
async fn malformed_batch_delivers_nothing_and_rejects_local_only_events() {
    let (state, path) = temp_state("stream_batch").await;
    let host = "holder.example";
    let id = vec![1u8; 8];
    let mut own = state.hub.open(
        1,
        &[Topic::Remote(door::target(host, &id))]
            .into_iter()
            .collect(),
    );
    let events = [
        pb::Item {
            seq: 1,
            to: vec![id.clone()],
            event: br#"{"type":"changed","channel_id":7}"#.to_vec(),
        },
        pb::Item {
            seq: 2,
            to: vec![id],
            event: br#"{"type":"sessions_changed","channel_id":7}"#.to_vec(),
        },
    ];
    assert!(!door::deliver(&state, host, Delivery::Items(&events)));
    assert!(own.rx.try_recv().is_err());
    state.hub.close(1);
    done(state, path).await;
}

#[tokio::test]
async fn a_batch_spends_one_unit_per_frame_per_member_and_host() {
    use crate::limits::Limits;
    let (state, path) = temp_state("stream_frame_quota").await;
    let state = state.with_limits(std::sync::Arc::new(Limits {
        fed_servers_calls_per_host_minute: 4,
        fed_relay_calls_per_account_minute: 2,
        ..Default::default()
    }));
    let batch = |user: &str, count| pb::RealtimeRequest {
        frames: (0..count)
            .map(|_| pb::Frame {
                username: user.into(),
                conn: vec![1; 8],
                msg: br#"{"channel":7,"msg":{"type":"keep"}}"#.to_vec(),
            })
            .collect(),
    };
    let origin = Peer(peers::origin("origin.example").unwrap());
    let other = Peer(peers::origin("second.example").unwrap());
    assert!(quota(&state, &origin, &batch("alice", 2)).await.is_ok());
    assert_eq!(
        quota(&state, &origin, &batch("alice", 1))
            .await
            .unwrap_err()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(quota(&state, &origin, &batch("bob", 1)).await.is_ok());
    assert_eq!(
        quota(&state, &origin, &batch("carol", 1))
            .await
            .unwrap_err()
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(quota(&state, &other, &batch("alice", 1)).await.is_ok());
    done(state, path).await;
}

#[test]
fn restricted_media_uses_the_same_verified_channel_in_both_envelopes() {
    let request = Command {
        channel: 7,
        msg: json!({"type":"voice_sfu","channel_id":7,"link":"1234567890abcdef",
            "camera":false,"screen":true,"frame":{"type":"join","sdp":"v=0\r\n"}}),
    };
    let bytes = request
        .encode(Payload::Protobuf, media::encode_command)
        .unwrap();
    let (_, received) = Command::decode(&bytes, media::decode_command).unwrap();
    assert_eq!(received.msg, request.msg);
    let mut wrong = pb::RelayCommand::decode(bytes.as_slice()).unwrap();
    wrong.channel = 8;
    assert!(Command::decode(&wrong.encode_to_vec(), media::decode_command).is_none());

    let ready = json!({"type":"voice_sfu","server":"club","channel_id":7,"ready":true});
    let (bytes, _) = codec::encode_event(Payload::Protobuf, &ready, media::encode_event).unwrap();
    assert_eq!(
        codec::decode_event(&bytes, media::decode_event).unwrap().0,
        ready
    );
    let mut wrong = pb::RelayEvent::decode(bytes.as_slice()).unwrap();
    wrong.channel_id = 8;
    assert!(codec::decode_event(&wrong.encode_to_vec(), media::decode_event).is_none());
}
