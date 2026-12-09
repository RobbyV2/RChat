//! The envelope all encrypted content travels in: its bytes, its keys, its padding and the
//! commitment a report reveals.

use crate::Error;
use crate::codec::{hex, lp, opaque};
use crate::notice::Pad;
use crate::profile::KEY_SUITE;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use rchat_crypto::hash::{Hash, hmac};
use sha2::Sha256;
use tls_codec::{Deserialize as _, VLBytes};

/// The most bytes a padded plaintext holds.
pub const ENVELOPE_MAX: usize = 65_536;

const VERSION: u8 = 1;
const TAG_LEN: usize = 16;
/// A signature by a leaf of the profile's suite, with its suite id: every leaf of a group the
/// profile runs.
pub const SIG_LEN: usize = 1 + KEY_SUITE.info().signature_len;
/// A signature by the bare Ed25519 key of a device made before the profile's suite.
const BARE_SIG_LEN: usize = 64;

/// Encrypted content with the header the delivery service routes it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub group_id: Vec<u8>,
    pub epoch: u64,
    pub sender_leaf: u32,
    /// 0, or a disappearing timer in seconds.
    pub timer: u32,
    /// The timer's window the content was sealed in; 0 without a timer.
    pub window: u32,
    pub nonce: [u8; 12],
    pub ciphertext: Vec<u8>,
}

fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], Error> {
    let (head, tail) = rest.split_first_chunk::<N>().ok_or(Error::Envelope)?;
    *rest = tail;
    Ok(*head)
}

fn read(rest: &mut &[u8]) -> Result<Vec<u8>, Error> {
    VLBytes::tls_deserialize(rest)
        .map(|v| v.as_slice().to_vec())
        .map_err(|_| Error::Envelope)
}

impl Envelope {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        opaque(&mut out, &self.group_id);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.sender_leaf.to_be_bytes());
        out.extend_from_slice(&self.timer.to_be_bytes());
        out.extend_from_slice(&self.window.to_be_bytes());
        out.extend_from_slice(&self.nonce);
        opaque(&mut out, &self.ciphertext);
        out
    }

    pub fn decode(b: &[u8]) -> Result<Envelope, Error> {
        let mut rest = b;
        if take::<1>(&mut rest)? != [VERSION] {
            return Err(Error::Envelope);
        }
        let group_id = read(&mut rest)?;
        let epoch = u64::from_be_bytes(take(&mut rest)?);
        let sender_leaf = u32::from_be_bytes(take(&mut rest)?);
        let timer = u32::from_be_bytes(take(&mut rest)?);
        let window = u32::from_be_bytes(take(&mut rest)?);
        let nonce = take(&mut rest)?;
        let ciphertext = read(&mut rest)?;
        let sized = ciphertext.len() >= TAG_LEN && ciphertext.len() <= ENVELOPE_MAX + TAG_LEN;
        if !rest.is_empty() || !sized || (timer == 0 && window != 0) {
            return Err(Error::Envelope);
        }
        Ok(Envelope {
            group_id,
            epoch,
            sender_leaf,
            timer,
            window,
            nonce,
            ciphertext,
        })
    }
}

/// What kind of row an envelope is stored as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Message = 1,
    Edit = 2,
    React = 3,
    Vote = 4,
    PollClose = 5,
}

impl Row {
    pub fn from_byte(b: u8) -> Option<Row> {
        match b {
            1 => Some(Row::Message),
            2 => Some(Row::Edit),
            3 => Some(Row::React),
            4 => Some(Row::Vote),
            5 => Some(Row::PollClose),
            _ => None,
        }
    }
}

/// The place a ciphertext is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aad<'a> {
    pub group_id: &'a [u8],
    pub epoch: u64,
    pub sender_leaf: u32,
    pub timer: u32,
    pub window: u32,
    pub row: Row,
    /// `c:<channel id>` or `d:<dm id>`.
    pub scope: &'a str,
    /// 0 when none.
    pub thread_root: u64,
    /// 0 for a new message, else the message the row is about.
    pub target: u64,
}

impl Aad<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        opaque(&mut out, b"rchat envelope v1");
        opaque(&mut out, self.group_id);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.sender_leaf.to_be_bytes());
        out.extend_from_slice(&self.timer.to_be_bytes());
        out.extend_from_slice(&self.window.to_be_bytes());
        out.push(self.row as u8);
        opaque(&mut out, self.scope.as_bytes());
        out.extend_from_slice(&self.thread_root.to_be_bytes());
        out.extend_from_slice(&self.target.to_be_bytes());
        out
    }
}

// HKDF-SHA256's expand step to 32 bytes. A step the library refuses is an error, never a key.
pub(crate) fn expand(key: &[u8; 32], info: &[u8]) -> Result<[u8; 32], Error> {
    let mut out = [0; 32];
    Hkdf::<Sha256>::from_prk(key)
        .map_err(|_| Error::TooLong)?
        .expand(info, &mut out)
        .map_err(|_| Error::TooLong)?;
    Ok(out)
}

pub(crate) fn label(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    // Labels are short constants.
    let _ = lp(&mut out, text.as_bytes());
    out
}

/// The secret of one channel or DM under an epoch's content secret or a timer window key.
pub fn scope_secret(root: &[u8; 32], scope: &str) -> Result<[u8; 32], Error> {
    let mut info = label("rchat scope v1");
    lp(&mut info, scope.as_bytes())?;
    expand(root, &info)
}

/// The AES-256-GCM key of one sender in a scope.
pub fn content_key(scope_secret: &[u8; 32], sender_leaf: u32) -> Result<[u8; 32], Error> {
    let mut info = label("rchat content key v1");
    info.extend_from_slice(&sender_leaf.to_be_bytes());
    expand(scope_secret, &info)
}

/// What the sending device signs.
pub fn sig_input(aad: &[u8], inner: &[u8]) -> Vec<u8> {
    let mut out = label("rchat envelope sig v1");
    out.extend_from_slice(aad);
    out.extend_from_slice(inner);
    out
}

/// The size a plaintext of `len` bytes is padded to; `None` when it passes `ENVELOPE_MAX`.
pub fn bucket(pad: Pad, len: usize) -> Option<usize> {
    let sizes: &[usize] = match pad {
        Pad::Standard => &[256, 1_024, 4_096, 16_384, 65_536],
        Pad::Large => &[4_096, 16_384, 65_536],
        Pad::Off => {
            let size = len.div_ceil(16) * 16;
            return (size <= ENVELOPE_MAX).then_some(size);
        }
    };
    sizes.iter().copied().find(|size| len <= *size)
}

/// The length of a signature by `signer`, a leaf's key as the sender's leaf map keeps it: a key
/// of the profile's suite signs with its suite id first; the bare Ed25519 key of a device made
/// before it signed bare.
pub fn sig_len(signer: &[u8]) -> usize {
    match signer.len() {
        32 => BARE_SIG_LEN,
        _ => SIG_LEN,
    }
}

/// The bytes `inner` and a signature of `sig_len` bytes take before padding.
pub fn plain_len(inner: usize, sig_len: usize) -> usize {
    4 + inner + sig_len
}

/// Encrypts `inner` and its signature, padded to the bucket of `pad`.
pub fn seal(
    key: &[u8; 32],
    nonce: [u8; 12],
    aad: &[u8],
    inner: &[u8],
    sig: &[u8],
    pad: Pad,
) -> Result<Vec<u8>, Error> {
    let size = bucket(pad, plain_len(inner.len(), sig.len())).ok_or(Error::TooLong)?;
    let len = u32::try_from(inner.len()).map_err(|_| Error::TooLong)?;
    let mut plain = Vec::with_capacity(size);
    plain.extend_from_slice(&len.to_be_bytes());
    plain.extend_from_slice(inner);
    plain.extend_from_slice(sig);
    plain.resize(size, 0);
    Aes256Gcm::new(key.into())
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: &plain, aad })
        .map_err(|_| Error::Envelope)
}

/// Decrypts a ciphertext into `inner` and the signature over it, of `sig_len` bytes.
pub fn open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ct: &[u8],
    sig_len: usize,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let plain = Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad })
        .map_err(|_| Error::Decrypt)?;
    let mut rest = plain.as_slice();
    let len = u32::from_be_bytes(take(&mut rest).map_err(|_| Error::Decrypt)?) as usize;
    if rest.len() < len.saturating_add(sig_len) {
        return Err(Error::Decrypt);
    }
    let (inner, rest) = rest.split_at(len);
    let (sig, zeros) = rest.split_at(sig_len);
    if zeros.iter().any(|b| *b != 0) {
        return Err(Error::Decrypt);
    }
    Ok((inner.to_vec(), sig.to_vec()))
}

/// The commitment sent in the clear with content: lowercase hex.
pub fn frank(fk: &[u8; 32], aad: &[u8], inner: &[u8]) -> String {
    hex(&hmac(
        Hash::Sha512,
        fk,
        &[&label("rchat frank v2"), aad, inner],
    ))
}

/// Verifies the stored commitment using its full digest, including messages retained with SHA-256.
pub fn matches_frank(stored: &str, fk: &[u8; 32], aad: &[u8], inner: &[u8]) -> bool {
    match stored.len() {
        64 => {
            stored
                == hex(&hmac(
                    Hash::Sha256,
                    fk,
                    &[&label("rchat frank v1"), aad, inner],
                ))
        }
        128 => stored == frank(fk, aad, inner),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn aad() -> Vec<u8> {
        Aad {
            group_id: &[7; 16],
            epoch: 4,
            sender_leaf: 3,
            timer: 0,
            window: 0,
            row: Row::Message,
            scope: "c:42",
            thread_root: 0,
            target: 0,
        }
        .encode()
    }

    #[test]
    fn padding_takes_the_smallest_bucket_that_fits() {
        for (len, size) in [(0, 256), (256, 256), (257, 1_024), (4_097, 16_384)] {
            assert_eq!(bucket(Pad::Standard, len), Some(size));
        }
        assert_eq!(bucket(Pad::Standard, 65_536), Some(65_536));
        assert_eq!(bucket(Pad::Standard, 65_537), None);
        assert_eq!(bucket(Pad::Large, 1), Some(4_096));
        assert_eq!(bucket(Pad::Large, 16_385), Some(65_536));
        assert_eq!(bucket(Pad::Large, 65_537), None);
        assert_eq!(bucket(Pad::Off, 281), Some(288));
        assert_eq!(bucket(Pad::Off, 288), Some(288));
        assert_eq!(bucket(Pad::Off, 65_536), Some(65_536));
        assert_eq!(bucket(Pad::Off, 65_537), None);
    }

    #[test]
    fn sealed_content_opens_only_in_its_place() {
        let key = content_key(&scope_secret(&[1; 32], "c:42").unwrap(), 3).unwrap();
        let signer = crate::profile::SignatureKeys::from_seed(&[4; 32]);
        let len = sig_len(signer.public());
        let (inner, sig) = (b"{\"v\":1}".to_vec(), vec![9; len]);
        let ct = seal(&key, [2; 12], &aad(), &inner, &sig, Pad::Standard).unwrap();
        assert_eq!(ct.len(), 4_096 + TAG_LEN);
        assert_eq!(
            open(&key, &[2; 12], &aad(), &ct, len),
            Ok((inner.clone(), sig))
        );
        assert_eq!(open(&key, &[2; 12], &aad(), &ct, 64), Err(Error::Decrypt));
        let mut moved = aad();
        *moved.last_mut().unwrap() = 1;
        assert_eq!(open(&key, &[2; 12], &moved, &ct, len), Err(Error::Decrypt));
        let other = content_key(&scope_secret(&[1; 32], "c:43").unwrap(), 3).unwrap();
        assert_eq!(
            open(&other, &[2; 12], &aad(), &ct, len),
            Err(Error::Decrypt)
        );
        let leaf = content_key(&scope_secret(&[1; 32], "c:42").unwrap(), 4).unwrap();
        assert_eq!(open(&leaf, &[2; 12], &aad(), &ct, len), Err(Error::Decrypt));
    }

    #[test]
    fn a_bare_key_signed_bare() {
        assert_eq!(sig_len(&[7; 32]), 64);
        let key = [6; 32];
        let (inner, sig) = (b"{\"v\":1}".to_vec(), vec![9; 64]);
        let ct = seal(&key, [2; 12], &aad(), &inner, &sig, Pad::Standard).unwrap();
        assert_eq!(ct.len(), 256 + TAG_LEN);
        assert_eq!(open(&key, &[2; 12], &aad(), &ct, 64), Ok((inner, sig)));
    }

    #[test]
    fn envelope_bytes_round_trip_and_refuse_what_they_cannot_mean() {
        let env = Envelope {
            group_id: vec![7; 16],
            epoch: 4,
            sender_leaf: 3,
            timer: 3_600,
            window: 5,
            nonce: [2; 12],
            ciphertext: vec![1; 272],
        };
        let bytes = env.encode();
        assert_eq!(Envelope::decode(&bytes), Ok(env.clone()));
        let mut version = bytes.clone();
        version[0] = 2;
        assert_eq!(Envelope::decode(&version), Err(Error::Envelope));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(Envelope::decode(&trailing), Err(Error::Envelope));
        assert_eq!(
            Envelope::decode(&bytes[..bytes.len() - 1]),
            Err(Error::Envelope)
        );
        let windowed = Envelope { timer: 0, ..env };
        assert_eq!(Envelope::decode(&windowed.encode()), Err(Error::Envelope));
    }

    #[test]
    fn frank_changes_with_the_key_the_place_and_the_content() {
        let base = frank(&[5; 32], &aad(), b"inner");
        assert_eq!(base.len(), 128);
        assert_ne!(base, frank(&[6; 32], &aad(), b"inner"));
        assert_ne!(base, frank(&[5; 32], &aad(), b"other"));
        assert_ne!(base, frank(&[5; 32], &aad()[1..], b"inner"));
    }

    #[test]
    fn a_stored_commitment_matches_with_its_own_digest() {
        let retained = hex(&hmac(
            Hash::Sha256,
            &[5; 32],
            &[&label("rchat frank v1"), &aad(), b"inner"],
        ));
        assert!(matches_frank(&retained, &[5; 32], &aad(), b"inner"));
        assert!(!matches_frank(&retained, &[5; 32], &aad(), b"other"));
        let current = frank(&[5; 32], &aad(), b"inner");
        assert!(matches_frank(&current, &[5; 32], &aad(), b"inner"));
        assert!(!matches_frank(&current[..64], &[5; 32], &aad(), b"inner"));
        assert!(!matches_frank(
            &current.to_uppercase(),
            &[5; 32],
            &aad(),
            b"inner"
        ));
    }

    fn message(code_points: usize) -> Vec<u8> {
        let thumb = "A".repeat((8 * 1024usize).div_ceil(3) * 4);
        serde_json::to_vec(&json!({
            "v": 1,
            "k": "msg",
            "id": "00".repeat(16),
            "ts": 1_700_000_000_000u64,
            "from": { "u": "u".repeat(32), "d": "00".repeat(16) },
            "exp": 2_592_000,
            "fk": "A".repeat(43),
            "text": "\u{1F600}".repeat(code_points),
            "mentions": [],
            "group_mentions": [],
            "reply_to": u64::MAX,
            "spoiler": true,
            "file": {
                "media_id": "00".repeat(16),
                "key": "A".repeat(43),
                "prefix": "A".repeat(11),
                "chunk": 65_536,
                "size": u64::MAX,
                "sha256": "00".repeat(32),
                "name": "n".repeat(255),
                "mime": "m".repeat(127),
                "w": 65_535,
                "h": 65_535,
                "duration": 86_400_000,
                "thumb": thumb,
            },
        }))
        .unwrap()
    }

    #[test]
    fn max_length_message_fits_largest_bucket() {
        let len = SIG_LEN;
        let fits = plain_len(message(12_288).len(), len);
        assert_eq!(bucket(Pad::Standard, fits), Some(ENVELOPE_MAX));
        assert_eq!(bucket(Pad::Large, fits), Some(ENVELOPE_MAX));
        assert_eq!(
            bucket(Pad::Standard, plain_len(message(16_384).len(), len)),
            None
        );
        let key = [3; 32];
        let inner = message(16_384);
        assert_eq!(
            seal(&key, [0; 12], &aad(), &inner, &vec![0; len], Pad::Off),
            Err(Error::TooLong)
        );
    }
}
