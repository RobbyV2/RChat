//! Where one group's MLS state lives: a store of its own, kept and restored as one blob.

use crate::Error;
use openmls_memory_storage::MemoryStorage;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use std::collections::BTreeMap;

const BLOB_VERSION: u8 = 1;

/// The crypto and the storage MLS runs over, for one group or for a device's KeyPackages.
#[derive(Default)]
pub(crate) struct Mem {
    crypto: RustCrypto,
    storage: MemoryStorage,
}

impl OpenMlsProvider for Mem {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    fn crypto(&self) -> &RustCrypto {
        &self.crypto
    }

    fn rand(&self) -> &RustCrypto {
        &self.crypto
    }
}

pub(crate) type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

impl Mem {
    pub(crate) fn with(entries: Entries) -> Mem {
        let mem = Mem::default();
        if let Ok(mut values) = mem.storage.values.write() {
            values.extend(entries);
        }
        mem
    }

    pub(crate) fn entries(&self) -> Entries {
        self.storage
            .values
            .read()
            .map(|values| values.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    pub(crate) fn remove(&self, key: &[u8]) {
        if let Ok(mut values) = self.storage.values.write() {
            values.remove(key);
        }
    }

    /// Everything stored, behind `tag` (a group id, or nothing for a device's KeyPackages).
    pub(crate) fn blob(&self, tag: &[u8]) -> Vec<u8> {
        let entries = self.entries();
        let mut out = vec![BLOB_VERSION];
        let mut field = |x: &[u8]| {
            out.extend_from_slice(&(x.len() as u32).to_be_bytes());
            out.extend_from_slice(x);
        };
        field(tag);
        for (key, value) in &entries {
            field(key);
            field(value);
        }
        out
    }

    /// Reads a blob back into its tag and a store.
    pub(crate) fn from_blob(blob: &[u8]) -> Result<(Vec<u8>, Mem), Error> {
        let (version, mut rest) = blob.split_first().ok_or(Error::Stored)?;
        if *version != BLOB_VERSION {
            return Err(Error::Stored);
        }
        let mut field = || {
            let (len, tail) = rest.split_first_chunk::<4>().ok_or(Error::Stored)?;
            let len = u32::from_be_bytes(*len) as usize;
            if tail.len() < len {
                return Err(Error::Stored);
            }
            let (x, tail) = tail.split_at(len);
            rest = tail;
            Ok(x.to_vec())
        };
        let tag = field()?;
        let mut entries = Entries::new();
        while let Ok(key) = field() {
            entries.insert(key, field()?);
        }
        if !rest.is_empty() {
            return Err(Error::Stored);
        }
        Ok((tag, Mem::with(entries)))
    }
}
