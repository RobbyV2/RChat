//! The same payloads are read by the generated ES types in fed_payloads.test.ts.
use prost::Message;
use rchat_fed::{
    apps::{self, Method},
    levels::{self, ServerSupport, Service},
    negotiate::{
        Payload,
        Payload::{Json, Protobuf},
    },
    pb,
    servers::{
        relay::{self, Command},
        stream::{Cursor, Delivery},
    },
};
use serde_json::{Value, json};

fn vector(name: &str) -> Vec<u8> {
    let all: Value = serde_json::from_str(include_str!("vectors/payloads.json")).unwrap();
    hex::decode(all[name].as_str().unwrap()).unwrap()
}

fn request(method: Method, input: Value) -> Value {
    let mut value = json!({"app":42, "member":"alex@school.example", "session":"a".repeat(64)});
    if !matches!(method, Method::Open | Method::Revoked) {
        value["lease"] = "b".repeat(64).into();
    }
    match method {
        Method::Push => {
            value["seq"] = 1.into();
            value["data"] = json!({"reload":true});
        }
        Method::Revoked => {}
        _ => value["input"] = input,
    }
    value
}

#[test]
fn negotiation_is_per_feature_and_the_floor_stays_at_one() {
    let old = levels::with_servers("0.9.0", true, ServerSupport::Relay).unwrap();
    let mut new = old.clone();
    for level in &mut new.features {
        level.level = Payload::level(&level.name);
    }
    for feature in ["apps", "apps.links", "servers"] {
        assert_eq!(Payload::negotiated(feature, &new, &old), Json);
        assert_eq!(Payload::negotiated(feature, &old, &new), Json);
        assert_eq!(Payload::negotiated(feature, &new, &new), Protobuf);
    }
    let mut realtime = new.clone();
    realtime
        .features
        .iter_mut()
        .find(|f| f.name == "servers")
        .unwrap()
        .level = 2;
    for (a, b) in [(&new, &realtime), (&realtime, &new)] {
        assert_eq!(Payload::negotiated("servers", a, b), Protobuf);
        assert_eq!(Payload::server_api(a, b), Json);
    }
    assert_eq!(Payload::server_api(&new, &old), Json);
    assert_eq!(Payload::server_api(&new, &new), Protobuf);
    assert_eq!(Payload::negotiated("letters", &new, &new), Json);
    assert_eq!(Payload::detect(b" \n\t{}"), Json);
}

#[test]
fn server_documents_have_explicit_formats_and_reject_mislabeled_bytes() {
    use rchat_fed::limits::relay::BODY;

    // Field 1's key is a newline and a length of 123 looks like '{'.
    let raw = serde_json::to_vec(&json!({("x".repeat(123)): [null, false, u64::MAX]})).unwrap();
    let mut request = pb::CallRequest {
        username: "alex".into(),
        operation: "edit_message".into(),
        body: raw.clone(),
        ..Default::default()
    };
    assert_eq!(request.json_body().unwrap().as_ref(), raw);
    request.prefer_document();
    assert!(request.document);
    assert!(request.body.starts_with(b"\n{"));
    assert_eq!(request.json_body().unwrap().as_ref(), raw);
    request.body = raw.clone();
    assert!(request.json_body().is_none());

    let mut answer = pb::CallResponse {
        status: 429,
        headers: [
            (
                "content-type".into(),
                "application/json; charset=utf-8".into(),
            ),
            ("retry-after".into(), "30".into()),
        ]
        .into(),
        body: raw.clone(),
    };
    answer.prefer_document();
    let bytes = answer.encode_to_vec();
    let mut received = pb::decode_ranged::<pb::CallResponse>(&bytes, BODY).unwrap();
    assert_eq!(received.headers["content-type"], pb::api::MEDIA_TYPE);
    assert_eq!(received.headers["retry-after"], "30");
    assert_eq!(received.clone().into_json_body(true).unwrap(), raw);
    assert!(received.clone().into_json_body(false).is_none());
    received.body = raw.clone();
    assert!(received.into_json_body(true).is_none());

    let mut join = pb::JoinResponse {
        server: raw.clone(),
        ..Default::default()
    };
    join.prefer_document();
    assert!(join.document);
    assert_eq!(join.clone().into_json_server(true).unwrap(), raw);
    assert!(join.clone().into_json_server(false).is_none());
    join.server = raw;
    assert!(join.into_json_server(true).is_none());
}

#[test]
fn server_documents_keep_bounded_json_when_the_view_exceeds_the_node_limit() {
    let raw = serde_json::to_vec(&vec![0; 65536]).unwrap();
    let mut reply = pb::CallResponse {
        status: 200,
        headers: [("content-type".into(), "application/json".into())].into(),
        body: raw.clone(),
    };
    reply.prefer_document();
    assert_eq!(reply.headers["content-type"], "application/json");
    assert_eq!(reply.into_json_body(true).unwrap(), raw);
    let mut join = pb::JoinResponse {
        server: raw.clone(),
        ..Default::default()
    };
    join.prefer_document();
    assert!(!join.document);
    assert_eq!(join.into_json_server(true).unwrap(), raw);
}

#[test]
fn app_input_and_signed_reply_match_es_bytes_and_preserve_dynamic_values() {
    let write = request(
        Method::Write,
        json!({"writes":[{"op":"update","id":"record","version":9,
        "values":{"grade":0,"memo":null,"stamp":u64::MAX}}]}),
    );
    let encoded = Method::Write.encode([8; 16], Protobuf, &write).unwrap();
    let envelope = pb::AppsServiceWriteRequest::decode(encoded.as_slice()).unwrap();
    assert_eq!(envelope.payload, vector("call"));
    assert_eq!(
        Method::Write.read(&encoded),
        Some(([8; 16], Protobuf, write))
    );
    assert!(Method::Open.read(&encoded).is_none());

    let reply = json!({"lease":"c".repeat(64),"expires_at":1800000000,"data":{"signals":[
        {"id":"event","name":"ping","from":"Алекс","values":{"points":[1,true,null]}}]}});
    let payload = Method::Subscribe.reply_payload(Protobuf, &reply).unwrap();
    assert_eq!(payload, vector("reply"));
    assert_eq!(Method::Subscribe.read_reply(&payload), Some(reply));
    assert!(Method::Push.read_reply(&payload).is_none());
    let wire = Method::Subscribe.answer("signed".into(), payload.clone());
    assert_eq!(
        Method::Subscribe.unpack(&wire),
        Some(("signed".into(), payload))
    );
}

#[test]
fn every_method_has_legacy_and_typed_calls_and_answers() {
    use Method::*;
    let record = json!({"id":"x","collection":"notes","author":"","created_at":10,
        "updated_at":10,"version":1,"values":{"text":"hi"}});
    let document = json!({"version":3,"value":{"body":"text"},"base":null,"state":"ab",
        "vector":"Ag","update":"AA_ABg","reset":true});
    let cases = [
        (
            Open,
            json!({}),
            json!({"id":42,"name":"notes","revision":1,"roles":[]}),
        ),
        (
            Page,
            json!({"collection":"notes","cursor":null,"limit":3,"q":null}),
            json!({"records":[record],"cursor":null,"more":false}),
        ),
        (
            Write,
            json!({"writes":[{"op":"create","collection":"notes","values":{},"cid":"y"},
            {"op":"delete","id":"z","version":2}]}),
            json!({"ids":{"y":"x"},"records":[record]}),
        ),
        (
            Run,
            json!({"name":"count","args":{},"record":null,"version":null,"revision":null}),
            json!({"result":null,"writes":0,"confirmed":false,"revision":4}),
        ),
        (
            Signal,
            json!({"name":"check","values":{"val":false}}),
            json!({"ok":true}),
        ),
        (
            DocState,
            json!({"rec":"x","field":"page","since":"AA"}),
            document.clone(),
        ),
        (
            DocEdit,
            json!({"rec":"x","field":"page","version":2,"value":null,
            "base":null,"update":"AA_ABg"}),
            document,
        ),
        (Subscribe, json!({"after":null}), json!({"signals":[]})),
        (Push, Value::Null, json!({"ok":true})),
        (Revoked, Value::Null, json!({"ok":true})),
    ];
    assert_eq!(cases.len(), Method::ALL.len());
    for (method, input, data) in cases {
        assert_eq!(Service::of_method(method.path()), Some(Service::Apps));
        assert_eq!(Service::of_method(method.reply_path()), None);
        let value = request(method, input);
        let reply = match method {
            Subscribe => json!({"data":data,"lease":"z","expires_at":12}),
            Push | Revoked => data,
            _ => json!({"data":data}),
        };
        for format in [Json, Protobuf] {
            let bytes = method.encode([9; 16], format, &value).unwrap();
            let (nonce, got, view) = method.read(&bytes).unwrap();
            assert_eq!(nonce, [9; 16]);
            assert_eq!(got, format, "{method:?}");
            assert_eq!(view, value, "{method:?}");
            let body = method.reply_payload(got, &reply).unwrap();
            assert_eq!(Payload::detect(&body), format, "{method:?}");
            assert_eq!(method.read_reply(&body), Some(reply.clone()), "{method:?}");
        }
        assert!(method.read(&[]).is_none());
        assert!(method.encode([0; 16], Json, &Value::Null).is_none());
        assert!(
            method
                .unpack(&method.answer(String::new(), vec![42]))
                .is_none()
        );
    }
}

#[test]
fn malformed_inputs_and_oversized_projections_do_not_reach_app_dispatch() {
    let wrap = |payload| {
        pb::AppsServiceWriteRequest {
            nonce: vec![9; 16],
            payload,
        }
        .encode_to_vec()
    };
    for malformed in [
        vec![],
        vec![0xff],
        b"null".to_vec(),
        b"{broken".to_vec(),
        vec![0; apps::REQUEST + 1],
    ] {
        assert!(Method::Write.read(&wrap(malformed)).is_none());
    }
    let mut payload = pb::AppCall::decode(vector("call").as_slice()).unwrap();
    payload.input = Some(pb::app_call::Input::Write(pb::AppWrites {
        writes: vec![pb::AppWrite::default(); 501],
    }));
    assert!(Method::Write.read(&wrap(payload.encode_to_vec())).is_none());

    let data = json!({"data":{"ok":true},"lease":"unexpected","expires_at":1});
    let bytes = Method::Signal.reply_payload(Protobuf, &data).unwrap();
    assert!(Method::Signal.read_reply(&bytes).is_none());
    let too_many = json!({"text":"x".repeat(apps::REQUEST)});
    assert!(Method::Open.encode([0; 16], Json, &too_many).is_none());

    // Small on the wire, too large once each dictionary key is restored.
    let name = "x".repeat(4096);
    let args = vec![json!({name:1}); 300];
    let run = request(Method::Run, json!({"name":"run","args":{"items":args}}));
    let bytes = Method::Run.encode([7; 16], Protobuf, &run).unwrap();
    assert!(bytes.len() < 32 * 1024);
    assert!(Method::Run.read(&bytes).is_none());
}

#[test]
fn links_carry_reviewed_descriptions_and_only_data_carries_values() {
    let mut statement = json!({"from":1,"to":2,"name":"link","generation":3,"revision":4,
        "other_generation":5,"other_revision":6});
    let mut transfer = statement.clone();
    let info = json!({"title":"Grades","server":"school","accepts":[],"sends":[
        {"collection":"marks","fields":["grade"],"into":"","see":"me.owner",
            "readers":"","members":null,"records":0}]});
    statement["description"] = info.clone();
    statement["reviewed"] = info;
    let original = serde_json::to_vec(&statement).unwrap();
    for format in [Json, Protobuf] {
        let bytes = apps::link_payload(format, false, original.clone()).unwrap();
        assert_eq!(Payload::detect(&bytes), format);
        let raw = apps::link_statement(false, bytes).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), statement);
    }
    transfer["ticket"] = "a".repeat(32).into();
    transfer["collection"] = "marks".into();
    for phase in ["probe", "permit", "data", "receipt"] {
        transfer["phase"] = phase.into();
        transfer["until"] = if matches!(phase, "permit" | "data") {
            1800000000
        } else {
            0
        }
        .into();
        if phase == "data" {
            transfer["values"] = json!({"grade":12});
        }
        let bytes =
            apps::link_payload(Protobuf, true, serde_json::to_vec(&transfer).unwrap()).unwrap();
        assert_eq!(Payload::detect(&bytes), Protobuf);
        if phase == "data" {
            assert_eq!(bytes, vector("link"));
            let mut invalid = pb::AppLinkTransfer::decode(bytes.as_slice()).unwrap();
            invalid.phase = pb::AppLinkPhase::Receipt.into();
            assert!(apps::link_statement(true, invalid.encode_to_vec()).is_none());
        }
        assert!(apps::link_statement(false, bytes.clone()).is_none());
        let raw = apps::link_statement(true, bytes).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), transfer);
        transfer.as_object_mut().unwrap().remove("values");
    }
}

#[test]
fn relay_uses_only_scoped_realtime_commands_and_projected_events() {
    for (name, msg) in [
        (
            "subscribe",
            json!({"type":"subscribe","visible":true,"revision":17}),
        ),
        (
            "command",
            json!({"type":"voice_stage","channel_id":7,
            "action":{"action":"mute","username":"alex","muted":true}}),
        ),
    ] {
        let cmd = Command { channel: 7, msg };
        let bytes = cmd.encode(Protobuf, |_| None).unwrap();
        assert_eq!(bytes, vector(name));
        let (format, decoded) = Command::decode(&bytes, |_| None).unwrap();
        assert_eq!(format, Protobuf);
        assert_eq!(decoded.msg, cmd.msg);
    }
    for msg in [
        json!({"type":"auth","token":"private"}),
        json!({"type":"typing","scope":"d7"}),
        json!({"type":"voice_join","channel_id":8}),
        json!({"type":"rtc_signal","channel_id":7,"dm_id":8,"payload":{},"to":"a"}),
    ] {
        assert!(
            Command { channel: 7, msg }
                .encode(Protobuf, |_| None)
                .is_none()
        );
    }
    let events = [
        (
            "changed",
            json!({"channel_id":7,"type":"changed","head":235}),
        ),
        (
            "present",
            json!({"channel_id":7,"type":"presence","server":"club","online_count":0}),
        ),
    ];
    for (name, event) in events {
        let (bytes, cost) = relay::encode_event(Protobuf, &event, |_| None).unwrap();
        assert_eq!(bytes, vector(name));
        assert!(cost >= bytes.len());
        assert_eq!(relay::decode_event(&bytes, |_| None), Some((event, cost)));
        assert_eq!(relay::refresh_hint(&bytes), name == "changed");
    }
    let ready = vector("ready");
    let (value, _) = relay::decode_event(&ready, |bytes| {
        let frame = pb::sfu::RelayEvent::decode(bytes).ok()?;
        assert!(matches!(frame.kind, Some(pb::sfu::relay_event::Kind::Ready(_))));
        Some(json!({"type":"voice_sfu","channel_id":frame.channel_id,"server":frame.server,"ready":true}))
    }).unwrap();
    assert_eq!(value["ready"], true);
    let mut wrong = pb::RelayCommand::decode(vector("command").as_slice()).unwrap();
    wrong.channel = 8;
    assert!(Command::decode(&wrong.encode_to_vec(), |_| None).is_none());
    assert!(
        relay::encode_event(
            Protobuf,
            &json!({"channel_id":7,"type":"sessions_changed"}),
            |_| None
        )
        .is_none()
    );
}

#[test]
fn signed_stream_cursor_orders_mixed_formats_and_never_acks_bad_batches() {
    let mut cursor = Cursor::default();
    let mut batch = pb::PushRequest {
        stream: vec![7; 16],
        epoch: 1,
        items: vec![],
        resync: true,
    };
    assert_eq!(cursor.accept(batch.clone(), |_| true).unwrap().acked, 0);
    batch.resync = false;
    for (seq, event) in [
        (1, vector("changed")),
        (2, br#"{"type":"changed","channel_id":7}"#.to_vec()),
    ] {
        batch.items.push(pb::Item {
            seq,
            event,
            to: vec![vec![8; 8]],
        });
    }
    let mut bad = batch.clone();
    bad.items[1].event = vec![8, 7]; // Missing typed event.
    assert!(cursor.accept(bad, |_| panic!("partial publish")).is_err());
    assert_eq!(
        cursor
            .accept(batch.clone(), |delivery| {
                matches!(delivery,Delivery::Items(items) if items.len()==2)
            })
            .unwrap()
            .acked,
        2
    );
    assert_eq!(
        cursor.accept(batch, |_| panic!("duplicate")).unwrap().acked,
        2
    );
}

#[test]
fn channel_actions_and_events_share_the_live_realtime_codec() {
    let vectors: Value = serde_json::from_str(include_str!("vectors/realtime.json")).unwrap();
    for row in vectors["commands"].as_array().unwrap() {
        let msg = &row[1];
        if !matches!(
            msg["type"].as_str(),
            Some(
                "voice_join"
                    | "voice_leave"
                    | "voice_audio"
                    | "voice_stage"
                    | "rtc_signal"
                    | "typing"
                    | "typing_stop"
            )
        ) {
            continue;
        }
        let command = Command {
            channel: 7,
            msg: msg.clone(),
        };
        let bytes = command.encode(Protobuf, |_| None).unwrap();
        let (format, decoded) = Command::decode(&bytes, |_| None).unwrap();
        assert_eq!(format, Protobuf);
        assert_eq!(&decoded.msg, msg);
    }

    for row in vectors["events"].as_array().unwrap() {
        let event = &row[1];
        if !matches!(
            event["type"].as_str(),
            Some(
                "voice_state"
                    | "voice_muted"
                    | "voice_audio"
                    | "voice_stage"
                    | "voice_ended"
                    | "rtc_signal"
                    | "typing"
            )
        ) {
            continue;
        }
        let (bytes, _) = relay::encode_event(Protobuf, event, |_| None).unwrap();
        assert_eq!(Payload::detect(&bytes), Protobuf);
        assert_eq!(&relay::decode_event(&bytes, |_| None).unwrap().0, event);
    }
}

#[test]
fn a_large_valid_reply_falls_back_before_signing_and_legacy_bytes_stay_intact() {
    let reply =
        json!({"data":{"result": vec![false; 65536],"writes":1,"confirmed":true,"revision":1}});
    let payload = Method::Run.reply_payload(Protobuf, &reply).unwrap();
    assert_eq!(Payload::detect(&payload), Json);
    assert_eq!(Method::Run.read_reply(&payload), Some(reply));

    let legacy = b"  { \"from\": 42, \"to\": 3 }\n".to_vec();
    assert_eq!(
        apps::link_payload(Json, false, legacy.clone()),
        Some(legacy.clone())
    );
    assert_eq!(apps::link_statement(false, legacy.clone()), Some(legacy));
}

#[test]
fn a_malformed_dry_run_flag_cannot_become_a_defaulted_write() {
    let value = request(
        Method::Run,
        json!({"name":"update","args":{},"dry_run":null}),
    );
    let body = Method::Run.encode([9; 16], Protobuf, &value).unwrap();
    let (_, _, decoded) = Method::Run.read(&body).unwrap();
    assert_eq!(decoded, value);
}
