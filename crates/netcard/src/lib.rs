#![forbid(unsafe_code)]

mod address;
pub mod ens;
pub mod routes;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use rchat_crypto::hash::sha256;
use rchat_crypto::kem::EncapsulationKey;
use rchat_crypto::sig::{SigningKey, VerifyingKey};
use rchat_fed::call::Origin;
use rchat_fed::keys::{self, KTY, KeySet, SUITE};
use rchat_fed::pb::{KeyEndorsement, Malformed, Ranged, decode_ranged};

pub mod wire {
    include!(concat!(env!("OUT_DIR"), "/rchat.net.v1.rs"));
}

pub use address::{Address, raw_cid, valid_hidden_host};
use wire::{AddressCard, AddressCardBody};

pub const CARD_MAX: usize = 64 * 1024;
const SIGNING_TAG: &[u8] = b"rchat-card1\0";
const SKEW: i64 = 300;
const KEYS_MAX: usize = 8;
const ROUTES_MAX: usize = 12;
const NAMES_MAX: usize = 4;
const SERVICES_MAX: usize = 8;

// Count both packed and unpacked enum entries before prost allocates the list.
fn surfaces(mut wire: &[u8]) -> Result<(), Malformed> {
    use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};
    let mut left = SERVICES_MAX;
    let mut one = |bytes: &mut &[u8]| -> Result<(), Malformed> {
        left = left.checked_sub(1).ok_or(Malformed::Range)?;
        decode_varint(bytes).map_err(|_| Malformed::Decode)?;
        Ok(())
    };
    while !wire.is_empty() {
        let (tag, kind) = decode_key(&mut wire).map_err(|_| Malformed::Decode)?;
        match (tag, kind) {
            (4, WireType::Varint) => one(&mut wire)?,
            (4, WireType::LengthDelimited) => {
                let n = decode_varint(&mut wire).map_err(|_| Malformed::Decode)?;
                let n = usize::try_from(n).map_err(|_| Malformed::TooLarge)?;
                let (mut packed, rest) = wire.split_at_checked(n).ok_or(Malformed::Decode)?;
                while !packed.is_empty() {
                    one(&mut packed)?;
                }
                wire = rest;
            }
            (4, _) => return Err(Malformed::Decode),
            _ => skip_field(kind, tag, &mut wire, DecodeContext::default())
                .map_err(|_| Malformed::Decode)?,
        }
    }
    Ok(())
}

impl Ranged for AddressCardBody {
    const REPEATED: &'static [(u32, usize)] = &[
        (8, ROUTES_MAX),
        (9, KEYS_MAX),
        (10, KEYS_MAX),
        (13, NAMES_MAX),
    ];

    fn check_child(tag: u32, bytes: &[u8]) -> Result<(), Malformed> {
        match tag {
            8 => surfaces(bytes),
            13 if bytes.len() > 128 => Err(Malformed::Range),
            _ => Ok(()),
        }
    }

    fn in_range(&self) -> bool {
        self.keys.len() <= KEYS_MAX
            && self.endorsements.len() <= KEYS_MAX
            && self.routes.len() <= ROUTES_MAX
            && self.names.len() <= NAMES_MAX
            && self.routes.iter().all(|r| r.serves.len() <= SERVICES_MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Length,
    Encoding,
    Version,
    Clock,
    Route,
    Key,
    Signature,
    Identity,
    Rollback,
    Equivocation,
}

fn printable(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_graphic())
}

fn kid(s: &str) -> bool {
    s.len() == 43
        && URL_SAFE_NO_PAD
            .decode(s)
            .is_ok_and(|bytes| bytes.len() == 32)
}

pub fn jwk(key: &VerifyingKey) -> Result<wire::Jwk, Error> {
    if key.suite() != SUITE {
        return Err(Error::Key);
    }
    Ok(wire::Jwk {
        kty: KTY.into(),
        public: URL_SAFE_NO_PAD.encode(key.encode()),
    })
}

fn key_set(body: &AddressCardBody) -> Result<KeySet, Error> {
    if body.keys.is_empty() || body.keys.len() > KEYS_MAX {
        return Err(Error::Key);
    }
    let mut list = Vec::with_capacity(body.keys.len());
    for entry in &body.keys {
        if entry.kty != KTY
            || entry.public.len() != ((SUITE.info().verifying_key_len + 1) * 4).div_ceil(3)
        {
            return Err(Error::Key);
        }
        list.push(keys::Jwk {
            kid: None,
            public: entry.public.clone(),
        });
    }
    keys::key_set(&list)
        .filter(|set| set.len() == list.len())
        .ok_or(Error::Key)
}

fn endorsements(body: &AddressCardBody) -> Result<Vec<KeyEndorsement>, Error> {
    if body.endorsements.len() > KEYS_MAX {
        return Err(Error::Length);
    }
    body.endorsements
        .iter()
        .map(|e| {
            if !kid(&e.new_kid)
                || !kid(&e.by_kid)
                || e.at < 0
                || e.at > body.issued.saturating_add(SKEW)
                || e.sig.len() != SUITE.info().signature_len + 1
            {
                return Err(Error::Key);
            }
            Ok(KeyEndorsement {
                new_kid: e.new_kid.clone(),
                by_kid: e.by_kid.clone(),
                at: e.at,
                sig: e.sig.clone(),
            })
        })
        .collect()
}

fn range(body: &AddressCardBody, now: i64) -> Result<(), Error> {
    if body.v != 1 {
        return Err(Error::Version);
    }
    let lifetime = if body.anchor { 400 } else { 30 } * 86400;
    if body.issued < 0
        || body.issued >= now.saturating_add(SKEW)
        || body.expires <= now.saturating_sub(SKEW)
        || body.expires <= body.issued
        || body.expires.saturating_sub(body.issued) > lifetime
    {
        return Err(Error::Clock);
    }
    if body.seq == 0
        || !printable(&body.instance_id, 64)
        || !printable(&body.release, 32)
        || !body.in_range()
        || body.routes.is_empty()
        || !body.names.iter().all(|s| printable(s, 128))
        || !address::cid(&body.client_cid)
    {
        return Err(Error::Length);
    }
    Ok(())
}

struct Parsed {
    origin: Origin,
    routes: Vec<Address>,
    keys: KeySet,
    endorsements: Vec<KeyEndorsement>,
    kem: EncapsulationKey,
}

fn parse(body: &AddressCardBody, now: i64) -> Result<Parsed, Error> {
    range(body, now)?;
    let origin = address::primary(&body.primary).ok_or(Error::Identity)?;
    let mut routes = Vec::with_capacity(body.routes.len());
    for raw in &body.routes {
        let Some(address) = address::checked(raw)? else {
            continue;
        };
        if routes
            .iter()
            .any(|other: &Address| other.kind == address.kind && other.raw == address.raw)
        {
            return Err(Error::Route);
        }
        routes.push(address);
    }
    if routes.is_empty() {
        return Err(Error::Route);
    }
    for route in routes.iter().filter(|route| route.peer.is_some()) {
        if !routes
            .iter()
            .any(|r| r.peer.is_none() && r.destination == route.destination)
        {
            return Err(Error::Route);
        }
    }
    let kem = EncapsulationKey::decode(&body.waku_hpke).map_err(|_| Error::Key)?;
    if kem.suite() != SUITE {
        return Err(Error::Key);
    }
    Ok(Parsed {
        origin,
        routes,
        keys: key_set(body)?,
        endorsements: endorsements(body)?,
        kem,
    })
}

pub fn sign(body: &AddressCardBody, signer: &SigningKey) -> Result<Vec<u8>, Error> {
    if body.encoded_len() > CARD_MAX || signer.suite() != SUITE {
        return Err(Error::Length);
    }
    let parsed = parse(body, body.issued)?;
    let kid = keys::thumbprint(signer.verifying_key());
    if !parsed.keys.contains_key(&kid) {
        return Err(Error::Key);
    }
    let body = body.encode_to_vec();
    let sig = signer.sign(&[SIGNING_TAG, &body].concat()).encode();
    let card = AddressCard { body, kid, sig };
    if card.encoded_len() > CARD_MAX {
        return Err(Error::Length);
    }
    Ok(card.encode_to_vec())
}

struct Candidate {
    card: Card,
    keys: KeySet,
    endorsements: Vec<KeyEndorsement>,
}

fn verify(bytes: &[u8], now: i64) -> Result<Candidate, Error> {
    if bytes.len() > CARD_MAX {
        return Err(Error::Length);
    }
    let signed = AddressCard::decode(bytes).map_err(|_| Error::Encoding)?;
    if !kid(&signed.kid) || signed.sig.len() != SUITE.info().signature_len + 1 {
        return Err(Error::Signature);
    }
    let body: AddressCardBody = decode_ranged(&signed.body, CARD_MAX).map_err(|e| match e {
        Malformed::TooLarge | Malformed::Range => Error::Length,
        Malformed::Decode => Error::Encoding,
    })?;
    let Parsed {
        origin,
        routes,
        keys,
        endorsements,
        kem,
    } = parse(&body, now)?;
    let key = keys.get(&signed.kid).ok_or(Error::Key)?;
    if !keys::verified(key, &[SIGNING_TAG, &signed.body].concat(), &signed.sig) {
        return Err(Error::Signature);
    }
    Ok(Candidate {
        card: Card {
            id: body.instance_id,
            origin,
            signer: signed.kid,
            digest: sha256(&signed.body),
            seq: body.seq,
            anchor: body.anchor,
            expires: body.expires,
            routes,
            kem,
            release: body.release,
            self_built: body.self_built,
            client_cid: body.client_cid,
        },
        keys,
        endorsements,
    })
}

pub struct Card {
    id: String,
    origin: Origin,
    signer: String,
    digest: [u8; 32],
    seq: u64,
    anchor: bool,
    expires: i64,
    routes: Vec<Address>,
    kem: EncapsulationKey,
    release: String,
    self_built: bool,
    client_cid: String,
}

impl Card {
    pub fn instance_id(&self) -> &str {
        &self.id
    }

    pub fn primary(&self) -> &Origin {
        &self.origin
    }

    pub fn signer(&self) -> &str {
        &self.signer
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn anchor(&self) -> bool {
        self.anchor
    }

    pub fn routes(&self) -> &[Address] {
        &self.routes
    }

    pub fn waku_key(&self) -> &EncapsulationKey {
        &self.kem
    }

    pub fn build(&self) -> (&str, &str, bool) {
        (&self.release, &self.client_cid, self.self_built)
    }
}

/// One account's trust and high-water marks for one instance.
pub struct Book {
    id: String,
    origin: Origin,
    trusted: KeySet,
    live: Option<Card>,
    anchor: Option<Card>,
}

impl Book {
    /// The transport supplies the primary it authenticated, independent of card contents.
    pub fn from_primary(origin: &Origin, bytes: &[u8], now: i64) -> Result<Self, Error> {
        let first = verify(bytes, now)?;
        if first.card.primary() != origin {
            return Err(Error::Identity);
        }
        Ok(Self::start(first))
    }

    /// The CID must come from the device's independently verified name record.
    pub fn from_anchor_cid(cid: &str, bytes: &[u8], now: i64) -> Result<Self, Error> {
        if bytes.len() > CARD_MAX || !address::cid(cid) || raw_cid(bytes) != cid {
            return Err(Error::Identity);
        }
        let first = verify(bytes, now)?;
        if !first.card.anchor {
            return Err(Error::Identity);
        }
        Ok(Self::start(first))
    }

    fn start(first: Candidate) -> Self {
        let Candidate { card, keys, .. } = first;
        let mut book = Self {
            id: card.id.clone(),
            origin: card.origin.clone(),
            trusted: keys,
            live: None,
            anchor: None,
        };
        book.record(card);
        book
    }

    fn record(&mut self, card: Card) {
        if card.anchor {
            self.anchor = Some(card);
        } else {
            self.live = Some(card);
        }
    }

    pub fn update(&mut self, bytes: &[u8], now: i64) -> Result<bool, Error> {
        let Candidate {
            card,
            mut keys,
            endorsements,
        } = verify(bytes, now)?;
        if card.id != self.id || card.origin != self.origin {
            return Err(Error::Identity);
        }
        let current = if card.anchor {
            &self.anchor
        } else {
            &self.live
        };
        if let Some(held) = current {
            if card.seq < held.seq {
                return Err(Error::Rollback);
            }
            if card.seq == held.seq {
                return if card.digest == held.digest && card.signer == held.signer {
                    Ok(false)
                } else {
                    Err(Error::Equivocation)
                };
            }
        }
        let rotated = keys::endorsed_within(
            &self.trusted,
            &keys,
            &endorsements,
            self.origin.as_str(),
            KEYS_MAX,
        );
        keys.retain(|kid, _| self.trusted.contains_key(kid) || rotated.kids.contains(kid));
        if !keys.contains_key(&card.signer) {
            return Err(Error::Identity);
        }
        if !card.anchor {
            self.trusted = keys;
        }
        self.record(card);
        Ok(true)
    }

    pub fn current(&self, now: i64) -> Option<&Card> {
        self.live
            .iter()
            .chain(self.anchor.iter())
            .find(|card| card.expires > now)
    }
}
