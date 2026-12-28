use super::*;
use pb::client_frame::Kind;
use serde::Deserialize;
use serde_json::{Value, json};

fn bytes(kind: Kind) -> Vec<u8> {
    pb::ClientFrame { kind: Some(kind) }.encode_to_vec()
}

#[test]
fn every_client_and_server_frame_matches_the_web_vectors() {
    let vectors: Value = serde_json::from_str(include_str!("frames.json")).unwrap();
    let commands = vectors["client"].as_array().unwrap();
    let events = vectors["server"].as_array().unwrap();
    assert_eq!((commands.len(), events.len()), (6, 8));
    for entry in commands {
        let wire = hex::decode(entry["hex"].as_str().unwrap()).unwrap();
        let legacy = ClientFrame::deserialize(&entry["frame"]).unwrap();
        assert!(
            ClientFrame::protobuf(&wire) == Some(legacy),
            "{}",
            entry["frame"]["type"]
        );
        let mut extended = wire;
        extended.extend_from_slice(&[0xf8, 0x01, 1]);
        assert!(ClientFrame::protobuf(&extended).is_some());
    }
    for entry in events {
        let frame = ServerFrame::deserialize(&entry["frame"]).unwrap();
        assert_eq!(hex::encode(frame.protobuf()), entry["hex"]);
    }
}

#[test]
fn malformed_targets_follow_the_same_denial_path_and_p2p_is_exactly_32_bytes() {
    for (target, expected) in [
        (None, None),
        (Some(pb::Target::default()), None),
        (
            Some(pb::Target {
                kind: Some(pb::target::Kind::Rid(vec![1; 31])),
            }),
            None,
        ),
        (
            Some(pb::Target {
                kind: Some(pb::target::Kind::Rid(vec![1; 33])),
            }),
            None,
        ),
        (
            Some(pb::Target {
                kind: Some(pb::target::Kind::Rid(vec![1; 32])),
            }),
            Some(SfuTarget::P2p { rid: [1; 32] }),
        ),
        (
            Some(pb::Target {
                kind: Some(pb::target::Kind::DmId(7)),
            }),
            Some(SfuTarget::Dm { dm_id: 7 }),
        ),
    ] {
        let join = bytes(Kind::Join(pb::Join {
            target,
            sdp: "v=0".into(),
            subscriptions: false,
        }));
        assert!(
            matches!(ClientFrame::protobuf(&join), Some(ClientFrame::Join { target, .. }) if target == expected)
        );
    }
    let invalid = json!({"type":"join","target":{"kind":"p2p","rid":"short"},"sdp":"v=0"});
    assert!(matches!(
        ClientFrame::deserialize(&invalid),
        Ok(ClientFrame::Join { target: None, .. })
    ));
}

#[test]
fn malformed_or_oversized_repeated_messages_do_not_reach_the_worker() {
    for bytes in [
        &[][..],
        &[0],
        &[0x0a, 0x01],
        &[0x0a, 0x03, 0x0a, 1, 0xff],
        &[0x7a, 0],
    ] {
        assert!(ClientFrame::protobuf(bytes).is_none());
    }
    let excess = bytes(Kind::Offer(pb::Offer {
        sdp: "v=0".into(),
        bindings: vec![pb::Binding::default(); super::super::relay::MAX_BINDINGS + 1],
    }));
    assert!(ClientFrame::protobuf(&excess).is_none());
    let mut layers = bytes(Kind::Layers(pb::Layers {
        want: vec![pb::Wish::default(); WANT_MAX],
        ..Default::default()
    }));
    assert!(ClientFrame::protobuf(&layers).is_some());
    // A second occurrence merges into the first under protobuf semantics.
    layers.extend_from_slice(&[0x32, 2, 0x1a, 0]);
    assert!(ClientFrame::protobuf(&layers).is_none());
}

#[test]
fn omitted_limits_and_unknown_qualities_keep_the_legacy_layer_semantics() {
    let layers = Layers::from(pb::Layers::default());
    assert_eq!(layers, Layers::parse(None, None, None));
    let layers = Layers::from(pb::Layers {
        last: Some(0),
        rest: Some(99),
        want: vec![pb::Wish {
            sid: 9,
            q: 88,
            screen: true,
        }],
    });
    assert_eq!(
        layers,
        Layers::parse(Some(&json!(0)), Some(&json!("unknown")), Some(&json!([])))
    );
}

#[test]
fn private_and_unnamed_fields_stay_absent() {
    let denial = ServerFrame::Error {
        message: "Not found",
        reason: None,
    };
    assert!(
        matches!(denial.wire().kind, Some(pb::server_frame::Kind::Error(e)) if e.reason.is_none())
    );
    let auth = bytes(Kind::Auth(pb::Auth { token: None }));
    assert!(matches!(
        ClientFrame::protobuf(&auth),
        Some(ClientFrame::Auth { token: None })
    ));
}
