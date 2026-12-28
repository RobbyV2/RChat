//! The frames of a P2P session: a 5-byte header (type, payload length), handshake frames, and
//! data frames that carry AES-256-GCM ciphertext under a per-direction counter. The encrypted
//! hello negotiates the application codec before a message is cut into chunks.

use rchat_crypto::aead::{self, Aead};
use serde_json::Value;

pub const H1: u8 = 1;
pub const H2: u8 = 2;
pub const H3: u8 = 3;
pub const DATA: u8 = 16;
pub const B1: u8 = 32;
pub const B2: u8 = 33;
const TYPES: [u8; 6] = [H1, H2, H3, DATA, B1, B2];

pub const HEADER: usize = 5;
pub const FRAME_MAX: usize = 16 * 1024;
const DATA_HEADER: usize = 9;
const CHUNK_HEADER: usize = 5;
pub const TAG_LEN: usize = 16;
pub const CHUNK_DATA: usize = FRAME_MAX - CHUNK_HEADER - TAG_LEN;
pub const MESSAGE_MAX: usize = 1024 * 1024;
pub const WIRE_MAX: usize = HEADER + DATA_HEADER + FRAME_MAX;
pub const HANDSHAKE_MAX: usize = 48 * 1024;
pub const HANDSHAKE_WIRE_MAX: usize = HEADER + HANDSHAKE_MAX;
pub const CAPS_MAX: usize = 16;
/// The largest counter every client holds exactly.
pub const COUNTER_MAX: u64 = 9_007_199_254_740_991;

/// Why a frame, chunk or message was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    Short,
    Length,
    TooLarge,
    CounterExhausted,
    CounterReused,
    CounterSkipped,
    NotAuthentic,
    ShortData,
    CounterRange,
    ShortChunk,
    ChunkOrder,
    ChunkFlag,
    MessageTooLarge,
    NotJson,
    BadProtobuf,
    NoType,
    NoKeys,
    UnknownEpoch,
}

impl FrameError {
    /// The words a client logs for it.
    pub fn text(self) -> &'static str {
        match self {
            FrameError::Short => "short frame",
            FrameError::Length => "bad frame length",
            FrameError::TooLarge => "frame too large",
            FrameError::CounterExhausted => "counter exhausted",
            FrameError::CounterReused => "counter reused",
            FrameError::CounterSkipped => "counter skipped",
            FrameError::NotAuthentic => "frame did not authenticate",
            FrameError::ShortData => "short data frame",
            FrameError::CounterRange => "counter out of range",
            FrameError::ShortChunk => "short chunk",
            FrameError::ChunkOrder => "chunk out of order",
            FrameError::ChunkFlag => "bad chunk flag",
            FrameError::MessageTooLarge => "message too large",
            FrameError::NotJson => "message is not JSON",
            FrameError::BadProtobuf => "invalid peer protobuf",
            FrameError::NoType => "message has no type",
            FrameError::NoKeys => "no keys",
            FrameError::UnknownEpoch => "unknown epoch",
        }
    }
}

pub fn known_frame(kind: u8) -> bool {
    TYPES.contains(&kind)
}

fn handshake_frame(kind: u8) -> bool {
    matches!(kind, H1 | H2 | H3)
}

pub fn encode_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.push(kind);
    out.extend((payload.len() as u32).to_be_bytes());
    out.extend(payload);
    out
}

/// The type and payload of a frame.
pub fn decode_frame(raw: &[u8]) -> Result<(u8, &[u8]), FrameError> {
    if raw.len() < HEADER {
        return Err(FrameError::Short);
    }
    let len = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]) as usize;
    if len != raw.len() - HEADER {
        return Err(FrameError::Length);
    }
    let max = match handshake_frame(raw[0]) {
        true => HANDSHAKE_WIRE_MAX,
        false => WIRE_MAX,
    };
    if raw.len() > max {
        return Err(FrameError::TooLarge);
    }
    Ok((raw[0], &raw[HEADER..]))
}

pub fn nonce_of(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n
}

pub fn gcm_seal(key: &[u8; 32], nonce: &[u8; 12], pt: &[u8]) -> Vec<u8> {
    aead::seal(Aead::Aes256Gcm, key, nonce, &[], pt).expect("a 12-byte nonce")
}

pub fn gcm_open(key: &[u8; 32], nonce: &[u8; 12], ct: &[u8]) -> Option<Vec<u8>> {
    aead::open(Aead::Aes256Gcm, key, nonce, &[], ct).ok()
}

/// One direction of a session's key epoch: its key and the next counter.
pub struct Cipher {
    key: [u8; 32],
    next: u64,
    pub bytes: u64,
}

impl Cipher {
    pub fn new(key: [u8; 32]) -> Cipher {
        Cipher {
            key,
            next: 0,
            bytes: 0,
        }
    }

    pub fn counter(&self) -> u64 {
        self.next
    }

    pub fn seal(&mut self, pt: &[u8]) -> Result<(u64, Vec<u8>), FrameError> {
        let counter = self.next;
        if counter >= COUNTER_MAX {
            return Err(FrameError::CounterExhausted);
        }
        self.next += 1;
        self.bytes += pt.len() as u64;
        Ok((counter, gcm_seal(&self.key, &nonce_of(counter), pt)))
    }

    pub fn open(&mut self, counter: u64, ct: &[u8]) -> Result<Vec<u8>, FrameError> {
        if counter != self.next {
            return Err(match counter < self.next {
                true => FrameError::CounterReused,
                false => FrameError::CounterSkipped,
            });
        }
        self.next += 1;
        let pt = gcm_open(&self.key, &nonce_of(counter), ct).ok_or(FrameError::NotAuthentic)?;
        self.bytes += pt.len() as u64;
        Ok(pt)
    }
}

impl Drop for Cipher {
    fn drop(&mut self) {
        self.key = [0; 32];
    }
}

pub fn data_payload(epoch: u8, counter: u64, ct: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DATA_HEADER + ct.len());
    out.push(epoch);
    out.extend(counter.to_be_bytes());
    out.extend(ct);
    out
}

/// The epoch, counter and ciphertext of a data frame's payload.
pub fn parse_data(payload: &[u8]) -> Result<(u8, u64, &[u8]), FrameError> {
    if payload.len() < DATA_HEADER + TAG_LEN {
        return Err(FrameError::ShortData);
    }
    let counter = u64::from_be_bytes(payload[1..9].try_into().expect("8 bytes"));
    if counter > COUNTER_MAX {
        return Err(FrameError::CounterRange);
    }
    Ok((payload[0], counter, &payload[DATA_HEADER..]))
}

/// A message cut into chunks: a 4-byte sequence number, a last flag, then the data.
pub fn chunk(msg: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
    chunks(msg, None)
}

/// Bulk control frames also carry the one-byte part kind inside the sealed
/// payload. Keep the same wire maximum for both kinds of pipe.
pub fn bulk_chunks(msg: &[u8], kind: u8) -> Result<Vec<Vec<u8>>, FrameError> {
    chunks(msg, Some(kind))
}

fn chunks(msg: &[u8], kind: Option<u8>) -> Result<Vec<Vec<u8>>, FrameError> {
    if msg.len() > MESSAGE_MAX {
        return Err(FrameError::MessageTooLarge);
    }
    let capacity = CHUNK_DATA - usize::from(kind.is_some());
    let count = msg.len().div_ceil(capacity).max(1);
    Ok((0..count)
        .map(|seq| {
            let data = &msg[seq * capacity..((seq + 1) * capacity).min(msg.len())];
            let mut out =
                Vec::with_capacity(CHUNK_HEADER + data.len() + usize::from(kind.is_some()));
            if let Some(kind) = kind {
                out.push(kind);
            }
            out.extend((seq as u32).to_be_bytes());
            out.push(u8::from(seq == count - 1));
            out.extend(data);
            out
        })
        .collect())
}

/// Puts the chunks of one message back together, in order.
pub struct Reassembler {
    parts: Vec<Vec<u8>>,
    size: usize,
    max: usize,
}

impl Default for Reassembler {
    fn default() -> Reassembler {
        Reassembler::new(MESSAGE_MAX)
    }
}

impl Reassembler {
    pub fn new(max: usize) -> Reassembler {
        Reassembler {
            parts: Vec::new(),
            size: 0,
            max,
        }
    }

    /// The whole message once its last chunk is in.
    pub fn push(&mut self, pt: &[u8]) -> Result<Option<Vec<u8>>, FrameError> {
        if pt.len() < CHUNK_HEADER {
            return Err(FrameError::ShortChunk);
        }
        let seq = u32::from_be_bytes([pt[0], pt[1], pt[2], pt[3]]) as usize;
        if seq != self.parts.len() {
            return Err(FrameError::ChunkOrder);
        }
        let last = pt[4];
        if last > 1 {
            return Err(FrameError::ChunkFlag);
        }
        let data = &pt[CHUNK_HEADER..];
        self.size += data.len();
        if self.size > self.max {
            return Err(FrameError::MessageTooLarge);
        }
        self.parts.push(data.to_vec());
        if last == 0 {
            return Ok(None);
        }
        let whole = self.parts.concat();
        self.parts.clear();
        self.size = 0;
        Ok(Some(whole))
    }
}

/// A message's type, when the bytes are JSON of an object with a text `t` of at most 32
/// UTF-16 units.
pub fn decode_message(bytes: &[u8]) -> Result<Value, FrameError> {
    let text = std::str::from_utf8(bytes).map_err(|_| FrameError::NotJson)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = serde_json::from_str(text)
        .or_else(|_| serde_json::from_str(&whole_surrogates(text)))
        .map_err(|_| FrameError::NotJson)?;
    let typed = value
        .get("t")
        .and_then(Value::as_str)
        .is_some_and(|t| t.encode_utf16().count() <= 32);
    match value.is_object() && typed {
        true => Ok(value),
        false => Err(FrameError::NoType),
    }
}

/// JSON text with every escaped lone surrogate written as U+FFFD: a client's JSON reader takes
/// them in strings, so a message holding one is still a message.
fn whole_surrogates(text: &str) -> String {
    let unit = |at: usize| -> Option<u16> {
        let hex = text.get(at + 2..at + 6)?;
        (text.get(at..at + 2) == Some("\\u"))
            .then(|| u16::from_str_radix(hex, 16).ok())
            .flatten()
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with("\\\\") {
            out.push_str("\\\\");
            at += 2;
            continue;
        }
        if let Some(u) = unit(at) {
            let high = (0xd800..0xdc00).contains(&u);
            let low = (0xdc00..0xe000).contains(&u);
            let paired = high && unit(at + 6).is_some_and(|n| (0xdc00..0xe000).contains(&n));
            if paired {
                out.push_str(&text[at..at + 12]);
                at += 12;
                continue;
            }
            if high || low {
                out.push_str("\\ufffd");
                at += 6;
                continue;
            }
        }
        let c = rest.chars().next().expect("a character");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

/// The capabilities a peer lists in a link or heads frame: the first [`CAPS_MAX`]; none when
/// they are not a list of names.
pub fn read_caps(x: Option<&Value>) -> Option<Vec<String>> {
    let Some(x) = x else {
        return Some(Vec::new());
    };
    let caps: Vec<&Value> = x.as_array()?.iter().take(CAPS_MAX).collect();
    caps.iter()
        .map(|c| c.as_str().map(str::to_string))
        .collect()
}
