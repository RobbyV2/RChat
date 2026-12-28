//! The open-ended fields in bridge control messages. An absent field
//! stays absent, and an explicit null is a present document.
use super::api::{self, Document};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) fn serialize<S: serde::Serializer>(
    doc: &Option<Document>,
    out: S,
) -> Result<S::Ok, S::Error> {
    doc.as_ref()
        .and_then(api::to_value)
        .ok_or_else(|| serde::ser::Error::custom("invalid bridge document"))?
        .serialize(out)
}

pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
    reader: D,
) -> Result<Option<Document>, D::Error> {
    let doc = api::from_value(&Value::deserialize(reader)?)
        .ok_or_else(|| serde::de::Error::custom("invalid bridge document"))?;
    Ok(Some(doc))
}
