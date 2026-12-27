//! Only the logged-in account's own slots may be opened, listed or deleted.
use super::{Client, Error, Identity, Result};
use crate::{
    StorageVault,
    storage::{self, Storage},
};
use rchat_p2p_native::{DeviceKeyProtection, IdentityStorage};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};
use zeroize::Zeroizing;

struct KeyProtection {
    vault: Arc<dyn StorageVault>,
    scope: String,
}

impl DeviceKeyProtection for KeyProtection {
    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        self.vault.seal(&self.scope, "device.keys", plain)
    }

    fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        self.vault.open(&self.scope, "device.keys", sealed)
    }
}

fn valid(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn account(client: &Client) -> Result<PathBuf> {
    if client.session().is_none() || client.is_ended() {
        return Err(Error::Credential);
    }
    let username = client.account().await?.username.clone();
    let parent = client.data_dir().ok_or(Error::Storage)?.to_owned();
    let origin = client.origin().to_owned();
    tokio::task::spawn_blocking(move || -> io::Result<PathBuf> {
        let host = Storage::open(&parent, &origin)?;
        Ok(Storage::open(&host.0, &username)?.0)
    })
    .await
    .map_err(|_| Error::Storage)?
    .map_err(|_| Error::Storage)
}

pub(super) struct Slot {
    path: PathBuf,
    protection: Option<Arc<dyn DeviceKeyProtection>>,
}

impl Slot {
    #[cfg(test)]
    pub(super) fn test(path: PathBuf) -> Self {
        Self {
            path,
            protection: None,
        }
    }

    pub(super) async fn for_client(client: &Client, name: &str) -> Result<Self> {
        if !valid(name) {
            return Err(Error::Path);
        }
        let account = account(client).await?;
        let protection = if let Some(vault) = client.storage_vault() {
            // Bind the key to the same canonical origin and account directory
            // hashes used by Storage::open, independent of the data root.
            let user = account
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or(Error::Storage)?;
            let host = account
                .parent()
                .and_then(Path::file_name)
                .and_then(|v| v.to_str())
                .ok_or(Error::Storage)?;
            let scope = format!("p2p/{host}/{user}/{name}");
            Some(Arc::new(KeyProtection { vault, scope }) as Arc<dyn DeviceKeyProtection>)
        } else {
            None
        };
        Ok(Self {
            path: account.join(format!("peer-{name}")),
            protection,
        })
    }

    pub(super) async fn load(&self, create: bool) -> Result<IdentityStorage> {
        match (create, self.protection.clone()) {
            (true, Some(vault)) => IdentityStorage::create_protected(&self.path, vault).await,
            (false, Some(vault)) => IdentityStorage::open_protected(&self.path, vault).await,
            (true, None) => IdentityStorage::create(&self.path).await,
            (false, None) => IdentityStorage::open(&self.path).await,
        }
        .map_err(|_| Error::Storage)
    }

    async fn remove(self) -> Result<()> {
        // Opening checks the vault binding and holds the exclusive database
        // lease until the old slot is out of reach of concurrent open calls.
        let lease = self.load(false).await?;
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let path = self.path;
            let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            validate_contents(&path)?;
            let trash = tempfile::tempdir_in(parent)?;
            fs::rename(path, trash.path().join("slot"))?;
            drop(lease);
            trash.close()
        })
        .await
        .map_err(|_| Error::Storage)?
        .map_err(|_| Error::Storage)
    }
}

// Refuse to recursively remove data belonging to another application.
fn validate_contents(path: &Path) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(invalid)?;
        if matches!(name, "p2p.redb" | "device.keys") && entry.file_type()?.is_file() {
            continue;
        }
        if !entry.file_type()?.is_dir()
            || !name
                .strip_prefix("file-")
                .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(invalid());
        }
        for block in fs::read_dir(entry.path())? {
            let block = block?;
            if !block.file_type()?.is_file()
                || !block
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.parse::<u32>().is_ok_and(|i| i.to_string() == s))
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

fn list(account: &Path) -> io::Result<Vec<String>> {
    let mut slots = vec![];
    for item in fs::read_dir(account)? {
        let item = item?;
        let name = item.file_name();
        let Some(slot) = name
            .to_str()
            .and_then(|v| v.strip_prefix("peer-"))
            .filter(|v| valid(v))
        else {
            continue;
        };
        let dir = fs::symlink_metadata(item.path())?;
        if dir.is_dir()
            && storage::private(&dir)
            && fs::symlink_metadata(item.path().join("device.keys"))
                .is_ok_and(|m| m.is_file() && storage::private(&m))
            && fs::symlink_metadata(item.path().join("p2p.redb")).is_ok_and(|m| m.is_file())
        {
            slots.push(slot.to_owned());
        }
    }
    slots.sort_unstable();
    Ok(slots)
}

impl Identity {
    /// List local identity slot names without starting a peer connection.
    pub async fn list(client: &Client) -> Result<Vec<String>> {
        let account = account(client).await?;
        tokio::task::spawn_blocking(move || list(&account))
            .await
            .map_err(|_| Error::Storage)?
            .map_err(|_| Error::Storage)
    }

    /// Delete an inactive slot's keys, event log and local files. The caller
    /// must obtain confirmation before invoking this irreversible operation.
    pub async fn remove(client: &Client, name: &str) -> Result<()> {
        Slot::for_client(client, name).await?.remove().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_delete_idle_owned_slots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer-main");
        let slot = || Slot::test(path.clone());
        let open = slot().load(true).await.unwrap();
        open.stage_file(b"payload".to_vec()).await.unwrap();
        fs::create_dir(dir.path().join("peer-incomplete")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, dir.path().join("peer-link")).unwrap();
        assert_eq!(list(dir.path()).unwrap(), ["main"]);
        assert!(slot().remove().await.is_err());
        drop(open);
        fs::write(path.join("unrelated"), b"keep").unwrap();
        assert!(slot().remove().await.is_err());
        assert_eq!(fs::read(path.join("unrelated")).unwrap(), b"keep");
        fs::remove_file(path.join("unrelated")).unwrap();
        slot().remove().await.unwrap();
        assert!(!path.exists());
        assert!(dir.path().join("peer-incomplete").exists());
        assert!(list(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn slot_names_are_single_components() {
        for name in ["", ".", "..", "a/b", "other\\slot", "x y", &"a".repeat(65)] {
            assert!(!valid(name));
        }
        assert!(valid("first-Mac_2"));
    }
}
