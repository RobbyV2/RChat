//! TURN over a binary WebSocket subprotocol on the instance's public address.
#![forbid(unsafe_code)]
mod ticket;
pub use ticket::{PROTOCOL, Ticket, offered, select};

pub const TURN_FRAME_MAX: usize = 65_539;
pub const SESSION_BUFFER_MAX: usize = 64 * 1024;
pub const OUTBOUND_QUEUE_MAX: usize = 512 * 1024;
pub const ALLOCATE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
pub const EMPTY_SOCKET: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Frame<'a> {
    Open(u16),
    Data(u16, &'a [u8]),
    Close(u16),
    Refused(u16, u8),
    Renew(&'a str),
}

impl<'a> Frame<'a> {
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let [a, b, op, rest @ ..] = bytes else {
            return None;
        };
        let id = u16::from_be_bytes([*a, *b]);
        match (op, rest) {
            (0, []) => Some(Self::Open(id)),
            (1, packet) if valid_packet(packet) => Some(Self::Data(id, packet)),
            (2, []) => Some(Self::Close(id)),
            (3, [reason]) => Some(Self::Refused(id, *reason)),
            (4, value) if id == 0 && ticket::encoded(value) => {
                Some(Self::Renew(std::str::from_utf8(value).ok()?))
            }
            _ => None,
        }
    }

    pub fn encode(self) -> Vec<u8> {
        let (id, op, payload): (u16, u8, &[u8]) = match &self {
            Self::Open(id) => (*id, 0, &[]),
            Self::Data(id, packet) => (*id, 1, packet),
            Self::Close(id) => (*id, 2, &[]),
            Self::Refused(id, reason) => (*id, 3, std::slice::from_ref(reason)),
            Self::Renew(ticket) => (0, 4, ticket.as_bytes()),
        };
        let mut out = Vec::with_capacity(3 + payload.len());
        out.extend_from_slice(&id.to_be_bytes());
        out.push(op);
        out.extend_from_slice(payload);
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

fn length(bytes: &[u8]) -> Result<usize, Malformed> {
    let n = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
    let len = match bytes[0] {
        0..=0x3f if n.is_multiple_of(4) => 20 + n,
        0x40..=0x7f => 4 + n,
        _ => return Err(Malformed),
    };
    if len > TURN_FRAME_MAX {
        return Err(Malformed);
    }
    if bytes[0] < 0x40 && bytes.len() >= 8 && bytes[4..8] != [0x21, 0x12, 0xa4, 0x42] {
        return Err(Malformed);
    }
    Ok(len)
}

fn valid_packet(packet: &[u8]) -> bool {
    packet.len() >= 4 && length(packet) == Ok(packet.len())
}

/// A complete RFC 8656 message without transport padding, and how many stream bytes to consume.
pub fn next_packet(bytes: &[u8]) -> Result<Option<(&[u8], usize)>, Malformed> {
    if bytes.len() < 4 {
        return Ok(None);
    }
    let len = length(bytes)?;
    let consumed = len.next_multiple_of(4);
    if bytes.len() < consumed {
        return Ok(None);
    }
    Ok(Some((&bytes[..len], consumed)))
}

pub fn padded(packet: &[u8]) -> Vec<u8> {
    let mut out = packet.to_vec();
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// None is a request without a username, as in the initial unauthenticated Allocate.
/// Credential verification belongs to the TURN server.
pub fn username(packet: &[u8]) -> Result<Option<&str>, Malformed> {
    if !valid_packet(packet) {
        return Err(Malformed);
    }
    if packet[0] >= 0x40 {
        return Ok(None);
    }
    let mut attrs = &packet[20..];
    let mut user = None;
    while !attrs.is_empty() {
        let [a, b, c, d, rest @ ..] = attrs else {
            return Err(Malformed);
        };
        let len = usize::from(u16::from_be_bytes([*c, *d]));
        if [*a, *b] == [0, 6] {
            if user.is_some() {
                return Err(Malformed);
            }
            user = Some(
                std::str::from_utf8(rest.get(..len).ok_or(Malformed)?).map_err(|_| Malformed)?,
            );
        }
        attrs = rest.get(len.next_multiple_of(4)..).ok_or(Malformed)?;
    }
    Ok(user)
}

pub fn accepts_allocate(packet: &[u8], grant_username: &str, now_secs: u64) -> bool {
    if !packet.starts_with(&[0, 3]) {
        return false;
    }
    let Ok(Some(user)) = username(packet) else {
        return false;
    };
    let Some((expiry, opaque)) = user.split_once(':') else {
        return false;
    };
    let Some((_, expected)) = grant_username.split_once(':') else {
        return false;
    };
    ticket::opaque_ok(opaque)
        && opaque == expected
        && expiry.bytes().all(|b| b.is_ascii_digit())
        && expiry
            .parse::<u64>()
            .is_ok_and(|expires| expires > now_secs)
}

#[cfg(test)]
mod tests;
