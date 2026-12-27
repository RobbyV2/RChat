//! Private installation data, scoped to a canonical instance origin.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_crypto::{hash::sha256, random};
use tempfile::NamedTempFile;

/// A caller's unlocked credential store. Both methods authenticate the store and
/// file names. The client never asks for the wrapping key.
pub trait StorageVault: Send + Sync {
    fn seal(&self, store: &str, name: &str, bytes: &[u8]) -> io::Result<Vec<u8>>;
    fn open(&self, store: &str, name: &str, bytes: &[u8]) -> io::Result<Zeroizing<Vec<u8>>>;
}

pub(crate) type Protection = Option<Arc<dyn StorageVault>>;
pub(crate) struct Storage(pub(crate) PathBuf, Protection);

const BINDING: &str = "vault.binding";
const PROTECTED_LIMIT: u64 = 8192;

impl Storage {
    /// Protect this directory's existing key files before making the binding
    /// durable. An interrupted conversion resumes without rewriting sealed keys.
    pub(crate) fn protected(
        mut self,
        vault: Protection,
        files: &[(&str, usize)],
    ) -> io::Result<Self> {
        let Some(vault) = vault else {
            if self.0.join(BINDING).try_exists()? {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(self);
        };
        let _lock = self.lock("vault.lock")?;
        let store = self.scope()?;
        if let Some(marker) = self.read(BINDING, PROTECTED_LIMIT)? {
            if vault.open(store, BINDING, &marker)?.as_slice() != b"rchat-client" {
                return Err(io::ErrorKind::InvalidData.into());
            }
        } else {
            for &(name, size) in files {
                let Some(stored) = self.read(name, PROTECTED_LIMIT)? else {
                    continue;
                };
                let stored = Zeroizing::new(stored);
                if stored.len() != size {
                    if vault.open(store, name, &stored)?.len() != size {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    continue;
                }
                let sealed = vault.seal(store, name, &stored)?;
                if sealed.len() <= size || vault.open(store, name, &sealed)? != stored {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut file = NamedTempFile::new_in(&self.0)?;
                file.write_all(&sealed)?;
                file.as_file().sync_all()?;
                file.persist(self.0.join(name)).map_err(|e| e.error)?;
            }
            self.write(BINDING, &vault.seal(store, BINDING, b"rchat-client")?)?;
        }
        self.1 = Some(vault);
        Ok(self)
    }

    fn scope(&self) -> io::Result<&str> {
        self.0
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(io::ErrorKind::InvalidData.into())
    }

    pub(crate) fn lock(&self, name: &str) -> io::Result<File> {
        self.write(name, &[])?;
        let mut options = File::options();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use rustix::fs::OFlags;
            std::os::unix::fs::OpenOptionsExt::custom_flags(
                &mut options,
                (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32,
            );
        }
        let file = options.open(self.0.join(name))?;
        let meta = file.metadata()?;
        if !meta.is_file() || !private(&meta) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        file.lock()?;
        Ok(file)
    }

    pub(crate) fn read_secret(&self, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
        let Some(vault) = &self.1 else {
            return self.read(name, limit);
        };
        let Some(stored) = self.read(name, PROTECTED_LIMIT)? else {
            return Ok(None);
        };
        let mut plain = vault.open(self.scope()?, name, &stored)?;
        if plain.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(std::mem::take(&mut *plain)))
    }

    pub(crate) fn write_secret(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        match &self.1 {
            Some(vault) => self.write(name, &vault.seal(self.scope()?, name, bytes)?),
            None => self.write(name, bytes),
        }
    }
}

impl Storage {
    pub fn open(parent: &Path, origin: &str) -> io::Result<Self> {
        let dir = parent.join(URL_SAFE_NO_PAD.encode(sha256(origin.as_bytes())));
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir)?;
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() || !private(&metadata) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(dir, None))
    }

    pub fn read(&self, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use rustix::fs::OFlags;
            std::os::unix::fs::OpenOptionsExt::custom_flags(
                &mut options,
                (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32,
            );
        }
        let file = match options.open(self.0.join(name)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || !private(&metadata) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(bytes))
    }

    pub fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut file = NamedTempFile::new_in(&self.0)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(self.0.join(name)) {
            Ok(_) => {
                #[cfg(unix)]
                File::open(&self.0)?.sync_all()?;
                Ok(())
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e.error),
        }
    }
}

pub(crate) fn private(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.mode() & 0o077 == 0
            && (!metadata.is_file() || metadata.nlink() == 1)
    }
    #[cfg(not(unix))]
    {
        !metadata.is_symlink()
    }
}

pub fn client_id(storage: Option<&Storage>) -> io::Result<String> {
    let create = || {
        let mut bytes = [0u8; 16];
        random::fill(&mut bytes).map_err(|_| io::Error::other("No entropy"))?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    };
    let Some(storage) = storage else {
        return create();
    };
    let name = "client-id";
    let bytes = match storage.read_secret(name, 22)? {
        Some(id) => id,
        None => {
            storage.write_secret(name, create()?.as_bytes())?;
            storage
                .read_secret(name, 22)?
                .ok_or(io::ErrorKind::NotFound)?
        }
    };
    let id = String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    if !rchat_pow::client_id_ok(&id) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installation_ids_are_scoped_and_stable() {
        let root = tempfile::tempdir().unwrap();
        let id =
            |origin: &str| client_id(Some(&Storage::open(root.path(), origin).unwrap())).unwrap();
        let origin = "https://chat.example";
        assert_eq!(id(origin), id(origin));
        assert_ne!(id(origin), id("https://elsewhere.example"));
        assert_ne!(client_id(None).unwrap(), client_id(None).unwrap());
        #[cfg(unix)]
        {
            let store = Storage::open(root.path(), origin).unwrap();
            let path = store.0.join("client-id");
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(root.path().join("elsewhere"), path).unwrap();
            assert!(client_id(Some(&store)).is_err());
        }
    }
}
