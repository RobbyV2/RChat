//! Controls of the authenticated, private connection between a widget bridge
//! and its instance. The upgrade advertises the format in a dedicated header
//! so an older instance can ignore the offer without a second connection.
use prost::{
    Message,
    encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field},
};
use rchat_fed::pb::{
    api,
    p2p::{BridgeClientControl, BridgeServerControl},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const HEADER: &str = "x-rchat-bridge";
pub const PROTOCOL: &str = "rchat.bridge.v1";
pub const LINK_MAX: usize = 4 * 1024 * 1024;
pub const CONTROL_PIPE: u32 = u32::MAX;
pub const PREFIX: [u8; 4] = CONTROL_PIPE.to_be_bytes();

/// A new operation or extension can still be sent as the original text.
fn encode(frame: impl Message) -> Option<Vec<u8>> {
    let size = frame.encoded_len() + PREFIX.len();
    if size > LINK_MAX {
        return None;
    }
    let mut wire = Vec::with_capacity(size);
    wire.extend(PREFIX);
    frame.encode(&mut wire).ok()?;
    Some(wire)
}

pub fn encode_client(message: &Value) -> Option<Vec<u8>> {
    let frame = BridgeClientControl::deserialize(message).ok()?;
    frame.body.as_ref()?;
    encode(frame)
}

pub fn encode_server(message: &Value) -> Option<Vec<u8>> {
    // Protobuf-ES strips a leading BOM from a string. Preserve guest text
    // and identifiers that start with one in the original text frame.
    if message.as_object()?.values().any(|field| {
        field
            .as_str()
            .is_some_and(|value| value.starts_with('\u{feff}'))
    }) {
        return None;
    }
    let frame = BridgeServerControl::deserialize(message).ok()?;
    frame.body.as_ref()?;
    encode(frame)
}

fn take<'a>(wire: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = usize::try_from(decode_varint(wire).ok()?).ok()?;
    let (data, rest) = wire.split_at_checked(length)?;
    *wire = rest;
    Some(data)
}

// Count repeated fields before allocating their vectors. The largest report
// is the instance's complete list of up to 10,000 published rooms. Origins
// are the only nested repeated field outside the API document codec.
fn fields(mut wire: &[u8], case: u32, remaining: &mut usize) -> Option<()> {
    let mut document = false;
    while !wire.is_empty() {
        let (tag, kind) = decode_key(&mut wire).ok()?;
        if kind != WireType::LengthDelimited {
            skip_field(kind, tag, &mut wire, DecodeContext::default()).ok()?;
            continue;
        }
        let data = take(&mut wire)?;
        match (case, tag) {
            (6, 3) | (11 | 25, 4) => {
                if document || !api::check_wire(data) {
                    return None;
                }
                document = true;
            }
            (2, 1) | (7 | 8 | 13 | 26, 2) | (10, 3) | (0, 6) => {
                *remaining = remaining.checked_sub(1)?;
                if case == 7 {
                    fields(data, 0, remaining)?;
                }
            }
            _ => {}
        }
    }
    (document || !matches!(case, 11 | 25)).then_some(())
}

fn body(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() > LINK_MAX {
        return None;
    }
    let payload = bytes.strip_prefix(&PREFIX)?;
    let mut wire = payload;
    let (case, kind) = decode_key(&mut wire).ok()?;
    if kind != WireType::LengthDelimited {
        return None;
    }
    let control = take(&mut wire)?;
    if !wire.is_empty() {
        return None;
    }
    fields(control, case, &mut 16_384)?;
    Some(payload)
}

// Both peers dispatch exactly the same projected value as on a text link.
// Enforce the ordinary link limit on that expanded view too.
fn view(control: impl Serialize) -> Option<Value> {
    let value = serde_json::to_value(control).ok()?;
    (serde_json::to_vec(&value).ok()?.len() <= LINK_MAX).then_some(value)
}

pub fn decode_client(bytes: &[u8]) -> Option<Value> {
    let frame = BridgeClientControl::decode(body(bytes)?).ok()?;
    view(frame.body?)
}

pub fn decode_server(bytes: &[u8]) -> Option<Value> {
    let frame = BridgeServerControl::decode(body(bytes)?).ok()?;
    view(frame.body?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes::from_b64u;
    use serde_json::json;

    #[test]
    fn every_control_matches_the_shared_typescript_vectors() {
        let vectors: Value =
            serde_json::from_str(include_str!("../tests/bridge_controls.json")).unwrap();
        for server in [false, true] {
            let cases = vectors[if server { "server" } else { "client" }]
                .as_array()
                .unwrap();
            assert_eq!(cases.len(), if server { 11 } else { 13 });
            for vector in cases {
                let message = &vector["msg"];
                let bytes = from_b64u(vector["wire"].as_str().unwrap()).unwrap();
                let (encoded, decoded, reflected) = if server {
                    (
                        encode_server(message),
                        decode_server(&bytes),
                        decode_client(&bytes),
                    )
                } else {
                    (
                        encode_client(message),
                        decode_client(&bytes),
                        decode_server(&bytes),
                    )
                };
                assert_eq!(encoded.as_ref(), Some(&bytes), "{message}");
                assert_eq!(decoded.as_ref(), Some(message), "{message}");
                assert_eq!(reflected, None);
            }
        }
    }

    #[test]
    fn lossless_documents_and_observable_empty_fields() {
        for message in [
            json!({"op":"answer","n":u64::MAX,"ok":true,"data":[i64::MIN,u64::MAX,null,{}]}),
            json!({"op":"answer","n":1,"ok":true,"data":null}),
            json!({"op":"answer","n":1,"ok":false}),
            json!({"op":"reply","n":1,"ok":false,"why":"full"}),
            json!({"op":"rooms","rooms":[]}),
            json!({"op":"frames","room":"r","frames":[]}),
            json!({"op":"voiced","room":"r","guests":[]}),
            json!({"op":"content","room":"r","kind":"updated"}),
            json!({"op":"vrtc","room":"r","g":"g","from":"u","payload":null}),
        ] {
            let bytes = encode_client(&message).unwrap();
            assert_eq!(decode_client(&bytes), Some(message));
        }
        for message in [
            json!({"op":"open","pipe":1,"src":"peer"}),
            json!({"op":"framed","room":"r","frames":[]}),
            json!({"op":"ask","what":"voice","room":"r","n":1,"hushed":false}),
        ] {
            let bytes = encode_server(&message).unwrap();
            assert_eq!(decode_server(&bytes), Some(message));
        }
    }

    #[test]
    fn invalid_controls_do_not_dispatch_and_extensions_keep_the_text_path() {
        assert!(encode_client(&json!({"op":"rooms"})).is_none());
        assert!(
            encode_server(
                &json!({"op":"ask","n":1,"room":"r","what":"post","body":"\u{feff}hello"})
            )
            .is_none()
        );
        assert!(encode_server(&json!({"op":"later"})).is_none());
        assert!(encode_client(&json!({"op":"close","pipe":1,"later":true})).is_none());
        assert!(encode_server(&json!({"op":"close","pipe":1,"later":true})).is_none());
        assert!(decode_client(&PREFIX).is_none());
        let close = encode_client(&json!({"op":"close","pipe":0})).unwrap();
        assert!(decode_client(&close[4..]).is_none());
        assert!(decode_client(&[&close[..], &close[4..]].concat()).is_none());
        let malformed = [&PREFIX[..], &[0x32, 4, 0x1a, 2, 0x12, 0]].concat();
        assert!(decode_client(&malformed).is_none());
        let mut many = PREFIX.to_vec();
        // A rooms control with many empty room submessages.
        many.push(0x12);
        prost::encoding::encode_varint(2 * 16_385, &mut many);
        many.extend([0x0a, 0].repeat(16_385));
        assert!(decode_client(&many).is_none());
        assert!(decode_client(&vec![255; LINK_MAX + 1]).is_none());
    }
}
