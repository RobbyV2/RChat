//! The plaintext of a `Msg` frame: one flag byte, an optional reply reference, then text.
//! Reactions and deletes put their target reference in the clear part instead.

pub const REPLY_MESH: u8 = 0b0000_0001;
pub const REPLY_ID: u8 = 0b0000_0010;
/// Bits 2-3: how the text is coded. 2 and 3 are reserved.
pub const RAW: u8 = 0;
pub const BROTLI: u8 = 1;

/// A target: a mesh message (sender id and counter), a hosted message id, or a P2P room event
/// (the first 8 bytes of its id; when two events share them, the newer one in the room is meant).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Mesh([u8; 3], u32),
    Id(u64),
    Event([u8; 8]),
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn read_varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, byte) in b.iter().enumerate().take(10) {
        // At most one bit remains in byte ten. Reject redundant encodings.
        if (i == 9 && *byte > 1) || (i > 0 && *byte == 0) {
            return None;
        }
        v |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

/// A target reference: type byte, then 7 (mesh), a varint (id) or 8 bytes (event).
pub fn encode_target(t: &Target) -> Vec<u8> {
    let mut out = Vec::new();
    match t {
        Target::Mesh(s, c) => {
            out.push(1);
            out.extend_from_slice(s);
            out.extend_from_slice(&c.to_be_bytes());
        }
        Target::Id(id) => {
            out.push(2);
            varint(*id, &mut out);
        }
        Target::Event(e) => {
            out.push(3);
            out.extend_from_slice(e);
        }
    }
    out
}

pub fn decode_target(b: &[u8]) -> Option<(Target, usize)> {
    match *b.first()? {
        1 => Some((
            Target::Mesh(
                b.get(1..4)?.try_into().ok()?,
                u32::from_be_bytes(b.get(4..8)?.try_into().ok()?),
            ),
            8,
        )),
        2 => {
            let (v, n) = read_varint(b.get(1..)?)?;
            Some((Target::Id(v), 1 + n))
        }
        3 => Some((Target::Event(b.get(1..9)?.try_into().ok()?), 9)),
        _ => None,
    }
}

pub fn target_len(b: &[u8]) -> Option<usize> {
    decode_target(b).map(|(_, n)| n)
}

pub fn encode(reply: Option<&Target>, coding: u8, text: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8];
    match reply {
        Some(Target::Mesh(s, c)) => {
            out[0] |= REPLY_MESH;
            out.extend_from_slice(s);
            out.extend_from_slice(&c.to_be_bytes());
        }
        Some(t) => {
            out[0] |= REPLY_ID;
            out.extend_from_slice(&encode_target(t));
        }
        None => {}
    }
    out[0] |= (coding & 0b11) << 2;
    out.extend_from_slice(text);
    out
}

pub fn decode(b: &[u8]) -> Option<(Option<Target>, u8, &[u8])> {
    let flags = *b.first()?;
    if flags & 0xf0 != 0 || flags & 3 == 3 || (flags >> 2) > BROTLI {
        return None;
    }
    let mut at = 1;
    let reply = if flags & REPLY_MESH != 0 {
        let s: [u8; 3] = b.get(at..at + 3)?.try_into().ok()?;
        let c = u32::from_be_bytes(b.get(at + 3..at + 7)?.try_into().ok()?);
        at += 7;
        Some(Target::Mesh(s, c))
    } else if flags & REPLY_ID != 0 {
        let (t, n) = decode_target(b.get(at..)?)?;
        if matches!(t, Target::Mesh(..)) {
            return None;
        }
        at += n;
        Some(t)
    } else {
        None
    };
    Some((reply, (flags >> 2) & 0b11, b.get(at..)?))
}

use crate::budget::{BODY_MAX, DECODED_MAX};
use crate::codec;
use crate::frame::Kind;
use unicode_normalization::UnicodeNormalization;

#[derive(PartialEq, Eq)]
pub enum Message {
    Text { reply: Option<Target>, text: String },
    React { target: Target, emoji: String },
    Delete(Target),
    Ack(Vec<u32>),
}

impl Target {
    pub(crate) fn valid_in(self, p2p: bool) -> bool {
        match self {
            Target::Mesh(..) => true,
            Target::Event(_) => p2p,
            Target::Id(id) => !p2p && id != 0,
        }
    }
}

pub struct Prepared {
    pub(crate) kind: Kind,
    pub(crate) target: Vec<u8>,
    pub(crate) body: Vec<u8>,
    pub(crate) p2p: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Invalid {
    Text,
    Target,
    Emoji,
    Ack,
    TooLong { excess: usize },
}

fn normalize(text: &str) -> Option<String> {
    if text.len() > DECODED_MAX {
        return None;
    }
    let out: String = text
        .chars()
        .filter(|c| *c == '\n' || *c >= ' ')
        .nfc()
        .collect();
    (!out.trim().is_empty() && out.len() <= DECODED_MAX).then_some(out)
}

fn reaction(text: &str) -> Option<&str> {
    (text.len() <= 16 && emojis::get(text).is_some()).then_some(text)
}

impl Prepared {
    pub fn remaining(&self) -> usize {
        BODY_MAX - self.target.len() - self.body.len()
    }

    pub fn new(msg: &Message, p2p: bool) -> Result<Self, Invalid> {
        let mut target = Vec::new();
        let (kind, body) = match msg {
            Message::Text { reply, text } => {
                if reply.is_some_and(|r| !r.valid_in(p2p)) {
                    return Err(Invalid::Target);
                }
                let normalized = normalize(text).ok_or(Invalid::Text)?;
                let (coding, coded) = codec::code(normalized.as_bytes());
                (Kind::Msg, encode(reply.as_ref(), coding, &coded))
            }
            Message::React { target: t, .. } | Message::Delete(t) => {
                if !t.valid_in(p2p) {
                    return Err(Invalid::Target);
                }
                target = encode_target(t);
                if let Message::React { emoji, .. } = msg {
                    (
                        Kind::React,
                        reaction(emoji).ok_or(Invalid::Emoji)?.as_bytes().to_vec(),
                    )
                } else {
                    (Kind::Delete, vec![])
                }
            }
            Message::Ack(counters) => {
                if !(1..=40).contains(&counters.len()) {
                    return Err(Invalid::Ack);
                }
                (
                    Kind::Ack,
                    counters.iter().flat_map(|n| n.to_be_bytes()).collect(),
                )
            }
        };
        let used = target.len() + body.len();
        if used > BODY_MAX {
            return Err(Invalid::TooLong {
                excess: used - BODY_MAX,
            });
        }
        Ok(Self {
            kind,
            target,
            body,
            p2p,
        })
    }
}

pub(crate) fn parse(kind: Kind, target: &[u8], body: &[u8], p2p: bool) -> Option<Message> {
    let reference = || {
        let (t, len) = decode_target(target)?;
        (len == target.len() && t.valid_in(p2p)).then_some(t)
    };
    match kind {
        Kind::Msg => {
            let (reply, coding, bytes) = decode(body)?;
            if reply.is_some_and(|r| !r.valid_in(p2p)) {
                return None;
            }
            let raw = codec::decode(coding, bytes)?;
            let text = std::str::from_utf8(&raw).ok()?;
            if normalize(text)? != text {
                return None;
            }
            Some(Message::Text {
                reply,
                text: text.to_owned(),
            })
        }
        Kind::React => Some(Message::React {
            target: reference()?,
            emoji: reaction(std::str::from_utf8(body).ok()?)?.to_owned(),
        }),
        Kind::Delete if body.is_empty() => Some(Message::Delete(reference()?)),
        Kind::Ack if (4..=160).contains(&body.len()) && body.len().is_multiple_of(4) => {
            let counters = body
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| u32::from_be_bytes(*chunk))
                .collect();
            Some(Message::Ack(counters))
        }
        _ => None,
    }
}
