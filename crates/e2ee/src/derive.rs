//! Values two people compare to verify each other (the fingerprint and safety number of their
//! account keys, and the short authentication string of an interactive check), and the keys
//! that seal files and the key backup.

use crate::Error;
use crate::codec::lp;
use crate::profile::KEY_SUITE;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rchat_crypto::kem::DecapsulationKey;
use sha2::{Digest, Sha256, Sha512};

const ROUNDS: usize = 5200;
const GROUPS: usize = 6;

/// The 30 digits of `username`'s account key `aek` (with its suite id): `h = 0x0000 || aek ||
/// username`, then 5,200 rounds of `h = SHA-512(h || aek)`; six big-endian 40-bit numbers of `h`
/// modulo 100,000.
pub fn fingerprint(aek: &[u8], username: &str) -> String {
    let mut h = [&[0u8, 0][..], aek, username.to_lowercase().as_bytes()].concat();
    for _ in 0..ROUNDS {
        h = Sha512::new()
            .chain_update(&h)
            .chain_update(aek)
            .finalize()
            .to_vec();
    }
    (0..GROUPS)
        .map(|i| {
            let n = h[i * 5..i * 5 + 5]
                .iter()
                .fold(0u64, |n, b| (n << 8) | u64::from(*b));
            format!("{:05}", n % 100_000)
        })
        .collect()
}

/// The safety number of two accounts: the fingerprint of the one whose lowercase username sorts
/// first, then the other's, in 12 groups of five digits.
pub fn safety_number(a: (&str, &[u8]), b: (&str, &[u8])) -> Vec<String> {
    let (first, second) = if a.0.to_lowercase() <= b.0.to_lowercase() {
        (a, b)
    } else {
        (b, a)
    };
    let digits = fingerprint(first.1, first.0) + &fingerprint(second.1, second.0);
    digits
        .as_bytes()
        .chunks(5)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect()
}

/// One side of an interactive check: its account, its device and its ephemeral public key.
pub struct SasSide<'a> {
    pub username: &'a str,
    pub device: &'a str,
    pub eph_pub: &'a [u8; 32],
}

/// `lp("rchat sas start v1") || txn || lp(username) || lp(device)` of the side that starts.
pub fn sas_start_bytes(txn: &[u8; 16], username: &str, device: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat sas start v1")?;
    out.extend_from_slice(txn);
    lp(&mut out, username.to_lowercase().as_bytes())?;
    lp(&mut out, device.as_bytes())?;
    Ok(out)
}

/// The starting side's commitment to its ephemeral key: `SHA-256(eph_pub || start_bytes)`.
pub fn sas_commit(eph_pub: &[u8; 32], start_bytes: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(eph_pub)
        .chain_update(start_bytes)
        .finalize()
        .into()
}

/// The transcript both sides derive from: `lp("rchat sas v1") || txn` and each side's
/// `lp(username) || lp(device) || eph_pub`, the starting side first.
pub fn sas_transcript(txn: &[u8; 16], a: &SasSide, b: &SasSide) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat sas v1")?;
    out.extend_from_slice(txn);
    for side in [a, b] {
        let SasSide {
            username,
            device,
            eph_pub,
        } = side;
        lp(&mut out, username.to_lowercase().as_bytes())?;
        lp(&mut out, device.as_bytes())?;
        out.extend_from_slice(*eph_pub);
    }
    Ok(out)
}

/// The X25519 secret both sides share.
pub fn sas_shared(own_secret: &[u8; 32], peer_pub: &[u8; 32]) -> [u8; 32] {
    x25519_dalek::x25519(*own_secret, *peer_pub)
}

fn expand<const N: usize>(shared: &[u8; 32], txn: &[u8; 16], info: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    Hkdf::<Sha256>::new(Some(txn), shared)
        .expand(info, &mut out)
        .expect("HKDF output within its bound");
    out
}

/// The six bytes both screens show as emoji.
pub fn sas_bytes(shared: &[u8; 32], txn: &[u8; 16], transcript: &[u8]) -> [u8; 6] {
    expand(shared, txn, transcript)
}

/// The seven 6-bit indices into the emoji table that the first 42 bits of `sas` give.
pub fn sas_emoji(sas: &[u8; 6]) -> [u8; 7] {
    let n = sas.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
    std::array::from_fn(|i| ((n >> (42 - 6 * i)) & 0x3f) as u8)
}

/// The key each side MACs its keys with once the user confirms the match:
/// HKDF(shared, txn, `lp("rchat sas mac v1") || transcript`).
pub fn sas_mac_key(
    shared: &[u8; 32],
    txn: &[u8; 16],
    transcript: &[u8],
) -> Result<[u8; 32], Error> {
    let mut info = Vec::new();
    lp(&mut info, b"rchat sas mac v1")?;
    info.extend_from_slice(transcript);
    Ok(expand(shared, txn, &info))
}

/// `HMAC-SHA256(key, lp(label) || value)`, with `label` `aek` for the account key and `device`
/// for the device's signature key.
pub fn sas_mac(key: &[u8; 32], label: &str, value: &[u8]) -> Result<[u8; 32], Error> {
    let mut input = Vec::new();
    lp(&mut input, label.as_bytes())?;
    input.extend_from_slice(value);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes a key of any size");
    mac.update(&input);
    Ok(mac.finalize().into_bytes().into())
}

/// The plaintext bytes in each sealed chunk of a file.
pub const FILE_CHUNK: usize = 65_536;
const FILE_TAG: usize = 16;

/// The authenticated data of chunk `index` of a sealed file: `lp("rchat file v1") ||
/// u32(index) || u8(last)`.
pub fn file_aad(index: u32, last: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    let _ = lp(&mut out, b"rchat file v1");
    out.extend_from_slice(&index.to_be_bytes());
    out.push(u8::from(last));
    out
}

fn file_nonce(prefix: &[u8; 8], index: u32) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(prefix);
    nonce[8..].copy_from_slice(&index.to_be_bytes());
    nonce
}

/// How many chunks a file of `size` bytes is sealed in: at least one.
pub fn file_chunks(size: u64) -> u64 {
    size.div_ceil(FILE_CHUNK as u64).max(1)
}

/// Seals `data`, zero-padded to a multiple of `FILE_CHUNK`, chunk by chunk with AES-256-GCM
/// under `key`, the nonce `prefix || u32(index)` and `file_aad`.
pub fn seal_file(key: &[u8; 32], prefix: &[u8; 8], data: &[u8]) -> Result<Vec<u8>, Error> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    let n = file_chunks(data.len() as u64);
    let cipher = aes_gcm::Aes256Gcm::new(key.into());
    let mut out = Vec::with_capacity(n as usize * (FILE_CHUNK + FILE_TAG));
    for index in 0..n {
        let at = index as usize * FILE_CHUNK;
        let mut chunk = data.get(at..).unwrap_or_default().to_vec();
        chunk.truncate(FILE_CHUNK);
        chunk.resize(FILE_CHUNK, 0);
        let index = u32::try_from(index).map_err(|_| Error::TooLong)?;
        let aad = file_aad(index, u64::from(index) + 1 == n);
        let sealed = cipher
            .encrypt(
                aes_gcm::Nonce::from_slice(&file_nonce(prefix, index)),
                Payload {
                    msg: &chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Envelope)?;
        out.extend_from_slice(&sealed);
    }
    Ok(out)
}

/// Opens a file sealed by `seal_file` whose real length is `size`.
pub fn open_file(
    key: &[u8; 32],
    prefix: &[u8; 8],
    sealed: &[u8],
    size: u64,
) -> Result<Vec<u8>, Error> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    let n = file_chunks(size);
    let step = FILE_CHUNK + FILE_TAG;
    if sealed.len() as u64 != n * step as u64 {
        return Err(Error::Decrypt);
    }
    let cipher = aes_gcm::Aes256Gcm::new(key.into());
    let mut out = Vec::with_capacity(n as usize * FILE_CHUNK);
    for (index, chunk) in sealed.chunks(step).enumerate() {
        let index = u32::try_from(index).map_err(|_| Error::Decrypt)?;
        let aad = file_aad(index, u64::from(index) + 1 == n);
        let plain = cipher
            .decrypt(
                aes_gcm::Nonce::from_slice(&file_nonce(prefix, index)),
                Payload {
                    msg: chunk,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::Decrypt)?;
        out.extend_from_slice(&plain);
    }
    let size = usize::try_from(size).map_err(|_| Error::Decrypt)?;
    if out[size..].iter().any(|b| *b != 0) {
        return Err(Error::Decrypt);
    }
    out.truncate(size);
    Ok(out)
}

/// The phrase key of the key backup: the seed `HKDF-Expand(e2ee_root, lp("rchat e2ee phrase kem
/// v1"), 32)`, where `e2ee_root` is `derive(seed, 'e2ee')`, and the profile's sealing key of that
/// seed, with its suite id.
pub fn phrase_key(e2ee_root: &[u8; 32]) -> Result<([u8; 32], Vec<u8>), Error> {
    let mut info = Vec::new();
    lp(&mut info, b"rchat e2ee phrase kem v1")?;
    let mut seed = [0u8; 32];
    Hkdf::<Sha256>::from_prk(e2ee_root)
        .map_err(|_| Error::TooLong)?
        .expand(&info, &mut seed)
        .map_err(|_| Error::TooLong)?;
    let public = DecapsulationKey::from_seed(KEY_SUITE, &seed)
        .encapsulation_key()
        .encode();
    Ok((seed, public))
}

/// The HPKE info a backup header is sealed under: `lp("rchat e2ee header v1") || lp(username) ||
/// u32 version`.
pub fn header_info(username: &str, version: u32) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat e2ee header v1")?;
    lp(&mut out, username.as_bytes())?;
    out.extend_from_slice(&version.to_be_bytes());
    Ok(out)
}

/// The key of one backup item: `HKDF-Expand(items_key, lp("rchat e2ee item v1") ||
/// lp(username) || lp(kind) || lp(item) || u32 version, 32)`.
pub fn item_key(
    items_key: &[u8; 32],
    username: &str,
    kind: &str,
    item: &str,
    version: u32,
) -> Result<[u8; 32], Error> {
    let mut info = Vec::new();
    lp(&mut info, b"rchat e2ee item v1")?;
    lp(&mut info, username.as_bytes())?;
    lp(&mut info, kind.as_bytes())?;
    lp(&mut info, item.as_bytes())?;
    info.extend_from_slice(&version.to_be_bytes());
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::from_prk(items_key)
        .map_err(|_| Error::TooLong)?
        .expand(&info, &mut out)
        .map_err(|_| Error::TooLong)?;
    Ok(out)
}

/// A backup item: the 12-byte `nonce`, then `plain` under AES-256-GCM with `key`.
pub fn seal_item(key: &[u8; 32], nonce: &[u8; 12], plain: &[u8]) -> Result<Vec<u8>, Error> {
    use aes_gcm::aead::{Aead, KeyInit};
    let sealed = aes_gcm::Aes256Gcm::new(key.into())
        .encrypt(aes_gcm::Nonce::from_slice(nonce), plain)
        .map_err(|_| Error::Envelope)?;
    Ok([nonce.as_slice(), &sealed].concat())
}

/// Opens what `seal_item` made.
pub fn open_item(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    use aes_gcm::aead::{Aead, KeyInit};
    if sealed.len() < 12 + FILE_TAG {
        return Err(Error::Decrypt);
    }
    let (nonce, ct) = sealed.split_at(12);
    aes_gcm::Aes256Gcm::new(key.into())
        .decrypt(aes_gcm::Nonce::from_slice(nonce), ct)
        .map_err(|_| Error::Decrypt)
}

/// A call's secret at one epoch and `mode_seq`, from that epoch's `call_root`.
pub fn call_secret(
    call_root: &[u8; 32],
    scope: &str,
    call_id: &[u8; 16],
    mode_seq: u32,
) -> Result<[u8; 32], Error> {
    let mut info = Vec::new();
    lp(&mut info, b"rchat sframe v1")?;
    lp(&mut info, scope.as_bytes())?;
    info.extend_from_slice(call_id);
    info.extend_from_slice(&mode_seq.to_be_bytes());
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::from_prk(call_root)
        .map_err(|_| Error::TooLong)?
        .expand(&info, &mut out)
        .map_err(|_| Error::TooLong)?;
    Ok(out)
}

/// The AES-128-GCM key of one sender transform: a leaf's source with its instance.
pub fn frame_key(
    call_secret: &[u8; 32],
    leaf: u32,
    source: u8,
    instance: &[u8; 12],
) -> Result<[u8; 16], Error> {
    let mut info = Vec::new();
    lp(&mut info, b"rchat sframe key v2")?;
    info.extend_from_slice(&leaf.to_be_bytes());
    info.push(source);
    info.extend_from_slice(instance);
    let mut out = [0u8; 16];
    Hkdf::<Sha256>::from_prk(call_secret)
        .map_err(|_| Error::TooLong)?
        .expand(&info, &mut out)
        .map_err(|_| Error::TooLong)?;
    Ok(out)
}

/// The key id a frame header carries: leaf, `mode_seq` parity, source and epoch low byte.
pub fn frame_id(leaf: u32, mode_seq: u32, source: u8, epoch: u64) -> u64 {
    (u64::from(leaf) << 16)
        | (u64::from(mode_seq % 2) << 15)
        | (u64::from(source) << 8)
        | (epoch % 256)
}

/// The bytes a device signs for a call frame: the label, then the frame's JSON body.
pub fn call_sig_input(body: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat call v1")?;
    out.extend_from_slice(body.as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safety_number_is_the_same_from_both_sides() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let ab = safety_number(("Alice", &a), ("bob", &b));
        assert_eq!(ab, safety_number(("bob", &b), ("Alice", &a)));
        assert_eq!(ab.len(), 12);
        assert!(ab.iter().all(|g| g.len() == 5));
        assert_eq!(
            ab.concat(),
            fingerprint(&a, "alice") + &fingerprint(&b, "bob")
        );
        assert_ne!(ab, safety_number(("alice", &a), ("bob", &[3u8; 32])));
    }

    #[test]
    fn emoji_take_the_first_42_bits() {
        assert_eq!(sas_emoji(&[0xff; 6]), [63; 7]);
        assert_eq!(
            sas_emoji(&[0x04, 0x10, 0x41, 0x00, 0x00, 0x3f]),
            [1, 1, 1, 1, 0, 0, 0]
        );
    }
}
