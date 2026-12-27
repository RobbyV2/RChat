//! One raw CIDv1 block of padded ciphertext. The only copy of the wrapped
//! key leaves through the authenticated response to the original uploader.
//! Neither the key record nor the attachment's metadata enters the RPC body.

use std::io::{self, Write};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_placement::{Exposure, KeyHome, Placement, Store};
use rchat_stores::{Error, Material, Stage, StoredRef};
use sqlx::Row;
use zeroize::Zeroizing;

use super::{IpfsPin, MAX_BLOCK, unavailable};
use crate::api::{ApiError, access::not_found};
use crate::crypt::{
    self,
    copies::{Column, Opener, Sealer},
    media::{MediaKey, chunk_len, chunks},
};
use crate::db::media as files;
use crate::state::AppState;

const WRAP: Column = Column {
    table: "media_ipfs_pins",
    column: "private_receipt_v1",
};

/// This type has no public constructor. Only a verified IPFS placement
/// and a complete, encrypted store transfer produce a publishable block.
pub(super) struct Ciphertext {
    pub(super) cid: String,
    pub(super) bytes: Vec<u8>,
    _sealed: (),
}

/// The caller already passed the message and media gates. Do not call
/// S3 or follow a file to a different backend during a concurrent move.
pub(super) async fn source(
    state: &AppState,
    id: &str,
    size: usize,
) -> Result<Zeroizing<Vec<u8>>, ApiError> {
    if size == 0 || size > MAX_BLOCK {
        return Err(not_found());
    }
    let db = &state.db;
    let facts = files::facts(db, id).await?.ok_or_else(not_found)?;
    if facts.try_get::<i64, _>(2)? != size as i64 || facts.try_get::<Option<i64>, _>(7)?.is_some() {
        return Err(not_found());
    }
    let key = match facts.try_get::<Option<i64>, _>(5)? {
        None => None,
        Some(key_id) => {
            let key = MediaKey::named(db, u32::try_from(key_id).map_err(|_| not_found())?)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(not_found)?;
            let record = facts
                .try_get::<Option<Vec<u8>>, _>(6)?
                .ok_or_else(not_found)?;
            key.open_facts(id, &record).ok_or_else(not_found)?;
            Some(key)
        }
    };
    if facts.try_get::<i64, _>(3)? != 0 {
        if key.is_some() {
            return Err(not_found());
        }
        let inline = Zeroizing::new(files::inline(db, id).await?);
        return (inline.len() == size)
            .then_some(inline)
            .ok_or_else(not_found);
    }
    let total = chunks(size as u64);
    if facts.try_get::<i64, _>(4)? != total as i64 {
        return Err(not_found());
    }
    let mut source = Zeroizing::new(Vec::with_capacity(size));
    for seq in 0..total {
        let row = files::chunk(db, id, seq as i64)
            .await?
            .ok_or_else(not_found)?;
        let data: Vec<u8> = row.try_get(0)?;
        let bytes = Zeroizing::new(match &key {
            Some(key) => key
                .open_chunk(id, seq, total, &data)
                .map_err(|_| not_found())?,
            None => data,
        });
        if bytes.len() != chunk_len(size as u64, seq) {
            return Err(not_found());
        }
        source.extend_from_slice(&bytes);
    }
    Ok(source)
}

struct Staging(Vec<u8>);

impl Write for Staging {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_BLOCK - self.0.len() {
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
    type Receipt = Ciphertext;

    fn commit(self, object: &StoredRef) -> Result<Self::Receipt, Error> {
        if object.store() != Store::Ipfs
            || object.key_ref().is_none()
            || object.stored_bytes() != self.0.len() as u64
            || object.digest() != &rchat_crypto::hash::sha256(&self.0)
        {
            return Err(Error::Access);
        }
        Ok(Ciphertext {
            cid: rchat_netcard::raw_cid(&self.0),
            bytes: self.0,
            _sealed: (),
        })
    }
}

fn address(binding: &str, pin: &str, cid: &str) -> String {
    hex::encode(rchat_crypto::hash::sha256(
        format!("ipfs/v1/{binding}/{pin}/{cid}").as_bytes(),
    ))
}

pub(super) fn seal(
    placement: &Placement,
    mut source: &[u8],
    sealer: &Sealer,
    binding: &str,
    until: i64,
) -> Result<(Ciphertext, IpfsPin), ApiError> {
    if placement.store() != Store::Ipfs
        || !placement.pad()
        || placement.size() != source.len() as u64
        || placement.exposure() != Exposure::Ciphertext(KeyHome::Instance)
        || placement.pin_remote()
    {
        return Err(not_found());
    }
    let (stored, secret, object) = rchat_stores::put(
        placement,
        None,
        &mut source,
        Staging(Vec::with_capacity(MAX_BLOCK)),
    )
    .map_err(|_| unavailable())?;
    let Material::Instance(key) = secret.material() else {
        return Err(unavailable());
    };
    if stored.key_ref() != Some(key.id()) {
        return Err(unavailable());
    }
    let pin = hex::encode(key.id());
    let (file_key, prefix) = key.for_wrapping();
    let mut material = Zeroizing::new([0u8; 40]);
    material[..32].copy_from_slice(file_key);
    material[32..].copy_from_slice(prefix);
    let wrapped = sealer.seal(WRAP, &address(binding, &pin, &object.cid), &material[..]);
    let receipt = IpfsPin {
        pin,
        cid: object.cid.clone(),
        receipt: URL_SAFE_NO_PAD.encode(wrapped),
        expires_at: until,
        padded_size: stored.stored_bytes(),
    };
    Ok((object, receipt))
}

pub(super) async fn key(
    state: &AppState,
    receipt: &str,
    binding: &str,
    pin: &str,
    cid: &str,
) -> Result<Zeroizing<Vec<u8>>, ApiError> {
    let wrapped = URL_SAFE_NO_PAD.decode(receipt).map_err(|_| not_found())?;
    if wrapped.len() != crypt::OVERHEAD + 40 {
        return Err(not_found());
    }
    Opener::of(&state.db, [wrapped.as_slice()])
        .await?
        .open(WRAP, &address(binding, pin, cid), &wrapped)
        .filter(|material| material.len() == 40)
        .ok_or_else(not_found)
}
