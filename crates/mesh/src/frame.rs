use crate::budget::{FRAME_MAX, HEAD, TAG, UPLINK_TAG};

pub const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Msg = 1,
    React = 2,
    Delete = 3,
    Ack = 4,
}

impl Kind {
    pub fn from_bits(b: u8) -> Option<Kind> {
        match b {
            1 => Some(Kind::Msg),
            2 => Some(Kind::React),
            3 => Some(Kind::Delete),
            4 => Some(Kind::Ack),
            _ => None,
        }
    }
    /// Reactions and deletes carry their target in the clear associated data, so the instance
    /// can attach them without reading the body.
    pub fn has_target(self) -> bool {
        matches!(self, Kind::React | Kind::Delete)
    }
}

/// The clear part of a frame: what gateways route on and what the AEAD binds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub version: u8,
    /// The route is a P2P room's short id, not an instance's.
    pub p2p: bool,
    pub kind: u8,
    /// Short instance id (hosted) or short room id (P2P), 4 bytes.
    pub route: [u8; 4],
    /// Short space id of this generation, 3 bytes.
    pub space: [u8; 3],
    /// Short sender id of this generation, 3 bytes.
    pub sender: [u8; 3],
    pub counter: u32,
    /// Minutes since 2026-01-01T00:00Z, modulo 2^24 (31.9 years).
    pub minute: u32,
}

pub const EPOCH_UNIX: u64 = 1_767_225_600;

impl Head {
    pub fn encode(&self) -> [u8; HEAD] {
        let mut h = [0u8; HEAD];
        h[0] = (self.version & 0b11) << 6 | (self.p2p as u8) << 5 | (self.kind & 0b1_1111);
        h[1..5].copy_from_slice(&self.route);
        h[5..8].copy_from_slice(&self.space);
        h[8..11].copy_from_slice(&self.sender);
        h[11..15].copy_from_slice(&self.counter.to_be_bytes());
        h[15..18].copy_from_slice(&self.minute.to_be_bytes()[1..4]);
        h
    }

    pub fn decode(b: &[u8]) -> Option<Head> {
        if b.len() < HEAD {
            return None;
        }
        Some(Head {
            version: b[0] >> 6,
            p2p: b[0] & 0b10_0000 != 0,
            kind: b[0] & 0b1_1111,
            route: b[1..5].try_into().ok()?,
            space: b[5..8].try_into().ok()?,
            sender: b[8..11].try_into().ok()?,
            counter: u32::from_be_bytes(b[11..15].try_into().ok()?),
            minute: u32::from_be_bytes([0, b[15], b[16], b[17]]),
        })
    }

    /// The AES-GCM nonce: sender, counter and minute. A sender key never repeats a counter.
    pub fn nonce(&self) -> [u8; 12] {
        let h = self.encode();
        let mut n = [0u8; 12];
        n[0..10].copy_from_slice(&h[8..18]);
        n
    }

    pub fn day(&self) -> u32 {
        self.minute / 1440
    }
}

pub fn minute_of(unix: u64) -> u32 {
    (unix.saturating_sub(EPOCH_UNIX) / 60) as u32 & 0x00ff_ffff
}

/// The parts of a frame on the radio: head, clear target (reactions and deletes), sealed body,
/// uplink tag.
pub struct Parts<'a> {
    pub head: Head,
    pub target: &'a [u8],
    pub sealed: &'a [u8],
    pub uplink: &'a [u8],
}

pub fn split(b: &[u8]) -> Option<Parts<'_>> {
    if b.len() > FRAME_MAX || b.len() < HEAD + TAG + UPLINK_TAG {
        return None;
    }
    let head = Head::decode(b)?;
    if head.version != VERSION {
        return None;
    }
    let kind = Kind::from_bits(head.kind)?;
    let mut at = HEAD;
    let target_len = if kind.has_target() {
        crate::body::target_len(b.get(at..)?)?
    } else {
        0
    };
    let target = b.get(at..at + target_len)?;
    at += target_len;
    let end = b.len() - UPLINK_TAG;
    if end < at + TAG {
        return None;
    }
    Some(Parts {
        head,
        target,
        sealed: &b[at..end],
        uplink: &b[end..],
    })
}
