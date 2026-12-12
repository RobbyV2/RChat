#![forbid(unsafe_code)]

use std::io::{Read, Write};

use rchat_crypto::file::{FILE_CHUNK, Layout, SEALED_CHUNK};
use rchat_crypto::hash::Sha256Stream;
use rchat_crypto::{Suite, random};
use rchat_placement::{Class, Exposure, KeyHome, Placement, Store};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Size,
    Short,
    Excess,
    Stream,
    Crypto,
    Integrity,
    Delay,
    Access,
}

fn read_exact(reader: &mut impl Read, bytes: &mut [u8]) -> Result<(), Error> {
    reader.read_exact(bytes).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => Error::Short,
        _ => Error::Stream,
    })
}

fn eof(reader: &mut impl Read) -> Result<(), Error> {
    match read_exact(reader, &mut [0]) {
        Err(Error::Short) => Ok(()),
        Ok(()) => Err(Error::Excess),
        Err(e) => Err(e),
    }
}

pub fn padme(len: u64) -> Option<u64> {
    if len < 2 {
        return Some(len);
    }
    let exponent = len.ilog2();
    let significant = exponent.ilog2() + 1;
    let step = 1u64 << exponent.saturating_sub(significant);
    len.checked_next_multiple_of(step)
}

struct Secret {
    key: Zeroizing<[u8; 32]>,
    prefix: [u8; 8],
}

impl Secret {
    fn generate() -> Result<Self, Error> {
        Ok(Self {
            key: Zeroizing::new(random::array().map_err(|_| Error::Crypto)?),
            prefix: random::array().map_err(|_| Error::Crypto)?,
        })
    }
}

pub struct EnvelopeKey(Secret);

pub struct InstanceKey {
    id: [u8; 16],
    secret: Secret,
}

impl InstanceKey {
    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    pub fn for_wrapping(&self) -> (&[u8; 32], &[u8; 8]) {
        (&self.secret.key, &self.secret.prefix)
    }
}

impl EnvelopeKey {
    pub fn for_envelope(&self) -> (&[u8; 32], &[u8; 8]) {
        (&self.0.key, &self.0.prefix)
    }
}

pub struct Key {
    binding: [u8; 16],
    material: Material,
}

pub enum Material {
    Clear,
    Envelope(EnvelopeKey),
    Instance(InstanceKey),
}

impl Key {
    pub fn material(&self) -> &Material {
        &self.material
    }

    fn new(exposure: Exposure) -> Result<Self, Error> {
        Ok(Self {
            binding: random::array().map_err(|_| Error::Crypto)?,
            material: Material::new(exposure)?,
        })
    }
}

impl Material {
    fn new(exposure: Exposure) -> Result<Self, Error> {
        match exposure {
            Exposure::Clear => Ok(Self::Clear),
            Exposure::Ciphertext(KeyHome::Envelope) => {
                Ok(Self::Envelope(EnvelopeKey(Secret::generate()?)))
            }
            Exposure::Ciphertext(KeyHome::Instance) => Ok(Self::Instance(InstanceKey {
                id: random::array().map_err(|_| Error::Crypto)?,
                secret: Secret::generate()?,
            })),
        }
    }

    fn secret(&self) -> Option<&Secret> {
        match self {
            Self::Clear => None,
            Self::Envelope(k) => Some(&k.0),
            Self::Instance(k) => Some(&k.secret),
        }
    }
}

pub struct StoredRef {
    store: Store,
    class: Class,
    bytes: u64,
    stored_bytes: u64,
    digest: [u8; 32],
    binding: [u8; 16],
    key_ref: Option<[u8; 16]>,
}

impl StoredRef {
    pub fn store(&self) -> Store {
        self.store
    }

    pub fn class(&self) -> Class {
        self.class
    }

    pub fn stored_bytes(&self) -> u64 {
        self.stored_bytes
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub fn key_ref(&self) -> Option<[u8; 16]> {
        self.key_ref
    }

    pub fn read_right<'a>(&'a self, key: &'a Key) -> Result<ReadRight<'a>, Error> {
        if key.binding != self.binding {
            return Err(Error::Access);
        }
        Ok(ReadRight {
            object: self,
            secret: key.material.secret(),
        })
    }
}

pub struct ReadRight<'a> {
    object: &'a StoredRef,
    secret: Option<&'a Secret>,
}

pub struct ArchiveTime {
    pub closed_at: u64,
    pub now: u64,
    pub delay_days: u16,
}

/// A staging sink publishes only after receiving the final reference.
pub trait Stage: Write {
    type Receipt;
    fn commit(self, object: &StoredRef) -> Result<Self::Receipt, Error>;
}

struct Transfer<'a, R, W> {
    source: &'a mut R,
    stage: W,
    hash: Sha256Stream,
}

impl<R: Read, W: Write> Transfer<'_, R, W> {
    fn write(&mut self, block: &[u8]) -> Result<(), Error> {
        self.stage.write_all(block).map_err(|_| Error::Stream)
    }

    fn write_stored(&mut self, block: &[u8]) -> Result<(), Error> {
        self.hash.update(block);
        self.write(block)
    }

    fn read_stored(&mut self, block: &mut [u8]) -> Result<(), Error> {
        read_exact(self.source, block)?;
        self.hash.update(block);
        Ok(())
    }

    fn clear(&mut self, mut left: u64) -> Result<(), Error> {
        let mut buf = vec![0; FILE_CHUNK];
        while left > 0 {
            let len = left.min(FILE_CHUNK as u64) as usize;
            read_exact(self.source, &mut buf[..len])?;
            self.write_stored(&buf[..len])?;
            left -= len as u64;
        }
        Ok(())
    }

    fn seal(&mut self, size: u64, secret: &Secret, pad: bool) -> Result<u64, Error> {
        let layout = Layout::new(size).map_err(|_| Error::Size)?;
        let mut sealer = layout.sealer(&secret.key, &secret.prefix);
        let mut block = Zeroizing::new(vec![0; FILE_CHUNK]);
        self.write_stored(&[Suite::H1.id()])?;
        while let Some(n) = sealer.remaining_chunk() {
            read_exact(self.source, &mut block[..n])?;
            let sealed = sealer.push(&block[..n]).map_err(|_| Error::Crypto)?;
            self.write_stored(&sealed)?;
        }
        let len = layout.sealed_size() + 1;
        let padded = if pad {
            padme(len).ok_or(Error::Size)?
        } else {
            len
        };
        let mut left = padded - len;
        while left > 0 {
            let n = left.min(FILE_CHUNK as u64) as usize;
            random::fill(&mut block[..n]).map_err(|_| Error::Crypto)?;
            self.write_stored(&block[..n])?;
            left -= n as u64;
        }
        Ok(padded)
    }

    fn open(&mut self, object: &StoredRef, secret: &Secret) -> Result<(), Error> {
        let layout = Layout::new(object.bytes).map_err(|_| Error::Size)?;
        let mut suite = [0];
        self.read_stored(&mut suite)?;
        if suite != [Suite::H1.id()] {
            return Err(Error::Integrity);
        }
        let mut block = vec![0; SEALED_CHUNK];
        for i in 0..layout.chunks() {
            self.read_stored(&mut block)?;
            let plain = Zeroizing::new(
                layout
                    .open(&secret.key, &secret.prefix, i, &block)
                    .map_err(|_| Error::Integrity)?,
            );
            self.write(&plain)?;
        }
        let mut left = object
            .stored_bytes
            .checked_sub(layout.sealed_size() + 1)
            .ok_or(Error::Size)?;
        while left > 0 {
            let n = left.min(SEALED_CHUNK as u64) as usize;
            self.read_stored(&mut block[..n])?;
            left -= n as u64;
        }
        Ok(())
    }
}

pub fn put<S: Stage>(
    placement: &Placement,
    archive: Option<ArchiveTime>,
    source: &mut impl Read,
    stage: S,
) -> Result<(StoredRef, Key, S::Receipt), Error> {
    if placement.class() == Class::HistoryArchive
        && placement.store().public_network()
        && placement.exposure() == Exposure::Clear
        && !archive.is_some_and(|a| placement.publish_archive(a.closed_at, a.now, a.delay_days))
    {
        return Err(Error::Delay);
    }
    let key = Key::new(placement.exposure())?;
    let mut transfer = Transfer {
        source,
        stage,
        hash: Sha256Stream::new(),
    };
    let bytes = placement.size();
    let stored_bytes = match key.material.secret() {
        Some(secret) => transfer.seal(bytes, secret, placement.pad())?,
        None => {
            transfer.clear(bytes)?;
            bytes
        }
    };
    eof(transfer.source)?;
    let object = StoredRef {
        store: placement.store(),
        class: placement.class(),
        bytes,
        stored_bytes,
        digest: transfer.hash.finish(),
        binding: key.binding,
        key_ref: match &key.material {
            Material::Instance(k) => Some(k.id),
            Material::Envelope(_) | Material::Clear => None,
        },
    };
    let receipt = transfer.stage.commit(&object)?;
    Ok((object, key, receipt))
}

/// Even a clear object stays staged until the entire digest matches.
pub fn open<S: Stage>(
    right: ReadRight<'_>,
    source: &mut impl Read,
    stage: S,
) -> Result<S::Receipt, Error> {
    let ReadRight { object, secret } = right;
    let mut transfer = Transfer {
        source,
        stage,
        hash: Sha256Stream::new(),
    };
    match secret {
        None => transfer.clear(object.bytes)?,
        Some(secret) => transfer.open(object, secret)?,
    }
    eof(transfer.source)?;
    if transfer.hash.finish() != object.digest {
        return Err(Error::Integrity);
    }
    transfer.stage.commit(object)
}
