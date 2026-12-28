//! The HTTP API and the open-ended values inside some federation messages.
//! Keep the typed endpoint's ordinary serde representation on each side of
//! the transport, including omitted fields, explicit nulls and 64-bit integers.
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    fmt, io,
};

use prost::Message;
use serde::{
    Serialize,
    de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor},
    ser::{Error as _, SerializeMap, SerializeSeq},
};
use serde_json::Value;

pub use super::generated::rchat::api::v1::*;
use node::Value as Kind;

pub const MEDIA_TYPE: &str = "application/vnd.rchat.v1+protobuf";
pub const ACCEPT: &str = "application/vnd.rchat.v1+protobuf, application/json;q=0.9";
pub const MAX_BYTES: usize = 4 << 20;
const MAX_NAMES: usize = 8192;
const MAX_NODES: usize = 65536;
const MAX_DEPTH: usize = 48;

// Read directly into preorder. Deserializing to a map first would lose both
// duplicate keys and the order of the handler's fields.
#[derive(Default)]
struct Builder {
    doc: Document,
    names: HashMap<String, u32>,
    floats: bool,
}

struct Field<'a> {
    builder: &'a mut Builder,
    depth: usize,
    name: u32,
}

impl Builder {
    fn read<'de, D: serde::Deserializer<'de>>(&mut self, input: D) -> Result<(), D::Error> {
        Field {
            builder: self,
            depth: 0,
            name: 0,
        }
        .deserialize(input)
    }

    fn name<E: serde::de::Error>(&mut self, key: String) -> Result<u32, E> {
        if let Some(&index) = self.names.get(&key) {
            return Ok(index);
        }
        if self.names.len() == MAX_NAMES {
            return Err(E::custom("too many names"));
        }
        self.doc.names.push(key.as_bytes().to_vec());
        let index = self.doc.names.len() as u32;
        self.names.insert(key, index);
        Ok(index)
    }
}

impl<'de> DeserializeSeed<'de> for Field<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
        if self.depth > MAX_DEPTH || self.builder.doc.nodes.len() == MAX_NODES {
            return Err(D::Error::custom("API document too large"));
        }
        let at = self.builder.doc.nodes.len();
        let name = self.name;
        self.builder.doc.nodes.push(Node::default());
        let value = input.deserialize_any(Field {
            builder: self.builder,
            depth: self.depth,
            name,
        })?;
        self.builder.doc.nodes[at] = Node {
            name,
            value: Some(value),
        };
        Ok(())
    }
}

impl<'de> Visitor<'de> for Field<'_> {
    type Value = Kind;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an API value")
    }

    fn visit_unit<E>(self) -> Result<Kind, E> {
        Ok(Kind::NullValue(true))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Kind, E> {
        Ok(Kind::Boolean(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Kind, E> {
        Ok(Kind::Unsigned(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Kind, E> {
        Ok(Kind::Signed(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Kind, E> {
        self.builder.floats = true;
        Ok(Kind::Number(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Kind, E> {
        Ok(Kind::TextUtf8(value.as_bytes().to_vec()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Kind, A::Error> {
        let mut count = 0;
        while seq
            .next_element_seed(Field {
                builder: self.builder,
                depth: self.depth + 1,
                name: 0,
            })?
            .is_some()
        {
            count += 1;
        }
        Ok(Kind::ArraySize(count))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Kind, A::Error> {
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let name = self.builder.name(key)?;
            if !seen.insert(name) {
                return Err(A::Error::custom("duplicate API field"));
            }
            map.next_value_seed(Field {
                builder: self.builder,
                depth: self.depth + 1,
                name,
            })?;
        }
        Ok(Kind::ObjectSize(seen.len() as u32))
    }
}

// Serialize in one pass without reserving memory from untrusted container
// lengths. The dictionary is private to one message. Bound repeated uses of
// long names as well as literal strings, including when projecting to Value.
struct Reader<'a> {
    doc: &'a Document,
    names: Vec<&'a str>,
    at: Cell<usize>,
    left: Cell<usize>,
}

impl<'a> Reader<'a> {
    fn new(doc: &'a Document, max: usize) -> Option<Self> {
        if doc.nodes.len() > MAX_NODES || doc.names.len() > MAX_NAMES || doc.encoded_len() > max {
            return None;
        }
        let names: Vec<_> = doc
            .names
            .iter()
            .map(|key| std::str::from_utf8(key))
            .collect::<Result<_, _>>()
            .ok()?;
        if names.iter().collect::<HashSet<_>>().len() != names.len() {
            return None;
        }
        Some(Self {
            doc,
            names,
            at: Cell::new(0),
            left: Cell::new(max),
        })
    }

    fn text<E: serde::ser::Error>(&self, s: &str) -> Result<(), E> {
        self.left.set(
            self.left
                .get()
                .checked_sub(s.len())
                .ok_or_else(|| E::custom("API text too large"))?,
        );
        Ok(())
    }

    fn root(&self) -> Item<'_> {
        Item {
            reader: self,
            depth: 0,
            member: false,
        }
    }

    fn done(&self) -> bool {
        self.at.get() == self.doc.nodes.len()
    }
}

struct Item<'a> {
    reader: &'a Reader<'a>,
    depth: usize,
    member: bool,
}

impl Serialize for Item<'_> {
    fn serialize<S: serde::Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        let input = self.reader;
        let bad = || S::Error::custom("invalid API document");
        let node = input.doc.nodes.get(input.at.get()).ok_or_else(bad)?;
        if self.depth > MAX_DEPTH || (node.name != 0) != self.member {
            return Err(bad());
        }
        input.at.set(input.at.get() + 1);
        let child = |member| Item {
            reader: input,
            depth: self.depth + 1,
            member,
        };
        match node.value.as_ref().ok_or_else(bad)? {
            Kind::NullValue(true) => out.serialize_unit(),
            Kind::Boolean(v) => out.serialize_bool(*v),
            Kind::Signed(v) => out.serialize_i64(*v),
            Kind::Unsigned(v) => out.serialize_u64(*v),
            Kind::Number(v) if v.is_finite() => out.serialize_f64(*v),
            Kind::TextUtf8(v) => {
                let v = std::str::from_utf8(v).map_err(|_| bad())?;
                input.text(v)?;
                out.serialize_str(v)
            }
            Kind::ArraySize(len) => {
                let mut array = out.serialize_seq(None)?;
                for _ in 0..*len {
                    array.serialize_element(&child(false))?;
                }
                array.end()
            }
            Kind::ObjectSize(len) => {
                let mut map = out.serialize_map(None)?;
                let mut seen = HashSet::new();
                for _ in 0..*len {
                    let id = input.doc.nodes.get(input.at.get()).ok_or_else(bad)?.name;
                    if !seen.insert(id) {
                        return Err(bad());
                    }
                    let name = input
                        .names
                        .get(id.checked_sub(1).ok_or_else(bad)? as usize)
                        .ok_or_else(bad)?;
                    input.text(name)?;
                    map.serialize_entry(name, &child(true))?;
                }
                map.end()
            }
            _ => Err(bad()),
        }
    }
}

// Stop while escaping the first string that crosses the limit. Checking
// after serialization would permit many copies of one hostile dictionary key.
struct Limited(Vec<u8>, usize);

impl io::Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json(doc: &Document, max: usize) -> Option<Vec<u8>> {
    let input = Reader::new(doc, max)?;
    let mut bytes = Limited(Vec::new(), max);
    serde_json::to_writer(&mut bytes, &input.root()).ok()?;
    input.done().then_some(bytes.0)
}

pub fn from_value(value: &Value) -> Option<Document> {
    let mut builder = Builder::default();
    builder.read(value).ok()?;
    (builder.doc.encoded_len() <= MAX_BYTES).then_some(builder.doc)
}

pub fn to_value(doc: &Document) -> Option<Value> {
    let input = Reader::new(doc, MAX_BYTES)?;
    let value = serde_json::to_value(input.root()).ok()?;
    input.done().then_some(value)
}

pub fn encode(bytes: &[u8], max: usize) -> Option<Vec<u8>> {
    let max = max.min(MAX_BYTES);
    if bytes.len() > max {
        return None;
    }
    let mut builder = Builder::default();
    let mut de = serde_json::Deserializer::from_slice(bytes);
    builder.read(&mut de).ok()?;
    de.end().ok()?;
    // serde_json can read an out-of-range integer as a float and its fast
    // decimal reader can round a double differently. Keep the original JSON
    // response if a floating-point projection would change its spelling.
    if builder.floats && json(&builder.doc, max)? != bytes {
        return None;
    }
    (builder.doc.encoded_len() <= max).then(|| builder.doc.encode_to_vec())
}

fn parse(bytes: &[u8]) -> Option<Document> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    // Count before prost allocates repeated fields, even for empty messages.
    let mut rest = bytes;
    let mut names = 0;
    let mut nodes = 0;
    while !rest.is_empty() {
        let (&tag, data) = rest.split_first()?;
        match tag {
            10 if names < MAX_NAMES => names += 1,
            18 if nodes < MAX_NODES => nodes += 1,
            _ => return None,
        }
        rest = data;
        let len = usize::try_from(prost::encoding::decode_varint(&mut rest).ok()?).ok()?;
        rest = rest.get(len..)?;
    }
    let doc = Document::decode(bytes).ok()?;
    // This version has a canonical field order and no unknowns. In particular
    // prost's last-value-wins rule must not hide a repeated name or oneof.
    (doc.encode_to_vec() == bytes).then_some(doc)
}

pub fn check_wire(bytes: &[u8]) -> bool {
    parse(bytes).is_some()
}

pub fn decode(bytes: &[u8], max: usize) -> Option<Vec<u8>> {
    if bytes.len() > max {
        return None;
    }
    json(&parse(bytes)?, max.min(MAX_BYTES))
}

#[cfg(test)]
mod tests;
