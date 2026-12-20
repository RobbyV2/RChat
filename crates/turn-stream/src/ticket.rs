use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub const PROTOCOL: &str = "rchat-relay";
const DOMAIN: &[u8] = b"rchat-relay-stream2";
const TTL: u64 = 600;
const TICKET_BYTES: usize = 16 + 8 + 32;

pub fn offered(ticket: &str) -> String {
    format!("{PROTOCOL}, {PROTOCOL}.{ticket}")
}

/// Only the bare protocol is selected. Its sibling carries a ticket in the request only.
pub fn select(offers: &str) -> Option<&str> {
    let mut protocol = false;
    let mut ticket = None;
    for offer in offers.split(',').map(str::trim) {
        if offer == PROTOCOL {
            protocol = true;
        }
        if let Some(value) = offer
            .strip_prefix(PROTOCOL)
            .and_then(|s| s.strip_prefix('.'))
        {
            if ticket.is_some() || !encoded(value.as_bytes()) {
                return None;
            }
            ticket = Some(value);
        }
    }
    ticket.filter(|_| protocol)
}

pub(super) fn encoded(bytes: &[u8]) -> bool {
    bytes.len() == (TICKET_BYTES * 8).div_ceil(6)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn opaque_ok(opaque: &str) -> bool {
    opaque.len() == 16
        && opaque
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn mac(secret: &[u8], fields: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::new_from_slice(secret).expect("arbitrary HMAC key length");
    mac.update(DOMAIN);
    mac.update(fields);
    mac
}

pub struct Ticket {
    opaque: String,
    expires_at: u64,
}

impl Ticket {
    pub fn issue(secret: &[u8], opaque: &str, now: u64) -> Option<(String, u64)> {
        if secret.is_empty() || !opaque_ok(opaque) {
            return None;
        }
        let expires = now.checked_add(TTL)?;
        let mut bytes = [0u8; TICKET_BYTES];
        bytes[..16].copy_from_slice(opaque.as_bytes());
        bytes[16..24].copy_from_slice(&expires.to_be_bytes());
        let tag = mac(secret, &bytes[..24]).finalize().into_bytes();
        bytes[24..].copy_from_slice(&tag);
        Some((URL_SAFE_NO_PAD.encode(bytes), expires))
    }

    pub fn verify(secret: &[u8], ticket: &str, now: u64) -> Option<Self> {
        if secret.is_empty() || !encoded(ticket.as_bytes()) {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(ticket).ok()?;
        if bytes.len() != TICKET_BYTES {
            return None;
        }
        mac(secret, &bytes[..24]).verify_slice(&bytes[24..]).ok()?;
        let opaque = std::str::from_utf8(&bytes[..16]).ok()?;
        let expires_at = u64::from_be_bytes(bytes[16..24].try_into().ok()?);
        if !opaque_ok(opaque) || expires_at <= now || expires_at > now.saturating_add(TTL) {
            return None;
        }
        Some(Self {
            opaque: opaque.into(),
            expires_at,
        })
    }

    pub fn issued_at(&self) -> u64 {
        self.expires_at.saturating_sub(TTL)
    }
    pub fn opaque(&self) -> &str {
        &self.opaque
    }
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}
