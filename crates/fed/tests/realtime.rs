use std::collections::BTreeSet;

use prost::Message as _;
use rchat_fed::pb::realtime::{
    ClientFrame, ServerFrame, decode_command, decode_event, encode_command, encode_event,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Vectors {
    commands: Vec<(String, Value)>,
    events: Vec<(String, Value)>,
}

fn vectors() -> Vectors {
    serde_json::from_str(include_str!("vectors/realtime.json")).unwrap()
}

const MAX: usize = 64 * 1024;

#[test]
fn commands_match_browser_bytes_and_retain_the_dispatch_shape() {
    let mut names = BTreeSet::new();
    for (hex, input) in vectors().commands {
        let bytes = hex::decode(hex).unwrap();
        let name = input["type"].as_str().unwrap();
        names.insert(name.to_owned());
        assert_eq!(encode_command(&input.to_string()).unwrap(), bytes, "{name}");
        let frame: ClientFrame = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(frame.encode_to_vec(), bytes, "{name}");
        let text = decode_command(&bytes, MAX).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            input,
            "{name}"
        );
    }
    assert_eq!(names.len(), 25 + 3); // ClientMsg, placement controls and widget auth
}

#[test]
fn projected_events_match_browser_vectors_including_empty_and_absent_lists() {
    let mut names = BTreeSet::new();
    for (hex, input) in vectors().events {
        let bytes = hex::decode(hex).unwrap();
        let name = input["type"].as_str().unwrap();
        names.insert(name.to_owned());
        assert_eq!(encode_event(&input.to_string()).unwrap(), bytes, "{name}");
        let frame: ServerFrame = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(frame.encode_to_vec(), bytes, "{name}");
        let text = decode_event(&bytes, MAX).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            input,
            "{name}"
        );
    }
    assert_eq!(names.len(), 124 + 7); // WsEvent and transport-only names
}

#[test]
fn extensions_use_the_original_text_and_unknown_wire_cases_are_ignored() {
    assert!(encode_command(r#"{"type":"future"}"#).is_none());
    assert!(encode_event(r#"{"type":"message","message":{"future":1}}"#).is_none());
    assert!(encode_event(r#"{"type":"resync","future":1}"#).is_none());
    let bom = json!({"type":"guest_name","name":"\u{feff}hello"});
    assert!(encode_event(&bom.to_string()).is_none());
    let mut known = encode_command(r#"{"type":"voice_leave"}"#).unwrap();
    let future = [0xf2, 0x7f, 0]; // Unknown length-delimited field 2046.
    known.extend(future);
    assert_eq!(
        decode_command(&known, MAX).unwrap(),
        r#"{"type":"voice_leave"}"#
    );
    for bad in [&[][..], &[0xff], &[0x0a, 0x7f], &future] {
        assert!(decode_command(bad, MAX).is_none());
        assert!(decode_event(bad, MAX).is_none());
    }
}

#[test]
fn input_and_expanded_size_are_both_bounded() {
    let bytes = encode_command(r#"{"type":"typing","scope":"c7"}"#).unwrap();
    assert!(decode_command(&bytes, bytes.len() - 1).is_none());
    assert!(decode_command(&bytes, bytes.len()).is_none());
    let expected =
        json!({"type":"error","message":"x","request":{"type":"call","attempt_id":u64::MAX}});
    let bytes = encode_event(&expected.to_string()).unwrap();
    let text = decode_event(&bytes, MAX).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
    assert!(decode_event(&bytes, text.len() - 1).is_none());
}
