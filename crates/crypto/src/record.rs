//! Sealed records: `0x52 | version | key id u32 BE | nonce | ciphertext | tag(16)`. Version 1 is
//! an instance's (XChaCha20-Poly1305, a 24-byte nonce); version 2 is a device's (AES-256-GCM, a
//! 12-byte nonce). The associated data names where a record belongs, so it opens nowhere else.

use crate::Error;
use crate::aead::{self, Aead, KEY_LEN};

pub const MAGIC: u8 = 0x52;
pub const HEADER_LEN: usize = 6;
pub const TAG_LEN: usize = aead::TAG_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Version {
    /// Sealed under an instance data key.
    Server,
    /// Sealed under a device key.
    Device,
}

impl Version {
    pub const fn id(self) -> u8 {
        match self {
            Version::Server => 1,
            Version::Device => 2,
        }
    }

    pub const fn from_id(id: u8) -> Option<Version> {
        match id {
            1 => Some(Version::Server),
            2 => Some(Version::Device),
            _ => None,
        }
    }

    pub const fn aead(self) -> Aead {
        match self {
            Version::Server => Aead::XChaCha20Poly1305,
            Version::Device => Aead::Aes256Gcm,
        }
    }

    pub const fn nonce_len(self) -> usize {
        self.aead().nonce_len()
    }

    /// The bytes a record of this version adds to its plaintext.
    pub const fn overhead(self) -> usize {
        HEADER_LEN + self.nonce_len() + TAG_LEN
    }
}

/// The version and key id a record names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    pub key_id: u32,
}

/// A record read apart: its header, its nonce, and its ciphertext with the tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts<'a> {
    pub header: Header,
    pub nonce: &'a [u8],
    pub sealed: &'a [u8],
}

/// The parts of a record of a known version, or `Malformed` for bytes that are not one.
pub fn parts(record: &[u8]) -> Result<Parts<'_>, Error> {
    let [MAGIC, version, a, b, c, d, ..] = *record else {
        return Err(Error::Malformed);
    };
    let version = Version::from_id(version).ok_or(Error::Malformed)?;
    if record.len() < version.overhead() {
        return Err(Error::Malformed);
    }
    let (nonce, sealed) = record[HEADER_LEN..].split_at(version.nonce_len());
    Ok(Parts {
        header: Header {
            version,
            key_id: u32::from_be_bytes([a, b, c, d]),
        },
        nonce,
        sealed,
    })
}

pub fn header(record: &[u8]) -> Result<Header, Error> {
    parts(record).map(|p| p.header)
}

/// A record of a nonce and the cipher's output (ciphertext and tag), sealed elsewhere.
pub fn frame(header: Header, nonce: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    let Header { version, key_id } = header;
    if nonce.len() != version.nonce_len() || sealed.len() < TAG_LEN {
        return Err(Error::Length);
    }
    let mut out = Vec::with_capacity(HEADER_LEN + nonce.len() + sealed.len());
    out.extend_from_slice(&[MAGIC, version.id()]);
    out.extend_from_slice(&key_id.to_be_bytes());
    out.extend_from_slice(nonce);
    out.extend_from_slice(sealed);
    Ok(out)
}

/// `plain` sealed under `key` as a record of `header`'s version.
pub fn seal(
    header: Header,
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, Error> {
    let sealed = aead::seal(header.version.aead(), key, nonce, aad, plain)?;
    frame(header, nonce, &sealed)
}

/// `seal` under a fresh random nonce.
pub fn seal_random(
    header: Header,
    key: &[u8; KEY_LEN],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut nonce = [0u8; 24];
    let nonce = &mut nonce[..header.version.nonce_len()];
    crate::random::fill(nonce)?;
    seal(header, key, nonce, aad, plain)
}

/// The plaintext of a record of `version`: `Malformed` for bytes that are not one, `Invalid`
/// when the key, the associated data or the bytes do not match.
pub fn open(
    version: Version,
    key: &[u8; KEY_LEN],
    aad: &[u8],
    record: &[u8],
) -> Result<Vec<u8>, Error> {
    let Parts {
        header,
        nonce,
        sealed,
    } = parts(record)?;
    if header.version != version {
        return Err(Error::Malformed);
    }
    aead::open(version.aead(), key, nonce, aad, sealed)
}

fn joined(label: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut out = label.to_vec();
    for part in parts {
        out.push(0);
        out.extend_from_slice(part);
    }
    out
}

/// `"rchat-dek1\0" purpose "\0" gen "\0" kek_id`: a wrapped data key.
pub fn dek_aad(purpose: &str, generation: i64, kek_id: &str) -> Vec<u8> {
    joined(
        b"rchat-dek1",
        &[
            purpose.as_bytes(),
            generation.to_string().as_bytes(),
            kek_id.as_bytes(),
        ],
    )
}

/// `"rchat-row1\0" table "\0" column "\0" binding "\0" key_id`: a column of an instance row.
pub fn row_aad(table: &str, column: &str, binding: &str, key_id: u32) -> Vec<u8> {
    joined(
        b"rchat-row1",
        &[
            table.as_bytes(),
            column.as_bytes(),
            binding.as_bytes(),
            key_id.to_string().as_bytes(),
        ],
    )
}

/// `"rchat-bus1\0" stream "\0" binding "\0" key_id`: a frame on an instance's bus.
pub fn bus_aad(stream: &str, binding: &str, key_id: u32) -> Vec<u8> {
    joined(
        b"rchat-bus1",
        &[
            stream.as_bytes(),
            binding.as_bytes(),
            key_id.to_string().as_bytes(),
        ],
    )
}

/// `"rchat-dev1\0" store "\0" key "\0" room`: a record a device keeps.
pub fn device_aad(store: &str, key: &str, room: &str) -> Vec<u8> {
    joined(
        b"rchat-dev1",
        &[store.as_bytes(), key.as_bytes(), room.as_bytes()],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; KEY_LEN] = [7; KEY_LEN];

    #[test]
    fn each_version_round_trips_with_its_overhead() {
        for (version, overhead) in [(Version::Server, 46), (Version::Device, 34)] {
            assert_eq!(version.overhead(), overhead);
            assert_eq!(Version::from_id(version.id()), Some(version));
            let head = Header { version, key_id: 9 };
            for plain in [&b""[..], b"x", &[3u8; 5000]] {
                let record = seal_random(head, &KEY, b"aad", plain).expect("seals");
                assert_eq!(record.len(), plain.len() + overhead);
                assert_eq!(&record[..2], &[MAGIC, version.id()]);
                assert_eq!(header(&record), Ok(head));
                assert_eq!(open(version, &KEY, b"aad", &record).as_deref(), Ok(plain));
            }
            assert_ne!(
                seal_random(head, &KEY, b"aad", b"same"),
                seal_random(head, &KEY, b"aad", b"same")
            );
        }
    }

    #[test]
    fn a_record_opens_only_as_its_own_version_key_and_binding() {
        let head = Header {
            version: Version::Device,
            key_id: 1,
        };
        let record = seal(head, &KEY, &[1; 12], b"aad", b"hello").expect("seals");
        assert_eq!(
            open(Version::Server, &KEY, b"aad", &record),
            Err(Error::Malformed)
        );
        assert_eq!(
            open(Version::Device, &[8; KEY_LEN], b"aad", &record),
            Err(Error::Invalid)
        );
        assert_eq!(
            open(Version::Device, &KEY, b"other", &record),
            Err(Error::Invalid)
        );
        let mut flipped = record.clone();
        *flipped.last_mut().expect("bytes") ^= 1;
        assert_eq!(
            open(Version::Device, &KEY, b"aad", &flipped),
            Err(Error::Invalid)
        );
        assert_eq!(
            open(Version::Device, &KEY, b"aad", &record[..record.len() - 1]),
            Err(Error::Invalid)
        );
        for cut in [0, 1, 5, 33] {
            assert_eq!(header(&record[..cut]), Err(Error::Malformed));
        }
        let mut unknown = record.clone();
        unknown[1] = 3;
        assert_eq!(header(&unknown), Err(Error::Malformed));
        unknown[0] = 0x53;
        unknown[1] = 2;
        assert_eq!(header(&unknown), Err(Error::Malformed));
    }

    #[test]
    fn a_frame_takes_only_its_versions_nonce_and_a_whole_tag() {
        let head = Header {
            version: Version::Device,
            key_id: 0x0102_0304,
        };
        assert_eq!(frame(head, &[0; 24], &[0; 16]), Err(Error::Length));
        assert_eq!(frame(head, &[0; 12], &[0; 15]), Err(Error::Length));
        assert_eq!(seal(head, &KEY, &[0; 24], b"", b""), Err(Error::Length));
        let framed = frame(head, &[9; 12], &[5; 16]).expect("frames");
        assert_eq!(&framed[..6], &[MAGIC, 2, 1, 2, 3, 4]);
        let read = parts(&framed).expect("parts");
        assert_eq!(read.header, head);
        assert_eq!(read.nonce, &[9; 12]);
        assert_eq!(read.sealed, &[5; 16]);
    }

    #[test]
    fn associated_data_joins_its_parts_after_a_label() {
        assert_eq!(device_aad("outbox", "k", ""), b"rchat-dev1\0outbox\0k\0");
        assert_eq!(
            row_aad("t", "c", "b", u32::MAX),
            b"rchat-row1\0t\0c\0b\x004294967295"
        );
        assert_eq!(dek_aad("content", -1, "k1"), b"rchat-dek1\0content\0-1\0k1");
        assert_eq!(bus_aad("events", "x", 2), b"rchat-bus1\0events\0x\x002");
    }
}
