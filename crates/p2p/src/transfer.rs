//! Encrypted account moves and streaming attachments. The browser keeps its
//! non-extractable AES key and the native host uses the same frame descriptor.
pub mod account;
pub mod dump;
pub mod section;

use crate::{
    files::blocks,
    proto::{
        bytes::bytes_of,
        canonical::{int_at_least, safe_int},
        hashing::{BLOCK, blob_root_of, block_count},
    },
};
use rchat_crypto::{
    aead::{self, Aead},
    hash::Hash,
    kdf,
};
use serde::Serialize;
use serde_json::Value;

pub const MAGIC: &[u8] = b"RCHATFILES1\n";
const AAD: &[u8] = b"rchat-p2p-files1\0";
const INFO: &[u8] = b"rchat-p2p files1";
const LAST: u32 = 1 << 31;
const OVERHEAD: u32 = 1 + aead::TAG_LEN as u32;
const HASH: usize = 32;
pub const FILE: u8 = 1;
pub const DATA: u8 = 2;
pub const END: u8 = 3;
pub const DROP: u8 = 4;

#[derive(Serialize)]
pub struct Header {
    v: u8,
    pub id: String,
    pub salt: String,
}

impl Header {
    pub fn new(id: &str, salt: &str) -> Option<Self> {
        if !(16..=64).contains(&id.encode_utf16().count()) {
            return None;
        }
        bytes_of::<16>(salt)?;
        Some(Self {
            v: 1,
            id: id.into(),
            salt: salt.into(),
        })
    }

    /// A JSON line, without the magic or its terminating newline.
    pub fn parse(line: &[u8]) -> Option<Self> {
        let x: Value = serde_json::from_slice(line).ok()?;
        if int_at_least(&x["v"], 1)? != 1 {
            return None;
        }
        Self::new(x["id"].as_str()?, x["salt"].as_str()?)
    }

    pub fn wire(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_owned();
        serde_json::to_writer(&mut bytes, self).expect("header fields are JSON");
        bytes.push(b'\n');
        bytes
    }

    pub fn files_key(&self, raw: &[u8; 32]) -> Option<[u8; 32]> {
        kdf::hkdf(Hash::Sha256, raw, &bytes_of::<16>(&self.salt)?, INFO, 32)
            .ok()?
            .try_into()
            .ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    index: u64,
    size: u32,
    pub last: bool,
}

impl Frame {
    pub fn new(index: u64, body: usize, last: bool) -> Option<Self> {
        (body <= BLOCK as usize).then(|| Self {
            index,
            size: body as u32 + OVERHEAD,
            last,
        })
    }

    pub fn parse(index: u64, header: &[u8]) -> Option<Self> {
        let word = u32::from_be_bytes(header.try_into().ok()?);
        let body = (word & !LAST).checked_sub(OVERHEAD)?;
        Self::new(index, body as usize, word & LAST != 0)
    }

    pub fn size(self) -> usize {
        self.size as usize
    }

    pub fn header(self) -> [u8; 4] {
        (self.size | if self.last { LAST } else { 0 }).to_be_bytes()
    }

    pub fn nonce(self) -> [u8; 12] {
        let mut iv = [0; 12];
        iv[4..].copy_from_slice(&self.index.to_be_bytes());
        iv
    }

    pub fn aad(self, id: &str) -> Vec<u8> {
        let mut aad = Vec::with_capacity(AAD.len() + id.len() + 10);
        aad.extend_from_slice(AAD);
        aad.extend_from_slice(id.as_bytes());
        aad.push(0);
        aad.extend_from_slice(&self.index.to_be_bytes());
        aad.push(u8::from(self.last));
        aad
    }

    /// Native hosts write the four-byte length word before these bytes.
    pub fn seal(self, key: &[u8; 32], id: &str, plain: &[u8]) -> Option<Vec<u8>> {
        if plain.len() != self.size() - aead::TAG_LEN {
            return None;
        }
        aead::seal(Aead::Aes256Gcm, key, &self.nonce(), &self.aad(id), plain).ok()
    }

    pub fn open(self, key: &[u8; 32], id: &str, bytes: &[u8]) -> Option<Vec<u8>> {
        if bytes.len() != self.size() {
            return None;
        }
        aead::open(Aead::Aes256Gcm, key, &self.nonce(), &self.aad(id), bytes).ok()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMeta {
    pub h: String,
    pub size: u64,
    pub own: bool,
    pub created: i64,
    pub last_used: i64,
}

pub struct Incoming {
    pub meta: FileMeta,
    hashes: Vec<u8>,
}

impl Incoming {
    pub fn parse(body: &[u8], max: u64) -> Option<Self> {
        let x: Value = serde_json::from_slice(body).ok()?;
        let size = int_at_least(&x["size"], 0)? as u64;
        let h = x["h"].as_str()?;
        if size > max || !blocks::fits(size) || h.len() != 43 {
            return None;
        }
        bytes_of::<HASH>(h)?;
        let meta = FileMeta {
            h: h.into(),
            size,
            own: x["own"].as_bool()?,
            created: safe_int(x["created"].as_number()?)?,
            last_used: safe_int(x["lastUsed"].as_number()?)?,
        };
        // Grow only as blocks arrive, never from the advertised size.
        Some(Self {
            meta,
            hashes: Vec::new(),
        })
    }

    pub fn next_block(&self) -> u32 {
        (self.hashes.len() / HASH) as u32
    }

    pub fn complete(&self) -> bool {
        u64::from(self.next_block()) == block_count(self.meta.size)
    }

    /// The browser can digest a block in WebCrypto without transferring its bytes.
    pub fn append(&mut self, len: u32, hash: &[u8]) -> bool {
        if hash.len() != HASH || blocks::length(self.meta.size, self.next_block()) != Some(len) {
            return false;
        }
        self.hashes.extend_from_slice(hash);
        true
    }

    pub fn verified(&mut self) -> Option<Vec<u8>> {
        (self.complete() && blob_root_of(self.meta.size, &self.hashes) == self.meta.h)
            .then(|| std::mem::take(&mut self.hashes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::bytes::{b64u, from_b64u};
    use rchat_crypto::hash::digest;
    use serde_json::json;

    #[test]
    fn web_export_opens_and_reencodes_byte_for_byte() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../assets/p2p/move.json")).unwrap();
        let bytes = |x: &Value| from_b64u(x.as_str().unwrap()).unwrap();
        let k = &fixture["kdf"];
        let raw = kdf::argon2id(
            fixture["pass"].as_str().unwrap().as_bytes(),
            &bytes(&fixture["section"]["salt"]),
            k["m"].as_u64().unwrap() as u32,
            k["t"].as_u64().unwrap() as u32,
            k["p"].as_u64().unwrap() as u32,
            32,
        )
        .unwrap();
        let wire = bytes(&fixture["files"]);
        let body = wire.strip_prefix(MAGIC).unwrap();
        let end = body.iter().position(|&b| b == b'\n').unwrap();
        let header = Header::parse(&body[..end]).unwrap();
        assert_eq!(header.id, fixture["files_key"]["id"]);
        assert_eq!(header.salt, fixture["files_key"]["salt"]);
        let key = header.files_key(&raw.try_into().unwrap()).unwrap();
        let mut written = header.wire();
        let mut rest = &body[end + 1..];
        let mut file: Option<Incoming> = None;
        let mut completed = 0;
        for i in 0.. {
            let f = Frame::parse(i, &rest[..4]).unwrap();
            let (ct, next) = rest[4..].split_at(f.size());
            let plain = f.open(&key, &header.id, ct).unwrap();
            assert!(f.open(&key, "another-export-id", ct).is_none());
            assert!(
                Frame { index: i + 1, ..f }
                    .open(&key, &header.id, ct)
                    .is_none()
            );
            assert!(
                Frame { last: !f.last, ..f }
                    .open(&key, &header.id, ct)
                    .is_none()
            );
            let (&kind, data) = plain.split_first().unwrap();
            match kind {
                FILE => file = Some(Incoming::parse(data, u64::MAX).unwrap()),
                DATA => {
                    let incoming = file.as_mut().unwrap();
                    assert!(incoming.append(data.len() as u32, &digest(Hash::Sha256, &[data])));
                    if incoming.complete() {
                        assert!(incoming.verified().is_some());
                        completed += 1;
                        file = None;
                    }
                }
                END => assert!(file.is_none() && data.is_empty() && next.is_empty()),
                _ => panic!("unexpected fixture frame"),
            }
            let rebuilt = Frame::new(i, data.len(), kind == END).unwrap();
            assert_eq!(rebuilt, f);
            written.extend(rebuilt.header());
            written.extend(rebuilt.seal(&key, &header.id, &plain).unwrap());
            rest = next;
            if f.last {
                break;
            }
        }
        assert!(completed > 0);
        assert_eq!(written, wire);
    }

    #[test]
    fn refuses_bad_lengths_headers_and_unverified_roots() {
        for size in [0u32, 16, LAST | 16, BLOCK as u32 + 18, u32::MAX] {
            assert!(Frame::parse(0, &size.to_be_bytes()).is_none());
        }
        for len in [0, BLOCK as usize] {
            for last in [false, true] {
                let f = Frame::new(u64::MAX, len, last).unwrap();
                assert_eq!(Frame::parse(u64::MAX, &f.header()), Some(f));
            }
        }
        let id = "abcdefghijklmnop";
        let salt = b64u(&[0; 16]);
        assert!(Header::new("short", &salt).is_none());
        assert!(Header::new(id, "bad salt").is_none());
        assert!(Header::new(&"🚲".repeat(33), &salt).is_none());
        let header = json!({"v":2, "id":id, "salt":salt});
        assert!(Header::parse(header.to_string().as_bytes()).is_none());
        let meta = json!({"size":42, "h":b64u(&[1;32]), "own":true, "created":1, "lastUsed":2, "ignored":0});
        let body = serde_json::to_vec(&meta).unwrap();
        assert!(Incoming::parse(&body, 41).is_none());
        let mut file = Incoming::parse(&body, 42).unwrap();
        assert_eq!(file.hashes.capacity(), 0);
        assert!(!file.append(0, &[2; 32]));
        assert!(!file.append(42, &[2; 31]));
        assert!(file.append(42, &[2; 32]));
        assert!(!file.append(42, &[2; 32]));
        assert!(file.verified().is_none());
    }
}
