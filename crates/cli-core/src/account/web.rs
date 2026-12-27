//! The private browser profile is a sibling of the terminal accounts. None of
//! its paths, vault namespace or lock come from requests or saved JSON.
use super::local::{LocalAccount, LocalBook, directory, read_private};
use crate::Exit;
use rchat_client::StorageVault;
use rchat_crypto::random;
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

pub struct WebFolder(LocalBook);

pub const MAX_SECRETS: usize = 8 * 1024 * 1024;

impl WebFolder {
    pub fn open(data_dir: &Path) -> Result<Self, Exit> {
        directory(data_dir)?;
        LocalBook::open(&data_dir.join("web")).map(Self)
    }

    pub fn book(&self) -> (&LocalBook, LocalAccount) {
        (
            &self.0,
            LocalAccount {
                origin: "rchat-cli-web".into(),
                id: None,
                username: None,
                instance_id: None,
                data_dir: self.0.root.clone(),
            },
        )
    }

    fn read(&self, name: &str, limit: usize) -> Result<Option<Zeroizing<Vec<u8>>>, Exit> {
        match read_private(&self.0.root.join(name), limit) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Exit::Refused),
        }
    }

    fn save(&self, name: &str, value: &[u8]) -> Result<(), Exit> {
        let dir = &self.0.root;
        let mut tmp = NamedTempFile::new_in(dir).map_err(|_| Exit::Error)?;
        tmp.write_all(value).map_err(|_| Exit::Error)?;
        tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
        tmp.persist(dir.join(name)).map_err(|_| Exit::Error)?;
        #[cfg(unix)]
        File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| Exit::Error)?;
        Ok(())
    }

    pub fn origin(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Exit> {
        self.read("origin.json", 256)
    }

    pub fn save_origin(&self, value: &[u8]) -> Result<(), Exit> {
        self.save("origin.json", value)
    }

    pub fn page_key(&self, vault: &dyn StorageVault) -> Result<Zeroizing<[u8; 32]>, Exit> {
        let mut key = Zeroizing::new([0; 32]);
        if let Some(sealed) = self.read("page-key", 128)? {
            let opened = vault
                .open("web", "page-key", &sealed)
                .map_err(|_| Exit::Refused)?;
            if opened.len() != key.len() {
                return Err(Exit::Refused);
            }
            key.copy_from_slice(&opened);
        } else {
            if self.secrets()?.is_some() {
                return Err(Exit::Refused);
            }
            random::fill(&mut *key).map_err(|_| Exit::Error)?;
            let sealed = vault
                .seal("web", "page-key", &*key)
                .map_err(|_| Exit::Error)?;
            self.save("page-key", &sealed)?;
        }
        Ok(key)
    }

    pub fn secrets(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Exit> {
        self.read("secrets", MAX_SECRETS)
    }

    pub fn save_secrets(&self, sealed: &[u8]) -> Result<(), Exit> {
        if sealed.len() > MAX_SECRETS {
            return Err(Exit::Limit);
        }
        self.save("secrets", sealed)
    }
}
