//! The book lock serializes first use and migration of legacy client folders.
//! System keychains can run their own event loop, so access them off the CLI runtime.
use crate::{
    Exit,
    output::Secret,
    seal::{Credential, Error, Folder, Keychain, Record, Vault},
};
use keyring_core::{CredentialStore, Entry};
use rchat_client::StorageVault;
use std::{
    io::{self, Write},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use super::local::{LocalAccount, LocalBook, read_private};

const META: &str = "seal.json";
const REQUIRED: &str = "seal.required";

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
#[cfg(windows)]
use windows_native_keyring_store::Store;
#[cfg(target_os = "linux")]
use zbus_secret_service_keyring_store::Store;

struct SystemStore(Arc<CredentialStore>);

impl SystemStore {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    fn new() -> Result<Self, Error> {
        Ok(Self(Store::new().map_err(|_| Error::Keychain)?))
    }

    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    fn new() -> Result<Self, Error> {
        Err(Error::Keychain)
    }

    fn entry(&self, service: &str, user: &str) -> Result<Entry, Error> {
        Entry::new_in_store(&self.0, service, user).map_err(|_| Error::Keychain)
    }
}

impl Keychain for SystemStore {
    fn get(&mut self, service: &str, user: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
        let bytes = Zeroizing::new(
            self.entry(service, user)?
                .get_secret()
                .map_err(|_| Error::Keychain)?,
        );
        let mut key = Zeroizing::new([0; 32]);
        if bytes.len() != key.len() {
            return Err(Error::Keychain);
        }
        key.copy_from_slice(&bytes);
        Ok(key)
    }

    fn create(&mut self, service: &str, user: &str, key: &[u8; 32]) -> Result<(), Error> {
        let entry = self.entry(service, user)?;
        if !matches!(entry.get_secret(), Err(keyring_core::Error::NoEntry)) {
            return Err(Error::Keychain);
        }
        entry.set_secret(key).map_err(|_| Error::Keychain)?;
        if self.get(service, user)?.as_ref() != key {
            return Err(Error::Keychain);
        }
        Ok(())
    }
}

struct AccountVault {
    account: String,
    vault: Vault,
}

impl AccountVault {
    fn record<'a>(&'a self, store: &'a str, key: &'a str) -> Record<'a> {
        Record {
            account: &self.account,
            store,
            key,
        }
    }
}

impl StorageVault for AccountVault {
    fn seal(&self, store: &str, name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
        self.vault
            .seal(self.record(store, name), bytes)
            .map_err(|_| io::ErrorKind::InvalidData.into())
    }

    fn open(&self, store: &str, name: &str, bytes: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.vault
            .open(self.record(store, name), bytes)
            .map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

impl LocalBook {
    /// Open the existing vault, or initialize it under the account book's lock.
    /// A missing key or metadata file must never replace an existing key.
    pub fn unlock(
        &self,
        local: &LocalAccount,
        use_keychain: bool,
        prompt: impl FnOnce(bool) -> Result<Secret, Exit>,
    ) -> Result<Arc<dyn StorageVault>, Exit> {
        let root = &self.root;
        let meta = root.join(META);
        let required = root.join(REQUIRED);
        let bytes = match read_private(&meta, 8192) {
            Ok(bytes) => Some(bytes),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && !required.try_exists().map_err(|_| Exit::Error)? =>
            {
                None
            }
            Err(_) => return Err(Exit::Refused),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Exit::Error)?
            .as_secs();
        let folder = || match &bytes {
            Some(meta) => Folder::Sealed(meta),
            None => Folder::Empty,
        };
        let (has_keychain, has_passphrase) = match &bytes {
            Some(meta) => Vault::wrappings(meta).map_err(|_| Exit::Refused)?,
            None => (true, true),
        };
        let system = if use_keychain && has_keychain {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut os = SystemStore::new()?;
                        Vault::unlock(folder(), Credential::Keychain(&mut os), now)
                    })
                    .join()
                    .map_err(|_| Exit::Error)
            })?
        } else {
            Err(Error::NoWrapping)
        };
        let vault = match system {
            Ok(vault) => vault,
            Err(Error::NoWrapping) | Err(Error::Keychain) if has_passphrase => {
                let pass = prompt(bytes.is_none())?;
                Vault::unlock(folder(), Credential::Passphrase(&pass), now)
                    .map_err(|_| Exit::Refused)?
            }
            Err(_) => return Err(Exit::Refused),
        };
        if bytes.is_none() {
            let mut tmp = NamedTempFile::new_in(root).map_err(|_| Exit::Error)?;
            tmp.write_all(&vault.metadata().map_err(|_| Exit::Error)?)
                .map_err(|_| Exit::Error)?;
            tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
            tmp.persist_noclobber(&meta).map_err(|_| Exit::Error)?;
        }
        if !required.try_exists().map_err(|_| Exit::Error)? {
            let marker = NamedTempFile::new_in(root).map_err(|_| Exit::Error)?;
            marker.as_file().sync_all().map_err(|_| Exit::Error)?;
            marker
                .persist_noclobber(&required)
                .map_err(|_| Exit::Error)?;
            #[cfg(unix)]
            std::fs::File::open(root)
                .and_then(|f| f.sync_all())
                .map_err(|_| Exit::Error)?;
        }
        // The first account keeps the legacy per-origin location, including
        // when a later login attaches its username to an existing session.
        let account = if local.data_dir == *root {
            local.origin.clone()
        } else {
            local.id.clone().ok_or(Exit::Refused)?
        };
        Ok(Arc::new(AccountVault { account, vault }))
    }
}
