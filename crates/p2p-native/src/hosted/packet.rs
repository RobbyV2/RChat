//! PeerJS 1.5's BinaryPack format. Hosted file messages are flat maps. Only
//! the scalar types they use cross this boundary. On the reliable ordered
//! channel, at most one fragmented message may be in progress.
use rchat_p2p::{
    hosted::{CHUNK, Error, MAX_JS},
    proto::bytes::from_b64u,
};
use std::collections::BTreeMap;

const MTU: usize = 16_300;

fn text(out: &mut Vec<u8>, s: &str) {
    if s.len() <= 15 {
        out.push(0xb0 + s.len() as u8)
    } else {
        out.push(0xd8);
        out.extend_from_slice(&(s.len() as u16).to_be_bytes())
    }
    out.extend_from_slice(s.as_bytes())
}

fn header(fields: u8, kind: &str, id: &str) -> Vec<u8> {
    let mut out = vec![0x80 + fields];
    for s in ["type", kind, "id", id] {
        text(&mut out, s)
    }
    out
}

pub fn get(id: &str, token: &str) -> Vec<u8> {
    let mut out = header(5, "get", id);
    for flag in ["chunked", "acks"] {
        text(&mut out, flag);
        out.push(0xc3)
    }
    text(&mut out, "token");
    text(&mut out, token);
    out
}

pub fn ack(id: &str, got: u64) -> Vec<u8> {
    let mut out = header(3, "ack", id);
    text(&mut out, "got");
    out.push(0xcf);
    out.extend_from_slice(&got.to_be_bytes());
    out
}

enum Field<'a> {
    Text(&'a str),
    Bytes(&'a [u8]),
    Number(u64),
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn number(&mut self, n: usize) -> Option<u64> {
        Some(
            self.take(n)?
                .iter()
                .fold(0u64, |v, &b| v << 8 | u64::from(b)),
        )
    }
    fn field(&mut self) -> Option<Field<'a>> {
        let kind = self.number(1)? as u8;
        let len = match kind {
            0x00..=0x7f => return Some(Field::Number(u64::from(kind))),
            0xa0..=0xbf => usize::from(kind & 15),
            0xcc..=0xcf | 0xd3 => {
                let n = self.number(1 << (kind & 3))?;
                return (n <= MAX_JS).then_some(Field::Number(n));
            }
            0xd8 | 0xda => self.number(2)? as usize,
            0xd9 | 0xdb => self.number(4)? as usize,
            _ => return None,
        };
        let raw = self.take(len)?;
        Some(if matches!(kind, 0xb0..=0xbf | 0xd8 | 0xd9) {
            Field::Text(std::str::from_utf8(raw).ok()?)
        } else {
            Field::Bytes(raw)
        })
    }
    fn object(&mut self) -> Option<BTreeMap<&'a str, Field<'a>>> {
        let tag = self.number(1)? as u8;
        if !(0x80..=0x8f).contains(&tag) {
            return None;
        }
        let mut map = BTreeMap::new();
        for _ in 0..(tag & 15) {
            let Field::Text(k) = self.field()? else {
                return None;
            };
            if map.insert(k, self.field()?).is_some() {
                return None;
            }
        }
        self.0.is_empty().then_some(map)
    }
}

#[derive(PartialEq, Debug)]
pub enum Packet {
    Meta(u64),
    Chunk(Vec<u8>),
    Legacy(Vec<u8>),
    End,
}

fn decoded(bytes: &[u8], id: &str, cap: u64) -> Result<Packet, Error> {
    use Field::*;
    let map = Reader(bytes).object().ok_or(Error::Data)?;
    if !matches!(map.get("id"),Some(Text(k)) if *k==id) {
        return Err(Error::Missing);
    }
    match map.get("type") {
        Some(Text("meta")) => match map.get("size") {
            Some(Number(size)) => Ok(Packet::Meta(*size)),
            _ => Err(Error::Large),
        },
        Some(Text("chunk")) => match map.get("data") {
            Some(Bytes(data)) if data.len() <= CHUNK as usize => Ok(Packet::Chunk(data.to_vec())),
            _ => Err(Error::Data),
        },
        Some(Text("file")) => {
            let Some(Text(data)) = map.get("data") else {
                return Err(Error::Data);
            };
            if data.len() as u64 > cap.div_ceil(3) * 4 {
                return Err(Error::Large);
            }
            let body = data.trim_end_matches('=');
            if data.len() - body.len() > 2
                || !body
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
            {
                return Err(Error::Data);
            }
            let value = from_b64u(&body.replace('+', "-").replace('/', "_")).ok_or(Error::Data)?;
            Ok(Packet::Legacy(value))
        }
        Some(Text("end")) => Ok(Packet::End),
        Some(Text("busy")) => Err(Error::Busy),
        Some(Text("missing")) => Err(Error::Missing),
        _ => Err(Error::Data),
    }
}

#[derive(Default)]
pub struct Stream {
    next: Option<(u64, u64, u64)>,
    bytes: Vec<u8>,
}
impl Stream {
    pub fn push(&mut self, raw: &[u8], id: &str, legacy_cap: u64) -> Result<Option<Packet>, Error> {
        use Field::*;
        let map = Reader(raw).object().ok_or(Error::Data)?;
        let Some(group) = map.get("__peerData") else {
            if self.next.is_some() {
                return Err(Error::Data);
            }
            return decoded(raw, id, legacy_cap).map(Some);
        };
        let (Number(g), Some(Number(n)), Some(Number(total)), Some(Bytes(data))) =
            (group, map.get("n"), map.get("total"), map.get("data"))
        else {
            return Err(Error::Data);
        };
        let max = (legacy_cap.div_ceil(3) * 4).max(CHUNK) as usize + 4096;
        if *total < 2
            || *total > max.div_ceil(MTU) as u64
            || *n >= *total
            || data.is_empty()
            || data.len() > MTU
            || (*n + 1 < *total && data.len() != MTU)
            || self.bytes.len() + data.len() > max
            || self.next.unwrap_or((*g, 0, *total)) != (*g, *n, *total)
        {
            return Err(Error::Data);
        }
        self.bytes.extend_from_slice(data);
        if *n + 1 == *total {
            self.next = None;
            let bytes = std::mem::take(&mut self.bytes);
            return decoded(&bytes, id, legacy_cap).map(Some);
        }
        self.next = Some((*g, *n + 1, *total));
        Ok(None)
    }
}
