//! The realtime WebSocket transport. The boundary is the existing client
//! view, never a bus event. Old peers and unrecognized extensions use text.
use super::api;
use prost::Message as _;
use serde::{Deserialize, Serialize};

pub use super::generated::rchat::realtime::v1::*;

pub const PROTOCOL: &str = "rchat.protobuf.v1";

// Open fields are structured API documents, restricted to objects.
impl Serialize for ExtensionObject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.body
            .as_ref()
            .and_then(api::to_value)
            .filter(serde_json::Value::is_object)
            .ok_or_else(|| serde::ser::Error::custom("invalid extension object"))?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ExtensionObject {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(reader)?;
        let body = value
            .is_object()
            .then(|| api::from_value(&value))
            .flatten()
            .ok_or_else(|| serde::de::Error::custom("invalid extension object"))?;
        Ok(Self { body: Some(body) })
    }
}

pub fn encode_command(text: &str) -> Option<Vec<u8>> {
    let command = serde_json::from_str(text).ok()?;
    Some(
        ClientFrame {
            command: Some(command),
        }
        .encode_to_vec(),
    )
}

pub fn encode_event(text: &str) -> Option<Vec<u8>> {
    // Protobuf-ES decodes each string with TextDecoder, which strips a
    // leading U+FEFF. Keep that character in the original text view.
    if text.contains("\"\u{feff}") {
        return None;
    }
    let event = serde_json::from_str(text).ok()?;
    Some(ServerFrame { event: Some(event) }.encode_to_vec())
}

// Bound both the wire input and the expanded JSON consumed by the existing
// dispatchers. Neither an empty oneof nor a future case is a known command.
fn view<T: Serialize>(value: T, max: usize) -> Option<String> {
    let text = serde_json::to_string(&value).ok()?;
    (text.len() <= max).then_some(text)
}

pub fn decode_command(bytes: &[u8], max: usize) -> Option<String> {
    let frame = super::decode::<ClientFrame>(bytes, max).ok()?;
    view(frame.command?, max)
}

pub fn decode_event(bytes: &[u8], max: usize) -> Option<String> {
    let frame = super::decode::<ServerFrame>(bytes, max).ok()?;
    view(frame.event?, max)
}
