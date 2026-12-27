use data_encoding::BASE32_NOPAD;
use rchat_fed::call::{Origin, Ports};
use rchat_route::guard::{Destination, Host};
use sha3::{Digest, Sha3_256};

use crate::{Error, wire};
use wire::route::Kind;

fn base32(text: &str) -> Option<Vec<u8>> {
    if !text
        .bytes()
        .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
    {
        return None;
    }
    BASE32_NOPAD
        .decode(text.to_ascii_uppercase().as_bytes())
        .ok()
}

pub(crate) fn cid(text: &str) -> bool {
    if text.len() > 128 {
        return false;
    }
    text.strip_prefix('b')
        .and_then(base32)
        .is_some_and(|bytes| bytes.len() == 36 && matches!(bytes[..4], [1, 0x55 | 0x70, 0x12, 32]))
}

pub fn raw_cid(bytes: &[u8]) -> String {
    let mut raw = vec![1, 0x55, 0x12, 32];
    raw.extend_from_slice(&rchat_crypto::hash::sha256(bytes));
    format!("b{}", BASE32_NOPAD.encode(&raw).to_ascii_lowercase())
}

fn onion(label: &str) -> bool {
    if label.len() != 56 {
        return false;
    }
    let Some(bytes) = base32(label) else {
        return false;
    };
    if bytes.len() != 35 || bytes[34] != 3 {
        return false;
    }
    let digest = Sha3_256::new()
        .chain_update(b".onion checksum")
        .chain_update(&bytes[..32])
        .chain_update([3u8])
        .finalize();
    bytes[32..34] == digest[..2]
}

fn i2p(host: &str) -> bool {
    host.strip_suffix(".b32.i2p")
        .is_some_and(|s| s.len() == 52 && base32(s).is_some_and(|v| v.len() == 32))
}

pub(crate) fn primary(raw: &str) -> Option<Origin> {
    if raw.len() > 261 {
        return None;
    }
    let origin = Origin::accept(raw, &Ports::Any).ok()?;
    let dest = https(raw)?;
    let host = dest.host().as_str();
    if (host.ends_with(".onion") || host.ends_with(".i2p"))
        && (dest.port() != 443 || !(i2p(host) || host.strip_suffix(".onion").is_some_and(onion)))
    {
        return None;
    }
    Some(origin)
}

fn https(raw: &str) -> Option<Destination> {
    let authority = raw.strip_prefix("https://")?;
    if !rchat_fed::call::bare_origin(raw) {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((name, port)) => (name, port.parse().ok()?),
        None => (authority, 443),
    };
    let dest = Destination::new(host, port)?;
    if dest.host().as_str() != host
        || dest.host().blocked()
        || dest.host().literal().is_some()
        || !host.contains('.')
    {
        return None;
    }
    Some(dest)
}

/// Check a canonical bare host using the same rules as signed card routes.
pub fn valid_hidden_host(kind: Kind, host: &str) -> bool {
    match kind {
        Kind::Onion => host.strip_suffix(".onion").is_some_and(onion),
        Kind::I2p => i2p(host),
        _ => false,
    }
}

fn hidden(kind: Kind, raw: &str) -> Option<Destination> {
    let host = raw.strip_prefix("http://")?;
    if !valid_hidden_host(kind, host) {
        return None;
    }
    Destination::new(host, 80)
}

fn peer_id(s: &str) -> bool {
    if s.len() > 64 {
        return false;
    }
    let Ok(bytes) = bs58::decode(s).into_vec() else {
        return false;
    };
    match bytes.as_slice() {
        [0x12, 32, digest @ ..] => digest.len() == 32,
        [0, 36, 8, 1, 18, 32, key @ ..] => key.len() == 32,
        _ => false,
    }
}

fn peer(kind: Kind, address: &str) -> Option<(Destination, &str)> {
    let (path, protocol) = if kind == Kind::Waku {
        let (prefix, path) = address.split_once(' ')?;
        let id = prefix.strip_prefix("/rchat/1/i-")?;
        if !(8..=64).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return None;
        }
        (path, "waku")
    } else {
        (address, "libp2p")
    };
    let (base, peer) = path.rsplit_once("/p2p/")?;
    if !peer_id(peer) {
        return None;
    }
    let path = format!("%2Fapi%2Fv1%2Fnet%2F{protocol}");
    let base = base.strip_suffix(&path)?;
    if let Some(authority) = base.strip_prefix("/onion3/") {
        let label = authority.strip_suffix(":80/x-parity-ws/")?;
        if !onion(label) {
            return None;
        }
        return Some((Destination::new(&format!("{label}.onion"), 80)?, peer));
    }
    let authority = base.strip_suffix("/x-parity-wss/")?;
    let authority = authority
        .strip_prefix("/dns4/")
        .or_else(|| authority.strip_prefix("/dns6/"))?;
    let (name, port) = authority.split_once("/tcp/")?;
    let host = Host::parse(name)?;
    if host.as_str() != name
        || host.literal().is_some()
        || host.blocked()
        || !name.contains('.')
        || name.ends_with(".onion")
        || name.ends_with(".i2p")
        || port.starts_with('0')
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((Destination::new(name, port.parse().ok()?)?, peer))
}

#[derive(Clone)]
pub struct Address {
    pub(crate) kind: Kind,
    pub(crate) raw: String,
    pub(crate) destination: Destination,
    pub(crate) peer: Option<String>,
    pub(crate) services: Vec<i32>,
    pub(crate) weight: u32,
}

impl Address {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn destination(&self) -> &Destination {
        &self.destination
    }

    pub fn peer_id(&self) -> Option<&str> {
        self.peer.as_deref()
    }

    pub fn serves(&self, surface: wire::route::Surface) -> bool {
        self.services.contains(&(surface as i32))
    }
}

pub(crate) fn checked(route: &wire::Route) -> Result<Option<Address>, Error> {
    if route.address.len() > 300
        || !route.address.is_ascii()
        || route.weight > 100
        || route.serves.len() > crate::SERVICES_MAX
        || route.serves.is_empty()
    {
        return Err(Error::Route);
    }
    let Ok(kind) = Kind::try_from(route.kind) else {
        return Ok(None);
    };
    let raw = route.address.as_str();
    let (destination, peer) = match kind {
        Kind::Https => {
            let dest = https(raw).ok_or(Error::Route)?;
            let name = dest.host().as_str();
            if name.ends_with(".onion") || name.ends_with(".i2p") {
                return Err(Error::Route);
            }
            (dest, None)
        }
        Kind::Onion | Kind::I2p => (hidden(kind, raw).ok_or(Error::Route)?, None),
        Kind::Libp2p | Kind::Waku => {
            let (dest, peer) = peer(kind, raw).ok_or(Error::Route)?;
            (dest, Some(peer.to_string()))
        }
        Kind::Unspecified => return Err(Error::Route),
    };
    Ok(Some(Address {
        kind,
        destination,
        raw: raw.to_string(),
        peer,
        services: route.serves.clone(),
        weight: route.weight,
    }))
}
