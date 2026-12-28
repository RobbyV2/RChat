use super::*;
use crate::sfu::subscriptions::{Source, Subscription};
use serde_json::json;

fn packet(body: Body) -> Packet {
    Packet {
        from: 7,
        seat: "a".repeat(32),
        seq: if matches!(body, Body::Open(_)) { 0 } else { 1 },
        at: 900,
        body,
    }
}

fn roundtrip(body: Body) -> Body {
    let bytes = packet(body).encode();
    let decoded = Packet::decode(&bytes).expect("typed worker packet");
    assert!(decoded.valid(11, 901));
    assert_eq!(decoded.from, 7);
    assert_eq!(decoded.seat, "a".repeat(32));
    assert_eq!(decoded.at, 900);
    assert_eq!(decoded.encode(), bytes);
    Packet::decode(&bytes).unwrap().body
}

#[test]
fn worker_open_has_only_a_session_handle_and_the_admitted_target() {
    for target in [
        SfuTarget::Voice { channel_id: 9 },
        SfuTarget::Dm { dm_id: 8 },
        SfuTarget::P2p { rid: [11; 32] },
    ] {
        let body = roundtrip(Body::Open(Open {
            handle: "1".repeat(32),
            uid: 3,
            target: target.clone(),
            offer: "offer".into(),
            subscriptions: true,
        }));
        let Body::Open(Open {
            handle,
            uid,
            target: received,
            offer,
            subscriptions,
        }) = body
        else {
            panic!("worker open")
        };
        assert_eq!(handle, "1".repeat(32));
        assert_eq!(uid, 3);
        assert_eq!(received, target);
        assert_eq!(offer, "offer");
        assert!(subscriptions);
    }
}

#[test]
fn all_worker_controls_preserve_their_fields_and_direction() {
    let binding = Binding {
        sid: 7,
        track: "audio".into(),
        mid: "0".into(),
    };
    let offer = Body::Command(Control::Offer("sdp".into(), vec![binding]));
    assert!(
        matches!(roundtrip(offer), Body::Command(Control::Offer(sdp, bindings))
        if sdp == "sdp" && bindings.len() == 1 && bindings[0].sid == 7 && bindings[0].mid == "0")
    );
    assert!(
        matches!(roundtrip(Body::Command(Control::Answer("sdp".into()))), Body::Command(Control::Answer(sdp)) if sdp=="sdp")
    );
    assert!(matches!(
        roundtrip(Body::Command(Control::Refresh)),
        Body::Command(Control::Refresh)
    ));
    assert!(matches!(
        roundtrip(Body::Command(Control::Leave)),
        Body::Command(Control::Leave)
    ));
    for layers in [
        Layers::parse(None, None, None),
        Layers::parse(
            Some(&json!(0)),
            Some(&json!("off")),
            Some(&json!([{"sid":7,"q":"m","screen":true}])),
        ),
        Layers::parse(Some(&json!(-1)), Some(&json!("invalid")), Some(&json!({}))),
    ] {
        assert!(
            matches!(roundtrip(Body::Command(Control::Layers(layers.clone()))), Body::Command(Control::Layers(received)) if received == layers)
        );
    }
}

#[test]
fn worker_replies_and_every_publication_type_reach_the_edge_as_signals() {
    assert!(
        matches!(roundtrip(Body::Response(Reply::Joined(7, "answer".into()))), Body::Response(Reply::Joined(7, sdp)) if sdp=="answer")
    );
    assert!(matches!(
        roundtrip(Body::Response(Reply::Refreshed)),
        Body::Response(Reply::Refreshed)
    ));
    assert!(matches!(
        roundtrip(Body::Response(Reply::Left)),
        Body::Response(Reply::Left)
    ));
    let event = |signal: Signal| {
        assert!(
            matches!(roundtrip(Body::Response(Reply::Event(signal.clone()))), Body::Response(Reply::Event(received)) if received==signal)
        );
    };
    for reason in [
        Refusal::NotFound,
        Refusal::Full,
        Refusal::CallFull,
        Refusal::BadOffer,
        Refusal::TooMany,
    ] {
        assert!(
            matches!(roundtrip(Body::Response(Reply::Rejected(reason))), Body::Response(Reply::Rejected(r)) if r==reason)
        );
        event(Signal::Error(reason));
    }
    event(Signal::Offer("offer".into()));
    event(Signal::Answer("answer".into()));
    event(Signal::Peer {
        sid: 8,
        user: None,
        subscriptions: true,
    });
    event(Signal::Gone { sid: 8 });
    let tracks = [
        Source::Audio,
        Source::Camera,
        Source::Screen,
        Source::ScreenAudio,
    ]
    .into_iter()
    .enumerate()
    .map(|(mid, source)| Subscription {
        sid: 7,
        track: mid.to_string(),
        source,
    })
    .collect();
    event(Signal::Subscriptions(tracks));
}

#[test]
fn unknown_codes_or_missing_worker_fields_cannot_select_a_default() {
    for body in [
        None,
        Some(Wire::Rejected(0)),
        Some(Wire::Error(999)),
        Some(Wire::Open(pb::Open::default())),
        Some(Wire::Layers(pb::LayerUpdate::default())),
    ] {
        let data = pb::WorkerPacket {
            body,
            ..Default::default()
        }
        .encode_to_vec();
        assert!(Packet::decode(&data).is_none());
    }
}
