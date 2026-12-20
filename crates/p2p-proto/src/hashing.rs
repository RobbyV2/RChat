//! Block hashing of P2P files, the filter of event ids a peer holds, and the order gossip picks
//! members in.
//!
//! A file is split into 1 MiB blocks, `blocks[i] = SHA-256(block i)`, and its root is
//! `SHA-256("rchat-p2p-blob1\0" || size (u64, big endian) || blocks...)`.

use rchat_crypto::hash::Hash;

use crate::bytes::{b64u, from_b64u};

pub const TAG_BLOB: &str = "rchat-p2p-blob1\0";
pub use crate::content::{BLOCK, EMPTY_ROOT, block_count};
/// Block hashes are stored in pages of this many (32 bytes each), written once per file.
pub const HASH_PAGE: usize = 4096;

/// The root of a file of `size` bytes over its block hashes laid end to end (32 bytes each).
pub fn blob_root_of(size: u64, flat: &[u8]) -> String {
    let digest = rchat_crypto::hash::digest(
        Hash::Sha256,
        &[TAG_BLOB.as_bytes(), &size.to_be_bytes(), flat],
    );
    b64u(&digest)
}

// ----- The filter of held event ids -----

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const FILTER_MAX: usize = 512;

/// The value of a character of an id in the base64url alphabet; -1 for any other, as
/// `indexOf` answers.
fn digit(id: &[u16], i: usize) -> i32 {
    id.get(i)
        .and_then(|c| ALPHABET.iter().position(|a| u16::from(*a) == *c))
        .map_or(-1, |p| p as i32)
}

/// The four bits an id sets: four disjoint 18-bit slices of its first 12 characters.
fn positions(id: &str, len: usize, mut visit: impl FnMut(usize, u8) -> bool) -> bool {
    let units: Vec<u16> = id.encode_utf16().collect();
    for i in (0..12).step_by(3) {
        let word = (digit(&units, i) << 12) | (digit(&units, i + 1) << 6) | digit(&units, i + 2);
        let at = (word & (len as i32 * 8 - 1)) as usize;
        if !visit(at >> 3, 1 << (at & 7)) {
            return false;
        }
    }
    true
}

/// The filter of the first 256 ids: at least 8 bytes, a power of two, 16 bits per id.
pub fn have_filter(ids: &[String]) -> String {
    let n = ids.len().min(FILTER_MAX / 2);
    let len = (2 * n).max(8).next_power_of_two();
    let mut bytes = vec![0u8; len];
    for id in &ids[..n] {
        positions(id, len, |byte, mask| {
            bytes[byte] |= mask;
            true
        });
    }
    b64u(&bytes)
}

/// A peer's filter, when it is one.
pub struct HaveFilter(Vec<u8>);

impl HaveFilter {
    pub fn read(raw: &str) -> Option<HaveFilter> {
        if raw.encode_utf16().count() > (FILTER_MAX * 4).div_ceil(3) {
            return None;
        }
        let bytes = from_b64u(raw)?;
        (bytes.len() >= 8 && bytes.len().is_power_of_two()).then_some(HaveFilter(bytes))
    }

    /// Whether the peer may hold `id` (never false for one it holds).
    pub fn may_have(&self, id: &str) -> bool {
        positions(id, self.0.len(), |byte, mask| self.0[byte] & mask != 0)
    }
}

// ----- The order gossip picks members in -----

/// Every hour of uptime seen raises a member's weight by one, up to this.
pub const UP_WEIGHT_MAX: f64 = 4.0;
const HOUR: f64 = 3_600_000.0;

/// A member gossip may link to, with what raises its weight.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub ik: String,
    pub shared: f64,
    pub moderator: bool,
    pub live: bool,
    /// How long it has been seen up: its longest session, or the one open now (ms).
    pub up: f64,
}

/// FNV-1a over the UTF-16 units of `salt` and `ik`, as a number in [0, 1): a stable shuffle
/// within one sampling period.
pub fn salted(salt: &str, ik: &str) -> f64 {
    let mut h: u32 = 0x811c_9dc5;
    for unit in salt.encode_utf16().chain(ik.encode_utf16()) {
        h ^= u32::from(unit);
        h = h.wrapping_mul(0x0100_0193);
    }
    f64::from(h) / 4_294_967_296.0
}

pub fn weight_of(c: &Candidate) -> f64 {
    1.0 + c.shared
        + f64::from(u8::from(c.moderator))
        + f64::from(u8::from(c.live)) * 2.0
        + UP_WEIGHT_MAX.min(c.up / HOUR)
}

/// A weighted random order (Efraimidis-Spirakis): each member draws salted^(1/weight), highest
/// first, ties by id.
pub fn rank_candidates(list: &[Candidate], salt: &str) -> Vec<Candidate> {
    rank_indices(list, salt)
        .into_iter()
        .map(|i| list[i].clone())
        .collect()
}

/// Keep the original indices so mapping the result to host objects takes one pass, including
/// when several entries carry the same identity.
pub fn rank_indices(list: &[Candidate], salt: &str) -> Vec<usize> {
    let mut keyed: Vec<(f64, usize)> = list
        .iter()
        .enumerate()
        .map(|(i, c)| (salted(salt, &c.ik).powf(1.0 / weight_of(c)), i))
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| {
        kb.partial_cmp(ka)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| list[*a].ik.encode_utf16().cmp(list[*b].ik.encode_utf16()))
    });
    keyed.into_iter().map(|(_, i)| i).collect()
}
