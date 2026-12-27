//! One data key per folder, indexed by random id even after a move. The storage adapter
//! holds the directory lock from inspecting the folder through persisting its metadata.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_crypto::{
    Suite,
    aead::{self, Aead},
    hash::{self, Hash},
    kdf, random,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::output::Secret;

const META_MAX: usize = 8192;
const VALUE_MAX: usize = 16 * 1024 * 1024;
const NONCE: usize = 24;
const OVERHEAD: usize = 1 + NONCE + aead::TAG_LEN;
const ALG: Aead = Aead::XChaCha20Poly1305;
const SUITE: Suite = Suite::H1;
const KEYCHAIN_USER: &str = "data-key";

type Key = Zeroizing<[u8; 32]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingMetadata,
    Malformed,
    Unsupported,
    NoWrapping,
    Keychain,
    WrongFolder,
    WrongKey,
    Passphrase,
    Limit,
    Crypto,
}

/// Implement on the secrets thread. Creating an existing entry must fail. A read
/// which cannot find its entry never creates a replacement.
pub trait Keychain {
    fn get(&mut self, service: &str, user: &str) -> Result<Key, Error>;
    fn create(&mut self, service: &str, user: &str, key: &[u8; 32]) -> Result<(), Error>;
}

pub enum Credential<'a> {
    Keychain(&'a mut dyn Keychain),
    Passphrase(&'a Secret),
}

pub enum Folder<'a> {
    Empty,
    RecordsWithoutSeal,
    Sealed(&'a [u8]),
}

#[derive(Serialize, Deserialize)]
struct Header {
    v: u32,
    folder: String,
    key: String,
    created: u64,
    wraps: Vec<Wrap>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Wrap {
    Keychain {
        service: String,
    },
    Passphrase {
        kdf: Kdf,
        salt: String,
        aead: String,
        wrapped: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Recovery {
    v: u32,
    folder: String,
    key: String,
    kdf: Kdf,
    salt: String,
    sealed: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Kdf {
    alg: String,
    m: u32,
    t: u32,
    p: u32,
}

impl Kdf {
    fn fixed() -> Self {
        Self {
            alg: "argon2id".into(),
            m: 65536,
            t: 3,
            p: 1,
        }
    }

    fn derive(&self, pass: &Secret, salt: &str) -> Result<Key, Error> {
        // A file cannot select a larger allocation or reduce the work factor.
        if self != &Self::fixed() {
            return Err(Error::Unsupported);
        }
        let pass = pass.expose();
        if pass.len() > 4096 || pass.trim().chars().count() < 12 {
            return Err(Error::Passphrase);
        }
        let salt = decode::<16>(salt)?;
        let derived = Zeroizing::new(
            kdf::argon2id(pass.as_bytes(), &salt, self.m, self.t, self.p, 32)
                .map_err(|_| Error::Crypto)?,
        );
        key_from(&derived)
    }
}

fn key_from(bytes: &[u8]) -> Result<Key, Error> {
    let mut key = Zeroizing::new([0; 32]);
    if bytes.len() != key.len() {
        return Err(Error::Malformed);
    }
    key.copy_from_slice(bytes);
    Ok(key)
}

fn decode<const N: usize>(s: &str) -> Result<[u8; N], Error> {
    B64.decode(s)
        .map_err(|_| Error::Malformed)?
        .try_into()
        .map_err(|_| Error::Malformed)
}

fn id(folder: &str, key: &[u8; 32]) -> String {
    let mac = hash::hmac(
        Hash::Sha512,
        key,
        &[b"rchat-cli-key-id\0", folder.as_bytes()],
    );
    B64.encode(&mac[..16])
}

fn service(folder: &str) -> String {
    format!("rchat-cli:{folder}")
}

fn read<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() > META_MAX {
        return Err(Error::Limit);
    }
    serde_json::from_slice(bytes).map_err(|_| Error::Malformed)
}

fn serialize<T: Serialize>(data: &T) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(data).map_err(|_| Error::Malformed)
}

impl Header {
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let h: Self = read(bytes)?;
        if h.v != 1 {
            return Err(Error::Unsupported);
        }
        decode::<16>(&h.folder)?;
        decode::<16>(&h.key)?;
        if h.wraps.is_empty() || h.wraps.len() > 2 {
            return Err(Error::Malformed);
        }
        let (mut os, mut pass) = (false, false);
        for wrap in &h.wraps {
            match wrap {
                Wrap::Keychain { service: name } if !os && *name == service(&h.folder) => os = true,
                Wrap::Passphrase {
                    kdf,
                    salt,
                    aead,
                    wrapped,
                } if !pass => {
                    if aead != "xchacha20poly1305" || kdf != &Kdf::fixed() {
                        return Err(Error::Unsupported);
                    }
                    decode::<16>(salt)?;
                    decode::<{ OVERHEAD + 32 }>(wrapped)?;
                    pass = true;
                }
                _ => return Err(Error::Malformed),
            }
        }
        Ok(h)
    }

    fn open(self, credential: Credential<'_>) -> Result<Vault, Error> {
        let key = match credential {
            Credential::Keychain(os) => {
                let service = self
                    .wraps
                    .iter()
                    .find_map(|wrap| match wrap {
                        Wrap::Keychain { service } => Some(service),
                        _ => None,
                    })
                    .ok_or(Error::NoWrapping)?;
                os.get(service, KEYCHAIN_USER)?
            }
            Credential::Passphrase(pass) => {
                let (kdf, salt, wrapped) = self
                    .wraps
                    .iter()
                    .find_map(|wrap| match wrap {
                        Wrap::Passphrase {
                            kdf, salt, wrapped, ..
                        } => Some((kdf, salt, wrapped)),
                        _ => None,
                    })
                    .ok_or(Error::NoWrapping)?;
                unwrap(
                    &self.folder,
                    &self.key,
                    pass,
                    kdf,
                    salt,
                    wrapped,
                    Purpose::Passphrase,
                )?
            }
        };
        if id(&self.folder, &key) != self.key {
            return Err(Error::WrongKey);
        }
        Ok(Vault { header: self, key })
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Purpose {
    Passphrase = 1,
    Recovery = 2,
    Record = 3,
}

fn context(folder: &str, key: &str, purpose: Purpose) -> Vec<u8> {
    let mut out = b"rchat-cli-seal1\0".to_vec();
    out.extend_from_slice(&[SUITE.id(), purpose as u8]);
    // Both ids are canonical base64url encodings of sixteen bytes.
    out.extend_from_slice(folder.as_bytes());
    out.extend_from_slice(key.as_bytes());
    out
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, Error> {
    if plain.len() > VALUE_MAX {
        return Err(Error::Limit);
    }
    let nonce = random::array::<NONCE>().map_err(|_| Error::Crypto)?;
    let mut out = Vec::with_capacity(plain.len() + OVERHEAD);
    out.push(SUITE.id());
    out.extend_from_slice(&nonce);
    out.extend(aead::seal(ALG, key, &nonce, aad, plain).map_err(|_| Error::Crypto)?);
    Ok(out)
}

fn open(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    if !(OVERHEAD..=VALUE_MAX + OVERHEAD).contains(&bytes.len()) {
        return Err(Error::Limit);
    }
    if bytes[0] != SUITE.id() {
        return Err(Error::Unsupported);
    }
    let (nonce, body) = bytes[1..].split_at(NONCE);
    aead::open(ALG, key, nonce, aad, body)
        .map(Zeroizing::new)
        .map_err(|_| Error::WrongKey)
}

fn unwrap(
    folder: &str,
    key: &str,
    pass: &Secret,
    kdf: &Kdf,
    salt: &str,
    wrapped: &str,
    purpose: Purpose,
) -> Result<Key, Error> {
    let payload = decode::<{ OVERHEAD + 32 }>(wrapped)?;
    let derived = kdf.derive(pass, salt)?;
    let aad = context(folder, key, purpose);
    key_from(&open(&derived, &aad, &payload)?)
}

pub struct Vault {
    header: Header,
    key: Key,
}

impl Vault {
    pub(crate) fn wrappings(bytes: &[u8]) -> Result<(bool, bool), Error> {
        let header = Header::parse(bytes)?;
        Ok((
            header
                .wraps
                .iter()
                .any(|w| matches!(w, Wrap::Keychain { .. })),
            header
                .wraps
                .iter()
                .any(|w| matches!(w, Wrap::Passphrase { .. })),
        ))
    }

    pub fn unlock(folder: Folder<'_>, credential: Credential<'_>, now: u64) -> Result<Self, Error> {
        match folder {
            Folder::RecordsWithoutSeal => Err(Error::MissingMetadata),
            Folder::Sealed(bytes) => Header::parse(bytes)?.open(credential),
            Folder::Empty => {
                let folder = B64.encode(random::array::<16>().map_err(|_| Error::Crypto)?);
                let mut key = Zeroizing::new([0; 32]);
                random::fill(&mut key[..]).map_err(|_| Error::Crypto)?;
                let header = Header {
                    v: 1,
                    key: id(&folder, &key),
                    folder,
                    created: now,
                    wraps: vec![],
                };
                let mut vault = Self { header, key };
                vault.add(credential)?;
                Ok(vault)
            }
        }
    }

    pub fn metadata(&self) -> Result<Vec<u8>, Error> {
        serialize(&self.header)
    }

    fn wrap(&self, pass: &Secret, purpose: Purpose) -> Result<(Kdf, String, String), Error> {
        let salt = B64.encode(random::array::<16>().map_err(|_| Error::Crypto)?);
        let kdf = Kdf::fixed();
        let derived = kdf.derive(pass, &salt)?;
        let aad = context(&self.header.folder, &self.header.key, purpose);
        let wrapped = seal(&derived, &aad, &self.key[..])?;
        Ok((kdf, salt, B64.encode(wrapped)))
    }

    pub fn add(&mut self, credential: Credential<'_>) -> Result<(), Error> {
        let wrap = match credential {
            Credential::Keychain(os) => {
                let service = service(&self.header.folder);
                os.create(&service, KEYCHAIN_USER, &self.key)?;
                Wrap::Keychain { service }
            }
            Credential::Passphrase(secret) => {
                let (kdf, salt, wrapped) = self.wrap(secret, Purpose::Passphrase)?;
                Wrap::Passphrase {
                    kdf,
                    salt,
                    wrapped,
                    aead: "xchacha20poly1305".into(),
                }
            }
        };
        self.header
            .wraps
            .retain(|old| std::mem::discriminant(old) != std::mem::discriminant(&wrap));
        self.header.wraps.push(wrap);
        Ok(())
    }

    pub fn export(&self, passphrase: &Secret) -> Result<Vec<u8>, Error> {
        let (kdf, salt, sealed) = self.wrap(passphrase, Purpose::Recovery)?;
        serialize(&Recovery {
            v: 1,
            folder: self.header.folder.clone(),
            key: self.header.key.clone(),
            kdf,
            salt,
            sealed,
        })
    }

    /// Import only into an empty folder or the exact folder and key named by the
    /// recovery file. Attach this session's wrapping only after authenticating the key.
    pub fn import(
        folder: Folder<'_>,
        recovery: &[u8],
        passphrase: &Secret,
        credential: Credential<'_>,
        now: u64,
    ) -> Result<Self, Error> {
        let r: Recovery = read(recovery)?;
        if r.v != 1 {
            return Err(Error::Unsupported);
        }
        decode::<16>(&r.folder)?;
        decode::<16>(&r.key)?;
        let header = match folder {
            Folder::Sealed(bytes) => Header::parse(bytes)?,
            Folder::RecordsWithoutSeal => return Err(Error::MissingMetadata),
            Folder::Empty => Header {
                v: 1,
                folder: r.folder.clone(),
                key: r.key.clone(),
                created: now,
                wraps: vec![],
            },
        };
        if header.folder != r.folder || header.key != r.key {
            return Err(Error::WrongFolder);
        }
        let key = unwrap(
            &r.folder,
            &r.key,
            passphrase,
            &r.kdf,
            &r.salt,
            &r.sealed,
            Purpose::Recovery,
        )?;
        if id(&r.folder, &key) != r.key {
            return Err(Error::WrongKey);
        }
        let mut vault = Self { header, key };
        vault.add(credential)?;
        Ok(vault)
    }

    fn aad(&self, record: Record<'_>) -> Result<Vec<u8>, Error> {
        let mut aad = context(&self.header.folder, &self.header.key, Purpose::Record);
        for part in [record.account, record.store, record.key] {
            if part.is_empty() || part.len() > 4096 {
                return Err(Error::Limit);
            }
            aad.extend_from_slice(&(part.len() as u16).to_be_bytes());
            aad.extend_from_slice(part.as_bytes());
        }
        Ok(aad)
    }

    pub fn seal(&self, record: Record<'_>, data: &[u8]) -> Result<Vec<u8>, Error> {
        seal(&self.key, &self.aad(record)?, data)
    }

    pub fn open(&self, record: Record<'_>, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        open(&self.key, &self.aad(record)?, data)
    }
}

#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub account: &'a str,
    pub store: &'a str,
    pub key: &'a str,
}
