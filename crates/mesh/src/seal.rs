//! Key-bound counter reservations and packet authentication.

use crate::SUITE;
use crate::body::{self, Message, Prepared};
use crate::budget::{HEAD, UPLINK_TAG};
use crate::frame::{Head, Kind, VERSION, split};
use crate::keys::{Address, DeviceKey, KeyId, Reader};
use rchat_crypto::{aead, hash, random};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub type FrameHash = [u8; 16];

pub fn frame_hash(bytes: &[u8]) -> FrameHash {
    hash::sha256(bytes)[..16].try_into().expect("frame id")
}

fn tag(key: &[u8; 32], covered: &[u8]) -> [u8; UPLINK_TAG] {
    let digest = hash::hmac(
        SUITE.info().hash,
        key,
        &[b"rchat mesh uplink tag v1\0", covered],
    );
    digest[..UPLINK_TAG].try_into().expect("tag prefix")
}

pub fn check_uplink(bytes: &[u8], key: &[u8; 32]) -> bool {
    let Some(parts) = split(bytes) else {
        return false;
    };
    let expected = tag(key, &bytes[..bytes.len() - UPLINK_TAG]);
    bool::from(expected.as_slice().ct_eq(parts.uplink))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    ReadOnly,
    Unpaired,
    Licensed,
    BadDay,
    WrongTransport,
    Exhausted,
    Persistence,
    Crypto,
    Wait(u64),
}

/// A storage transaction scoped to one account and device. Hold the store
/// lock through commit. Save both returned fields together before reporting
/// success, and use the same device clock across all scopes.
pub trait Store {
    fn reserve(
        &mut self,
        key: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused>;
}

pub struct Advance {
    next: u64,
    sent_at: u64,
}

impl Advance {
    /// Next unused counter for this key and last send time for this device.
    pub fn fields(&self) -> (u64, u64) {
        (self.next, self.sent_at)
    }
}

pub struct Node {
    interval: u32,
}

impl Node {
    /// Issue only while the connected node has a known licensing state.
    /// Discard on disconnect or a settings change.
    pub fn connected(
        opted_in: bool,
        licensed: Option<bool>,
        interval_secs: u32,
    ) -> Result<Self, Refused> {
        if !opted_in || !(10..=3600).contains(&interval_secs) {
            return Err(Refused::Unpaired);
        }
        if licensed != Some(false) {
            return Err(Refused::Licensed);
        }
        Ok(Self {
            interval: interval_secs,
        })
    }
}

pub enum Authority<'a> {
    Hosted(&'a DeviceKey),
    Room,
    ReadOnly,
}

pub struct Send<'a> {
    pub node: &'a Node,
    pub authority: Authority<'a>,
    pub reader: &'a Reader,
    pub highest_accepted: Option<u32>,
    pub now_unix: u64,
}

impl Send<'_> {
    /// If encryption fails, the reserved counter stays spent. Retry a
    /// transmission with the same frame bytes instead of resealing it.
    pub fn seal(&self, msg: &Prepared, store: &mut impl Store) -> Result<Vec<u8>, Refused> {
        let a = self.reader.address();
        if a.p2p != msg.p2p || msg.kind == Kind::Ack {
            return Err(Refused::WrongTransport);
        }
        let minute = self
            .now_unix
            .checked_sub(crate::frame::EPOCH_UNIX)
            .ok_or(Refused::BadDay)?
            / 60;
        if minute > 0xff_ffff || minute / 1440 != u64::from(a.day) {
            return Err(Refused::BadDay);
        }
        let tag_key = match (&self.authority, self.reader.room_tag) {
            (Authority::ReadOnly, _) => return Err(Refused::ReadOnly),
            (Authority::Hosted(device), None) => device.uplink(a.day),
            (Authority::Room, Some(key)) => Zeroizing::new(key),
            _ => return Err(Refused::WrongTransport),
        };
        let floor = self.highest_accepted.map_or(0, |n| u64::from(n) + 1);
        let advance = store.reserve(self.reader.id(), |previous, last_send| {
            if let Some(last) = last_send {
                let until = last.saturating_add(u64::from(self.node.interval));
                if self.now_unix < until {
                    return Err(Refused::Wait(until - self.now_unix));
                }
            }
            let first = match previous {
                Some(n) => n,
                None => {
                    let bytes = random::array().map_err(|_| Refused::Crypto)?;
                    u64::from(u32::from_be_bytes(bytes) & 0x7fff_ffff)
                }
            };
            let counter = u32::try_from(first.max(floor)).map_err(|_| Refused::Exhausted)?;
            Ok(Advance {
                next: u64::from(counter) + 1,
                sent_at: self.now_unix,
            })
        })?;
        let head = Head {
            version: VERSION,
            p2p: a.p2p,
            kind: msg.kind as u8,
            route: a.route,
            space: a.space,
            sender: a.sender,
            counter: (advance.next - 1) as u32,
            minute: minute as u32,
        };
        let mut wire = head.encode().to_vec();
        wire.extend_from_slice(&msg.target);
        let sealed = aead::seal(
            SUITE.info().aead,
            &self.reader.key,
            &head.nonce(),
            &wire,
            &msg.body,
        )
        .map_err(|_| Refused::Crypto)?;
        wire.extend_from_slice(&sealed);
        let mac = tag(&tag_key, &wire);
        wire.extend_from_slice(&mac);
        Ok(wire)
    }
}

impl Reader {
    /// Opening proves possession of a shared key only. Keep the message
    /// unconfirmed until the sender's repost or the instance names its hash.
    pub fn open(&self, bytes: &[u8]) -> Option<Message> {
        self.open_with(bytes, false)
    }

    /// The hosted index can open an out-of-roots frame under the last
    /// day root. Epoch and room keys always require the exact day.
    pub(crate) fn open_hosted(&self, bytes: &[u8]) -> Option<Message> {
        self.open_with(bytes, true)
    }

    fn open_with(&self, bytes: &[u8], extend_day: bool) -> Option<Message> {
        let p = split(bytes)?;
        let mut address = self.address;
        if extend_day && !address.p2p && p.head.day() > address.day {
            address.day = p.head.day();
        }
        if Address::of(&p.head) != address {
            return None;
        }
        if let Some(key) = &self.room_tag
            && !check_uplink(bytes, key)
        {
            return None;
        }
        let plain = Zeroizing::new(
            aead::open(
                SUITE.info().aead,
                &self.key,
                &p.head.nonce(),
                &bytes[..HEAD + p.target.len()],
                p.sealed,
            )
            .ok()?,
        );
        body::parse(Kind::from_bits(p.head.kind)?, p.target, &plain, p.head.p2p)
    }
}
