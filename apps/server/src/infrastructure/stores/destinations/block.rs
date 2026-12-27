//! The opaque block starts with the random 16-byte pin, then a ring-wrapped
//! file key and nonce prefix, followed by the shared store's padded bytes.
//! The server verifies the CID of the entire block before reading its record.
//! A device never receives a usable file key or a plaintext metadata header.

use std::io::{self, Write};

use rchat_crypto::Suite;
use rchat_crypto::file::{Layout, SEALED_CHUNK};
use rchat_placement::{Exposure, KeyHome, Placement, Store};
use rchat_stores::{Error, Material, Stage, StoredRef};
use zeroize::Zeroizing;

use super::grant::Grant;
use super::{MAX_BLOCK, invalid, too_large};
use crate::api::ApiError;
use crate::api::media::Buffered;
use crate::crypt::copies::{Column, Opener, Sealer};
use crate::crypt::{self, Purpose};
use crate::state::AppState;

const WRAP: Column = Column {
    table: "media_device_pins",
    column: "device_key_v1",
};
const PIN: usize = 16;
const KEY: usize = 32;
const SECRET: usize = KEY + 8;
const HEADER: usize = PIN + SECRET + crypt::OVERHEAD;

/// Exact size including the wrapper, suite byte, authenticated chunks and Padme.
pub(super) fn length(size: usize) -> Result<usize, ApiError> {
    let layout = Layout::new(size as u64).map_err(|_| too_large())?;
    let padded = rchat_stores::padme(layout.sealed_size() + 1).ok_or_else(too_large)?;
    if padded > (MAX_BLOCK - HEADER) as u64 {
        return Err(too_large());
    }
    Ok(HEADER + padded as usize)
}

/// Never fall back to a plain or device-supplied wrapping key.
pub(in crate::infrastructure::stores) async fn sealer(
    state: &AppState,
) -> Result<Sealer, ApiError> {
    let unavailable = || ApiError::keys("This site needs an encryption key for file copies");
    let ring = crate::db::ring(&state.db);
    if !ring.ready() {
        return Err(unavailable());
    }
    // A new site's first data key is created outside the grant transaction.
    ring.data_key(&state.db, Purpose::Content)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(unavailable)?;
    Sealer::of(&ring, &mut *state.db.acquire().await?)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(unavailable)
}

pub(super) struct Sealed {
    pub(super) pin: String,
    pub(super) cid: String,
    pub(super) bytes: Vec<u8>,
}

/// Reserve the key record's place without ever staging plaintext in the block.
struct Staging(Vec<u8>);

impl Write for Staging {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_BLOCK {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stage for Staging {
    type Receipt = Vec<u8>;

    fn commit(self, object: &StoredRef) -> Result<Self::Receipt, Error> {
        if object.store() != Store::Own
            || object.key_ref().is_none()
            || object.stored_bytes() != (self.0.len() - HEADER) as u64
        {
            return Err(Error::Access);
        }
        Ok(self.0)
    }
}

pub(super) fn seal(
    placement: &Placement,
    mut file: &[u8],
    sealer: &Sealer,
    binding: &str,
) -> Result<Sealed, ApiError> {
    if placement.store() != Store::Own
        || placement.size() != file.len() as u64
        || placement.exposure() != Exposure::Ciphertext(KeyHome::Instance)
        || !placement.pad()
    {
        return Err(invalid());
    }
    let size = length(file.len())?;
    let mut staging = Vec::with_capacity(size);
    staging.resize(HEADER, 0);
    let (stored, key, mut bytes) = rchat_stores::put(placement, None, &mut file, Staging(staging))
        .map_err(|_| ApiError::server("The device copy could not be encrypted"))?;
    let Material::Instance(key) = key.material() else {
        return Err(invalid());
    };
    if bytes.len() != size || stored.key_ref() != Some(key.id()) {
        return Err(invalid());
    }
    let mut material = Zeroizing::new([0u8; SECRET]);
    let (secret, prefix) = key.for_wrapping();
    material[..KEY].copy_from_slice(secret);
    material[KEY..].copy_from_slice(prefix);
    let pin = hex::encode(key.id());
    let wrapped = sealer.seal(WRAP, &format!("{binding}/{pin}"), &material[..]);
    bytes[..PIN].copy_from_slice(&key.id());
    bytes[PIN..HEADER].copy_from_slice(&wrapped);
    Ok(Sealed {
        cid: rchat_netcard::raw_cid(&bytes),
        pin,
        bytes,
    })
}

/// Reopen the stored FileKey format after the transient store receipt has
/// gone away. The grant's CID covers the entire block, including random
/// padding. The standard layout checks each AEAD tag and last-chunk padding.
pub(super) async fn open(
    state: &AppState,
    grant: &Grant,
    binding: &str,
    size: usize,
    input: Buffered,
) -> Result<Vec<u8>, ApiError> {
    let expected = length(size)?;
    if input.data.len() != expected
        || hex::encode(&input.data[..PIN]) != grant.pin
        || input.data[HEADER] != Suite::H1.id()
        || rchat_netcard::raw_cid(&input.data) != grant.cid
    {
        return Err(invalid());
    }
    let record = &input.data[PIN..HEADER];
    let opener = Opener::of(&state.db, [record]).await?;
    let material = opener
        .open(WRAP, &format!("{binding}/{}", grant.pin), record)
        .filter(|s| s.len() == SECRET)
        .ok_or_else(invalid)?;
    tokio::task::spawn_blocking(move || open_chunks(&material, size, &input.data[HEADER..]))
        .await
        .map_err(ApiError::internal)?
}

/// Both storage adapters authenticate their own wrapper and full CID
/// before opening the shared padded FileKey format.
pub(in crate::infrastructure::stores) fn open_chunks(
    material: &[u8],
    size: usize,
    sealed: &[u8],
) -> Result<Vec<u8>, ApiError> {
    if material.len() != SECRET
        || sealed.len() != length(size)? - HEADER
        || sealed[0] != Suite::H1.id()
    {
        return Err(invalid());
    }
    let key: &[u8; 32] = material[..KEY].try_into().map_err(|_| invalid())?;
    let prefix: &[u8; 8] = material[KEY..].try_into().map_err(|_| invalid())?;
    let layout = Layout::new(size as u64).map_err(|_| invalid())?;
    let mut plain = Zeroizing::new(Vec::with_capacity(size));
    for index in 0..layout.chunks() {
        let start = 1 + index as usize * SEALED_CHUNK;
        let chunk = sealed
            .get(start..start + SEALED_CHUNK)
            .ok_or_else(invalid)?;
        let bytes = Zeroizing::new(
            layout
                .open(key, prefix, index, chunk)
                .map_err(|_| invalid())?,
        );
        plain.extend_from_slice(&bytes);
    }
    if plain.len() != size {
        return Err(invalid());
    }
    Ok(std::mem::take(&mut *plain))
}
