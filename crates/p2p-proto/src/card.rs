//! Contact cards (`rcp1.` + base64url of raw DEFLATE of canonical JSON) with the small raw
//! DEFLATE (RFC 1951) reader they are read with and the stored-block writer, and the codes two
//! people scan to verify each other (`rcv1.`).

use serde_json::{Map, Value, json};

use crate::bytes::{b64u, bytes_of, from_b64u};
use crate::canonical::{canonical, parse_canonical_bytes};
use crate::keys::{clean_name, is_key_id, verify_cert};

pub const PREFIX: &str = "rcp1.";
pub const CARD_MAX: usize = 2048;
pub const JSON_MAX: usize = 4096;
pub const CERTS_MAX: usize = 4;
const HOST_MAX: usize = 253;
pub const BAD_CARD: &str = "That isn't a valid P2P contact code";
pub const VERIFY_PREFIX: &str = "rcv1.";
const NONCE_LEN: usize = crate::acl_content::NONCE_LEN;

/// Why raw DEFLATE did not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InflateError {
    UnexpectedEnd,
    TooLarge,
    BadCode,
    BadLength,
    BadDistance,
    DistanceTooFar,
    BadStoredLength,
    BadCounts,
    RepeatWithNoLength,
    TooManyLengths,
    NoEndCode,
    BadBlockType,
    TrailingData,
    OverSubscribed,
}

impl InflateError {
    pub fn text(self) -> &'static str {
        match self {
            InflateError::UnexpectedEnd => "unexpected end",
            InflateError::TooLarge => "output too large",
            InflateError::BadCode => "bad code",
            InflateError::BadLength => "bad length",
            InflateError::BadDistance => "bad distance",
            InflateError::DistanceTooFar => "distance too far",
            InflateError::BadStoredLength => "bad stored length",
            InflateError::BadCounts => "bad counts",
            InflateError::RepeatWithNoLength => "repeat with no length",
            InflateError::TooManyLengths => "too many lengths",
            InflateError::NoEndCode => "no end code",
            InflateError::BadBlockType => "bad block type",
            InflateError::TrailingData => "trailing data",
            InflateError::OverSubscribed => "over-subscribed code",
        }
    }
}

const LEN_BASE: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

fn build(lengths: &[u8]) -> Result<Huffman, InflateError> {
    let mut counts = [0u16; 16];
    for l in lengths {
        counts[*l as usize] += 1;
    }
    counts[0] = 0;
    let mut left: i32 = 1;
    for count in &counts[1..] {
        left = (left << 1) - i32::from(*count);
        if left < 0 {
            return Err(InflateError::OverSubscribed);
        }
    }
    let mut offs = [0u16; 16];
    for len in 1..15 {
        offs[len + 1] = offs[len] + counts[len];
    }
    let mut symbols = vec![0u16; lengths.len()];
    for (i, l) in lengths.iter().enumerate() {
        if *l != 0 {
            symbols[offs[*l as usize] as usize] = i as u16;
            offs[*l as usize] += 1;
        }
    }
    Ok(Huffman { counts, symbols })
}

struct Reader<'a> {
    input: &'a [u8],
    pos: usize,
    buf: u32,
    cnt: u32,
    out: Vec<u8>,
    max: usize,
}

impl Reader<'_> {
    fn bits(&mut self, need: u32) -> Result<u32, InflateError> {
        while self.cnt < need {
            let byte = *self
                .input
                .get(self.pos)
                .ok_or(InflateError::UnexpectedEnd)?;
            self.pos += 1;
            self.buf |= u32::from(byte) << self.cnt;
            self.cnt += 8;
        }
        let v = self.buf & ((1u32 << need) - 1);
        self.buf = self.buf.checked_shr(need).unwrap_or(0);
        self.cnt -= need;
        Ok(v)
    }

    fn ensure(&self, extra: usize) -> Result<(), InflateError> {
        match self.out.len() + extra > self.max {
            true => Err(InflateError::TooLarge),
            false => Ok(()),
        }
    }

    fn decode(&mut self, h: &Huffman) -> Result<usize, InflateError> {
        let (mut code, mut first, mut index): (i32, i32, i32) = (0, 0, 0);
        for len in 1..16 {
            code |= self.bits(1)? as i32;
            let count = i32::from(h.counts[len]);
            if code - count < first {
                return Ok(h.symbols[(index + (code - first)) as usize] as usize);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(InflateError::BadCode)
    }

    fn codes(&mut self, lit: &Huffman, dist: &Huffman) -> Result<(), InflateError> {
        loop {
            let sym = self.decode(lit)?;
            match sym {
                0..=255 => {
                    self.ensure(1)?;
                    self.out.push(sym as u8);
                }
                256 => return Ok(()),
                _ => {
                    let li = sym - 257;
                    if li >= 29 {
                        return Err(InflateError::BadLength);
                    }
                    let len = LEN_BASE[li] + self.bits(LEN_EXTRA[li])? as usize;
                    let di = self.decode(dist)?;
                    if di >= 30 {
                        return Err(InflateError::BadDistance);
                    }
                    let d = DIST_BASE[di] + self.bits(DIST_EXTRA[di])? as usize;
                    if d > self.out.len() {
                        return Err(InflateError::DistanceTooFar);
                    }
                    self.ensure(len)?;
                    for _ in 0..len {
                        let byte = self.out[self.out.len() - d];
                        self.out.push(byte);
                    }
                }
            }
        }
    }
}

/// The bytes raw DEFLATE holds, at most `max_out` of them.
pub fn inflate_raw(input: &[u8], max_out: usize) -> Result<Vec<u8>, InflateError> {
    let mut fixed = [0u8; 288];
    fixed[..144].fill(8);
    fixed[144..256].fill(9);
    fixed[256..280].fill(7);
    fixed[280..].fill(8);
    let fixed_lit = build(&fixed)?;
    let fixed_dist = build(&[5u8; 30])?;
    let mut r = Reader {
        input,
        pos: 0,
        buf: 0,
        cnt: 0,
        out: Vec::new(),
        max: max_out,
    };
    let mut last = 0;
    while last == 0 {
        last = r.bits(1)?;
        match r.bits(2)? {
            0 => {
                r.buf = 0;
                r.cnt = 0;
                let p = r.pos;
                if p + 4 > input.len() {
                    return Err(InflateError::UnexpectedEnd);
                }
                let len = usize::from(input[p]) | usize::from(input[p + 1]) << 8;
                let nlen = usize::from(input[p + 2]) | usize::from(input[p + 3]) << 8;
                r.pos += 4;
                if len != (!nlen & 0xffff) {
                    return Err(InflateError::BadStoredLength);
                }
                if r.pos + len > input.len() {
                    return Err(InflateError::UnexpectedEnd);
                }
                r.ensure(len)?;
                r.out.extend_from_slice(&input[r.pos..r.pos + len]);
                r.pos += len;
            }
            1 => r.codes(&fixed_lit, &fixed_dist)?,
            2 => {
                let nlen = r.bits(5)? as usize + 257;
                let ndist = r.bits(5)? as usize + 1;
                let ncode = r.bits(4)? as usize + 4;
                if nlen > 286 || ndist > 30 {
                    return Err(InflateError::BadCounts);
                }
                let mut cl = [0u8; 19];
                for at in CL_ORDER.iter().take(ncode) {
                    cl[*at] = r.bits(3)? as u8;
                }
                let clh = build(&cl)?;
                let mut lengths = vec![0u8; nlen + ndist];
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = r.decode(&clh)?;
                    if sym < 16 {
                        lengths[i] = sym as u8;
                        i += 1;
                        continue;
                    }
                    let (rep, val) = match sym {
                        16 => {
                            if i == 0 {
                                return Err(InflateError::RepeatWithNoLength);
                            }
                            (3 + r.bits(2)? as usize, lengths[i - 1])
                        }
                        17 => (3 + r.bits(3)? as usize, 0),
                        _ => (11 + r.bits(7)? as usize, 0),
                    };
                    if i + rep > nlen + ndist {
                        return Err(InflateError::TooManyLengths);
                    }
                    lengths[i..i + rep].fill(val);
                    i += rep;
                }
                if lengths[256] == 0 {
                    return Err(InflateError::NoEndCode);
                }
                let lit = build(&lengths[..nlen])?;
                let dist = build(&lengths[nlen..])?;
                r.codes(&lit, &dist)?;
            }
            _ => return Err(InflateError::BadBlockType),
        }
    }
    if r.pos != input.len() {
        return Err(InflateError::TrailingData);
    }
    Ok(r.out)
}

/// Valid raw DEFLATE made of stored blocks: no compression, but any inflater reads it.
pub fn store_raw(data: &[u8]) -> Vec<u8> {
    let blocks = data.len().div_ceil(0xffff).max(1);
    let mut out = Vec::with_capacity(data.len() + blocks * 5);
    for b in 0..blocks {
        let chunk = &data[(b * 0xffff).min(data.len())..((b + 1) * 0xffff).min(data.len())];
        let len = chunk.len() as u16;
        out.push(u8::from(b == blocks - 1));
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend(chunk);
    }
    out
}

/// A contact card's fields this version reads, checked with every signature; fields a newer
/// version adds are left out.
pub fn check_card(x: &Value) -> Option<Value> {
    let x = x.as_object()?;
    let mut c = Map::new();
    for k in ["v", "ik", "certs", "name", "sig_host"] {
        if let Some(v) = x.get(k) {
            c.insert(k.to_string(), v.clone());
        }
    }
    let ik = c.get("ik").filter(|ik| is_key_id(ik))?.as_str()?;
    let certs = c.get("certs")?.as_array()?;
    let name = c.get("name")?.as_str()?;
    let host = c.get("sig_host")?.as_str()?;
    let ok = crate::canonical::is_int(c.get("v")?, 1)
        && (1..=CERTS_MAX).contains(&certs.len())
        && name == clean_name(name)
        && !host.is_empty()
        && host.encode_utf16().count() <= HOST_MAX
        && certs.iter().all(|cert| verify_cert(cert, Some(ik)));
    ok.then_some(Value::Object(c))
}

/// The card a text holds, when it is one: its prefix, base64url, raw DEFLATE of canonical JSON
/// of at most [`JSON_MAX`] bytes, and a card that checks.
pub fn decode_card(text: &str) -> Option<Value> {
    let t = crate::bytes::trim(text);
    if !t.starts_with(PREFIX) || t.encode_utf16().count() > CARD_MAX {
        return None;
    }
    let raw = from_b64u(&t[PREFIX.len()..])?;
    let json = inflate_raw(&raw, JSON_MAX).ok()?;
    check_card(&parse_canonical_bytes(&json)?)
}

/// The code one identity shows another to scan: who shows it, whom it expects, and a nonce.
pub fn verify_code(mine: &str, theirs: &str, nonce: &[u8]) -> Option<String> {
    let body = canonical(&json!({ "a": mine, "b": theirs, "n": b64u(nonce) }))?;
    Some(format!("{VERIFY_PREFIX}{}", b64u(body.as_bytes())))
}

/// `{a, b, n}` of a verification code, when the text is one.
pub fn parse_verify_code(text: &str) -> Option<Value> {
    let t = crate::bytes::trim(text);
    if !t.starts_with(VERIFY_PREFIX) || t.encode_utf16().count() > 400 {
        return None;
    }
    let raw = from_b64u(&t[VERIFY_PREFIX.len()..])?;
    let v = parse_canonical_bytes(&raw)?;
    let m = v.as_object().filter(|m| m.len() == 3)?;
    let ok = m.get("a").is_some_and(is_key_id)
        && m.get("b").is_some_and(is_key_id)
        && m.get("n")
            .and_then(Value::as_str)
            .is_some_and(|n| bytes_of::<NONCE_LEN>(n).is_some());
    ok.then(|| v.clone())
}
