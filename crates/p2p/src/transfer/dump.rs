//! JSON lines inside the raw DEFLATE stream. A host may hand the decoder
//! arbitrarily fragmented bytes, including incomplete UTF-8 sequences.
use crate::{
    proto::{canonical::int_at_least, card},
    store::SCHEMA,
};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Damaged,
    Newer,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Header {
    rchat: &'static str,
    v: u8,
    pub id: String,
    pub schema: u64,
    pub at: u64,
}

const MAGIC: &str = "p2p-dump";

impl Header {
    pub fn new(id: &str, at: u64) -> Result<Self, Error> {
        if !(16..=64).contains(&id.encode_utf16().count())
            || at > crate::proto::canonical::MAX_SAFE as u64
        {
            return Err(Error::Damaged);
        }
        Ok(Self {
            rchat: MAGIC,
            v: 1,
            id: id.into(),
            schema: SCHEMA.len() as u64,
            at,
        })
    }

    pub fn parse(line: &str) -> Result<Self, Error> {
        let x: Value = serde_json::from_str(line).map_err(|_| Error::Damaged)?;
        if x["rchat"] != MAGIC {
            return Err(Error::Damaged);
        }
        let schema = int_at_least(&x["schema"], 1);
        if x["v"].as_f64().is_some_and(|n| n > 1.)
            || schema.is_some_and(|n| n > SCHEMA.len() as i64)
        {
            return Err(Error::Newer);
        }
        if int_at_least(&x["v"], 1) != Some(1) {
            return Err(Error::Damaged);
        }
        let mut head = Self::new(
            x["id"].as_str().ok_or(Error::Damaged)?,
            int_at_least(&x["at"], 0).ok_or(Error::Damaged)? as u64,
        )?;
        head.schema = schema.ok_or(Error::Damaged)? as u64;
        Ok(head)
    }

    pub fn line(&self) -> String {
        let mut out = serde_json::to_string(self).expect("a dump header is JSON");
        out.push('\n');
        out
    }
}

pub struct Decoder {
    left: u64,
    partial: Vec<u8>,
    header: Option<Header>,
}

impl Decoder {
    pub fn new(max: u64) -> Self {
        Self {
            left: max,
            partial: Vec::new(),
            header: None,
        }
    }

    /// The header is consumed here. The host revives binary values in the
    /// remaining whole lines. Never rescan the previous part of a long row.
    pub fn chunk(&mut self, data: &[u8]) -> Result<String, Error> {
        self.left = self
            .left
            .checked_sub(data.len() as u64)
            .ok_or(Error::Damaged)?;
        let Some(last) = data.iter().rposition(|&b| b == b'\n') else {
            self.partial.extend_from_slice(data);
            return Ok(String::new());
        };
        let mut bytes = std::mem::take(&mut self.partial);
        bytes.extend_from_slice(&data[..=last]);
        self.partial.extend_from_slice(&data[last + 1..]);
        let mut text = String::from_utf8(bytes).map_err(|_| Error::Damaged)?;
        if self.header.is_none() {
            let (head, _) = text.split_once('\n').ok_or(Error::Damaged)?;
            self.header = Some(Header::parse(head)?);
            text.drain(..=head.len());
        }
        Ok(text)
    }

    pub fn finish(&self) -> Result<&Header, Error> {
        if !self.partial.is_empty() {
            return Err(Error::Damaged);
        }
        self.header.as_ref().ok_or(Error::Damaged)
    }
}

/// The native host and a paired device exchange a raw DEFLATE stream.
/// Each row is [store, value] or [store, value, key], with binary values
/// still tagged until they reach the storage adapter.
pub fn read(
    raw: &[u8],
    max: usize,
    mut row: impl FnMut(&str, &Value, Option<&Value>) -> Result<(), Error>,
) -> Result<Header, Error> {
    let bytes = card::inflate_raw(raw, max).map_err(|_| Error::Damaged)?;
    let mut decoder = Decoder::new(max as u64);
    for chunk in bytes.chunks(65536) {
        for line in decoder.chunk(chunk)?.lines() {
            let x: Value = serde_json::from_str(line).map_err(|_| Error::Damaged)?;
            let fields = x.as_array().ok_or(Error::Damaged)?;
            if !(2..=3).contains(&fields.len()) {
                return Err(Error::Damaged);
            }
            row(
                fields[0].as_str().ok_or(Error::Damaged)?,
                &fields[1],
                fields.get(2),
            )?;
        }
    }
    decoder.finish()?;
    decoder.header.ok_or(Error::Damaged)
}

/// Write rows already tagged by the native storage adapter.
pub fn write<'a>(
    head: &Header,
    rows: impl IntoIterator<Item = (&'a str, &'a Value, Option<&'a Value>)>,
) -> Vec<u8> {
    let mut plain = head.line().into_bytes();
    for (name, value, key) in rows {
        if let Some(index) = key {
            serde_json::to_writer(&mut plain, &(name, value, index))
        } else {
            serde_json::to_writer(&mut plain, &(name, value))
        }
        .expect("tagged rows are JSON");
        plain.push(b'\n');
    }
    card::store_raw(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::bytes::from_b64u;
    use serde_json::json;

    #[test]
    fn browser_rows_survive_the_native_writer() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/move.json")).unwrap();
        let compressed = from_b64u(fixture["deflated"].as_str().unwrap()).unwrap();
        let mut rows = Vec::new();
        let header = read(&compressed, 1 << 20, |name, value, key| {
            rows.push((name.to_owned(), value.clone(), key.cloned()));
            Ok(())
        })
        .unwrap();
        assert_eq!(header.id, fixture["opened"]["id"]);
        assert_eq!(
            header.line(),
            format!("{}\n", fixture["lines"][0].as_str().unwrap())
        );
        assert_eq!(rows.len() + 1, fixture["lines"].as_array().unwrap().len());
        let rebuilt = write(
            &header,
            rows.iter().map(|(n, v, k)| (n.as_str(), v, k.as_ref())),
        );
        let mut expected = rows.iter();
        let next = read(&rebuilt, 1 << 20, |name, value, key| {
            let (n, v, k) = expected.next().unwrap();
            assert_eq!((name, value, key), (n.as_str(), v, k.as_ref()));
            Ok(())
        })
        .unwrap();
        assert_eq!(next, header);
        assert!(expected.next().is_none());
    }

    #[test]
    fn fragmented_unicode_bounds_schema_and_missing_newline() {
        let head = Header::new("portable-account", 42).unwrap();
        let row = "[\"contacts\",{\"note\":\"🍓\"}]\n";
        let text = head.line() + row;
        let mut decoder = Decoder::new(text.len() as u64);
        let mut got = String::new();
        for b in text.as_bytes().chunks(1) {
            got.push_str(&decoder.chunk(b).unwrap());
        }
        assert_eq!(got, row);
        assert_eq!(decoder.finish(), Ok(&head));
        assert_eq!(decoder.chunk(b"\n"), Err(Error::Damaged));
        let mut cut = Decoder::new(999);
        cut.chunk(&text.as_bytes()[..text.len() - 1]).unwrap();
        assert_eq!(cut.finish(), Err(Error::Damaged));
        let mut bad = Decoder::new(999);
        assert_eq!(bad.chunk(&[0xff, 10]), Err(Error::Damaged));
        let future = json!({"rchat": MAGIC, "v": 1, "schema":SCHEMA.len()+1});
        assert_eq!(Header::parse(&future.to_string()), Err(Error::Newer));
        assert_eq!(
            Header::parse(r#"{"rchat":"p2p-dump","v":2}"#),
            Err(Error::Newer)
        );
    }
}
