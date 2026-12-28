use std::{collections::BTreeSet, path::Path};

use rchat_wire::{ClientMsg, peerjs};
use serde_json::{Value, json};

fn schemas() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/openapi.json");
    let bytes = std::fs::read(path).expect("published document");
    let mut doc = serde_json::from_slice::<Value>(&bytes).expect("OpenAPI");
    doc["components"]["schemas"].take()
}

#[cfg(feature = "events")]
#[test]
fn room_events_default_to_stage_and_keep_their_kind_and_location_on_the_bus() {
    use rchat_wire::{RoomEvent, RoomEventKind, WsEvent, to_bus_json};

    let legacy = json!({
        "id": 1, "server": "garden", "channel_id": 2, "title": "Meeting",
        "description": "", "starts_at": 20, "ends_at": 30, "status": "scheduled",
        "interested": 0, "created_by": "alice", "created_at": 10, "started_at": null,
        "mine": false, "can_manage": false
    });
    let mut event: RoomEvent = serde_json::from_value(legacy).unwrap();
    assert_eq!(event.kind, RoomEventKind::Stage);
    assert_eq!(event.location, None);
    assert!(RoomEventKind::from_text("unknown").is_none());
    for &kind in RoomEventKind::ALL {
        assert_eq!(RoomEventKind::from_text(kind.as_str()), Some(kind));
        event.kind = kind;
        event.location = (kind == RoomEventKind::External).then(|| "Town hall".into());
        let frame = WsEvent::RoomEvent {
            server: event.server.clone(),
            channel_id: event.channel_id,
            id: event.id,
            event: Some(Box::new(event.clone())),
        };
        let bus = to_bus_json(&frame).unwrap();
        let parsed: WsEvent = serde_json::from_str(&bus).unwrap();
        let client = serde_json::to_value(parsed).unwrap();
        assert_eq!(client["event"]["kind"], kind.as_str());
        match &event.location {
            Some(location) => assert_eq!(client["event"]["location"], location.as_str()),
            None => assert!(client["event"].get("location").is_none()),
        }
    }
}

#[cfg(feature = "schema")]
#[test]
fn the_wire_schemas_match_the_api() {
    use rchat_wire::*;
    use utoipa::OpenApi;

    #[derive(OpenApi)]
    #[openapi(components(schemas(
        ApiErrorBody,
        CallKind,
        CallPhase,
        ClientMsg,
        RefusedRequest,
        RelaySet,
        WsEvent
    )))]
    struct Messages;

    let api = schemas();
    let doc = serde_json::to_value(Messages::openapi()).unwrap();
    let found = doc["components"]["schemas"].as_object().unwrap();
    assert_eq!(found.len(), SCHEMAS.len());
    for &name in SCHEMAS {
        assert_eq!(found.get(name).unwrap(), &api[name], "{name}");
    }
}

#[test]
fn every_client_frame_keeps_its_fields() {
    let api = schemas();
    let mut expected = api["ClientMsg"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["properties"]["type"]["enum"][0].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    let frames = [
        json!({"type":"auth","token":"session","caps":["e2ee1"],"trust":"token","client":"device"}),
        json!({"type":"trust","trust":"token"}),
        json!({"type":"viewing","server":null}),
        json!({"type":"subscribe","servers":["s"],"grants":{"s":"grant"}}),
        json!({"type":"voice_join","channel_id":42,"muted":false,"deafened":true}),
        json!({"type":"voice_leave"}),
        json!({"type":"voice_audio","muted":true,"deafened":false,"camera":true,"screen":true}),
        json!({"type":"voice_stage","channel_id":1,"action":{"action":"raise_hand"}}),
        json!({"type":"call_start","attempt_id":3,"dm_id":4,"p2p":true,"video":false,"peer_id":"p","relays":["h"]}),
        json!({"type":"p2p_hosting","peer_id":"p","ids":["a"],"relays":{"a":["h"]},"relay_sets":[{"hosts":["h"],"ids":["a"]}]}),
        json!({"type":"p2p_who","hosters":["alice"]}),
        json!({"type":"p2p_peer","message_id":2,"peer_id":"p"}),
        json!({"type":"call_accept","attempt_id":3,"dm_id":4,"peer_id":null,"relays":[]}),
        json!({"type":"call_decline","dm_id":4}),
        json!({"type":"call_leave","dm_id":4}),
        json!({"type":"rtc_signal","to":"p","channel_id":42,"dm_id":null,"payload":{"s":"x"}}),
        json!({"type":"typing","scope":"server"}),
        json!({"type":"typing_stop","scope":"server"}),
        json!({"type":"remote","host":"holder.example","channel_id":4,"msg":{"type":"subscribe"}}),
        json!({"type":"room_follow","publications":["room"]}),
        json!({"type":"room_voice_join","publication":"room","channel":"ch"}),
        json!({"type":"room_voice_leave"}),
        json!({"type":"room_rtc","to":"p","payload":{"id":2}}),
        json!({"type":"e2ee_verify","to":"p","device":"d","txn":"t","payload":{"id":1}}),
        json!({"type":"e2ee_call","scope":"dm","payload":{"id":3}}),
    ];
    for frame in frames {
        assert!(expected.remove(frame["type"].as_str().unwrap()));
        let parsed = serde_json::from_value::<ClientMsg>(frame.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), frame);
    }
    assert!(expected.is_empty(), "{expected:?}");
}

#[test]
fn signaling_uses_the_authenticated_sender() {
    let frame = json!({"type":"OFFER","src":"ignored","dst":"alice","payload":{"id":1}});
    let request: peerjs::Incoming = serde_json::from_value(frame).unwrap();
    assert_eq!(request.kind, peerjs::OFFER);
    assert!(serde_json::to_value(&request).unwrap().get("src").is_none());
    let message = peerjs::Relayed {
        kind: request.kind.as_str(),
        src: "bob",
        dst: request.dst.as_deref().unwrap(),
        payload: request.payload.as_ref(),
    };
    let wire = serde_json::to_string(&message).unwrap();
    assert_eq!(
        wire,
        r#"{"type":"OFFER","src":"bob","dst":"alice","payload":{"id":1}}"#
    );
    let received: peerjs::Relayed = serde_json::from_str(&wire).unwrap();
    assert_eq!(received.src, "bob");
    assert_eq!(received.payload, request.payload);
}

#[test]
fn refusals_preserve_their_details_and_denials_can_omit_a_reason() {
    for value in [
        json!({"error": "Server not found"}),
        json!({"error": "Wait", "reason": {"kind": "rate", "retry_after": 27}}),
        json!({"error": "Check", "reason": {"kind": "invalid", "problems":[{"path":"name","reason":"too_long"}]}}),
        json!({"error": "Sign in", "second_factor":{"pending":"p","expires_at":42,"methods":["totp"],"tries_left":2}}),
    ] {
        let parsed = serde_json::from_value::<rchat_wire::ApiErrorBody>(value.clone()).unwrap();
        assert_eq!(value, serde_json::to_value(parsed).unwrap());
    }
}

#[cfg(feature = "events")]
#[test]
fn every_event_round_trips_without_exposing_routing_data() {
    use rchat_wire::{WsEvent, to_bus_json};
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/server/src/ws/tests/wire_vectors.json");
    let vectors: Value =
        serde_json::from_slice(&std::fs::read(source).expect("read events")).expect("events");
    let pairs = vectors.as_object().expect("pairs");
    assert_eq!(
        pairs.len(),
        schemas()["WsEvent"]["oneOf"]
            .as_array()
            .expect("events")
            .len()
    );
    for (name, pair) in pairs {
        let bus = pair["bus"].as_str().expect("bus bytes");
        let client = pair["client"].as_str().expect("client bytes");
        let routed: WsEvent =
            serde_json::from_str(bus).unwrap_or_else(|e| panic!("{name} on bus: {e}"));
        assert_eq!(to_bus_json(&routed).expect("serialize bus"), bus, "{name}");
        assert_eq!(
            serde_json::to_string(&routed).expect("serialize client"),
            client,
            "{name}"
        );
        let received: WsEvent =
            serde_json::from_str(client).unwrap_or_else(|e| panic!("{name} on client: {e}"));
        assert_eq!(
            serde_json::to_string(&received).expect("write client"),
            client,
            "{name}"
        );
    }
}
