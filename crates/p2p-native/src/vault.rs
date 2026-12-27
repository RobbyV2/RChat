//! A native identity owns a private directory. Its redb lock covers the device keys as
//! well. Never replace a missing or unreadable vault when reopening an existing identity.
use crate::{RedbStore, blocking, local};
use rchat_crypto::{
    aead::{self, Aead, KEY_LEN},
    hash::sha256,
    random,
};
use rchat_p2p::host::{Local, Vault};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::NamedTempFile;
use tokio::sync::RwLock;
use zeroize::Zeroizing;

const FORMAT: &[u8] = b"RCPKEY1\0";
const ENTRY: usize = 4 + KEY_LEN;
const MAX_KEYS: usize = 4096;
type Secret = Zeroizing<[u8; KEY_LEN]>;
type Keys = BTreeMap<u32, Secret>;

/// An unlocked, account-bound credential store. Keep it attached to the slot
/// for the lifetime of the device, including key rotation and retirement.
pub trait DeviceKeyProtection: Send + Sync {
    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>>;
    fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>>;
}

type Protection = Option<Arc<dyn DeviceKeyProtection>>;
const WRAPPED: &[u8] = b"RCPVAULT1\0";
const MAX_BYTES: usize = FORMAT.len() + MAX_KEYS * ENTRY + 32 + 4096;

#[derive(Clone)]
pub struct IdentityStorage {
    pub store: RedbStore,
    pub vault: FileVault,
}

impl IdentityStorage {
    /// Create a new identity slot. The parent directory must already exist.
    pub async fn create(dir: impl AsRef<Path>) -> Result<Self, Local> {
        Self::load(dir.as_ref().to_owned(), true, None).await
    }

    pub async fn open(dir: impl AsRef<Path>) -> Result<Self, Local> {
        Self::load(dir.as_ref().to_owned(), false, None).await
    }

    pub async fn create_protected(
        dir: impl AsRef<Path>,
        protection: Arc<dyn DeviceKeyProtection>,
    ) -> Result<Self, Local> {
        Self::load(dir.as_ref().to_owned(), true, Some(protection)).await
    }

    /// Refuse plaintext when a protected slot is expected.
    pub async fn open_protected(
        dir: impl AsRef<Path>,
        protection: Arc<dyn DeviceKeyProtection>,
    ) -> Result<Self, Local> {
        Self::load(dir.as_ref().to_owned(), false, Some(protection)).await
    }

    async fn load(dir: PathBuf, create: bool, protection: Protection) -> Result<Self, Local> {
        let dir = blocking(move || {
            if create {
                let mut builder = fs::DirBuilder::new();
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                builder.create(&dir).map_err(local)?;
            }
            let metadata = fs::symlink_metadata(&dir).map_err(local)?;
            if !metadata.is_dir() || !private(&metadata) {
                return Err(Local::new("P2P identity directory must be private"));
            }
            if !create
                && !fs::symlink_metadata(dir.join("p2p.redb"))
                    .map_err(local)?
                    .is_file()
            {
                return Err(Local::new("invalid P2P identity database"));
            }
            fs::canonicalize(dir).map_err(local)
        })
        .await?;
        let store = RedbStore::open_file(&dir.join("p2p.redb"), create).await?;
        let lease = store.clone();
        let vault = blocking(move || {
            let path = dir.join("device.keys");
            let keys = if create {
                let keys = Keys::from([(1, fresh()?)]);
                persist(&path, &keys, true, &protection)?;
                sync_parent(&path)?;
                keys
            } else {
                read_keys(&path, &protection)?
            };
            Ok(FileVault(Arc::new(Inner {
                path,
                protection,
                keys: Arc::new(RwLock::new(keys)),
                _lease: lease,
            })))
        })
        .await?;
        Ok(Self { store, vault })
    }
}

fn private(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

pub(crate) fn sync_parent(path: &Path) -> Result<(), Local> {
    #[cfg(unix)]
    File::open(path.parent().expect("identity directory"))
        .and_then(|f| f.sync_all())
        .map_err(local)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn fresh() -> Result<Secret, Local> {
    let mut key = Zeroizing::new([0; KEY_LEN]);
    random::fill(key.as_mut()).map_err(local)?;
    Ok(key)
}

fn persist(path: &Path, keys: &Keys, create: bool, protection: &Protection) -> Result<(), Local> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(FORMAT.len() + keys.len() * ENTRY + 32));
    bytes.extend(FORMAT);
    for (id, key) in keys {
        bytes.extend(id.to_be_bytes());
        bytes.extend_from_slice(key.as_ref());
    }
    // Detect truncated writes and accidental damage before accepting a key ring.
    let digest = Zeroizing::new(sha256(&bytes));
    bytes.extend_from_slice(digest.as_ref());
    let mut file =
        NamedTempFile::new_in(path.parent().expect("identity directory")).map_err(local)?;
    if let Some(vault) = protection {
        let sealed = vault.seal(&bytes).map_err(local)?;
        if sealed.len() + WRAPPED.len() > MAX_BYTES || vault.open(&sealed).map_err(local)? != bytes
        {
            return Err(Local::new("cannot protect P2P device keys"));
        }
        file.write_all(WRAPPED).map_err(local)?;
        file.write_all(&sealed).map_err(local)?;
    } else {
        file.write_all(&bytes).map_err(local)?;
    }
    file.as_file().sync_all().map_err(local)?;
    if create {
        file.persist_noclobber(path)
    } else {
        file.persist(path)
    }
    .map_err(local)?;
    Ok(())
}

fn read_keys(path: &Path, protection: &Protection) -> Result<Keys, Local> {
    let bad = || Local::new("invalid P2P device keys");
    let metadata = fs::symlink_metadata(path).map_err(local)?;
    if !metadata.is_file() || !private(&metadata) || metadata.len() > MAX_BYTES as u64 {
        return Err(bad());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(metadata.len() as usize));
    File::open(path)
        .map_err(local)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(local)?;
    if bytes.len() > MAX_BYTES {
        return Err(bad());
    }
    if let Some(vault) = protection {
        bytes = vault
            .open(bytes.strip_prefix(WRAPPED).ok_or_else(bad)?)
            .map_err(local)?;
    }
    let (body, checksum) = bytes.split_last_chunk::<32>().ok_or_else(bad)?;
    if sha256(body) != *checksum {
        return Err(bad());
    }
    let (rows, tail) = body
        .strip_prefix(FORMAT)
        .ok_or_else(bad)?
        .as_chunks::<ENTRY>();
    if rows.is_empty() || !tail.is_empty() || rows.len() > MAX_KEYS {
        return Err(bad());
    }
    let mut keys = Keys::new();
    for row in rows {
        let id = u32::from_be_bytes(row[..4].try_into().unwrap());
        if id == 0 || keys.last_key_value().is_some_and(|(&last, _)| id <= last) {
            return Err(bad());
        }
        keys.insert(id, Zeroizing::new(row[4..].try_into().unwrap()));
    }
    Ok(keys)
}

struct Inner {
    path: PathBuf,
    protection: Protection,
    keys: Arc<RwLock<Keys>>,
    _lease: RedbStore,
}

#[derive(Clone)]
pub struct FileVault(Arc<Inner>);

impl FileVault {
    pub(crate) fn directory(&self) -> &Path {
        self.0.path.parent().expect("identity directory")
    }

    /// The highest key id is current. Keep earlier ids readable while the core reboxes
    /// old rows and files, even if it has to resume the job after a restart.
    pub async fn rotate(&self) -> Result<u32, Local> {
        self.change(None).await
    }

    /// Only call after migrating all records under the old id.
    pub async fn forget(&self, id: u32) -> Result<(), Local> {
        self.change(Some(id)).await.map(|_| ())
    }

    async fn change(&self, remove: Option<u32>) -> Result<u32, Local> {
        let inner = self.0.clone();
        let mut held = inner.keys.clone().write_owned().await;
        blocking(move || {
            let current = *held.last_key_value().expect("initialized").0;
            let mut next = held.clone();
            let id = if let Some(id) = remove {
                if id == current {
                    return Err(Local::new("cannot forget current device key"));
                }
                if next.remove(&id).is_none() {
                    return Ok(current);
                }
                current
            } else {
                let id = current
                    .checked_add(1)
                    .filter(|_| next.len() < MAX_KEYS)
                    .ok_or_else(|| Local::new("device key limit"))?;
                next.insert(id, fresh()?);
                id
            };
            persist(&inner.path, &next, false, &inner.protection)?;
            // Keep memory in sync with the rename even if the caller cancelled the task.
            *held = next;
            sync_parent(&inner.path)?;
            Ok(id)
        })
        .await
    }
}

impl Vault for FileVault {
    fn current(&self) -> impl Future<Output = Result<u32, Local>> + 'static {
        let vault = self.clone();
        async move {
            Ok(*vault
                .0
                .keys
                .read()
                .await
                .last_key_value()
                .expect("initialized")
                .0)
        }
    }

    fn seal(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        plain: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, Local>> + 'static {
        let vault = self.clone();
        async move {
            let keys = vault.0.keys.clone().read_owned().await;
            blocking(move || {
                let key = keys
                    .get(&key_id)
                    .ok_or_else(|| Local::new("missing device key"))?;
                aead::seal(Aead::Aes256Gcm, key, &nonce, &aad, &Zeroizing::new(plain))
                    .map_err(local)
            })
            .await
        }
    }

    fn open(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        sealed: Vec<u8>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Local>> + 'static {
        let vault = self.clone();
        async move {
            let keys = vault.0.keys.clone().read_owned().await;
            blocking(move || {
                let Some(key) = keys.get(&key_id) else {
                    return Ok(None);
                };
                Ok(aead::open(Aead::Aes256Gcm, key, &nonce, &aad, &sealed).ok())
            })
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p::proto::rng::SystemRng;
    use rchat_p2p::store::{Key, Record, Store, Table, Write, sealed};
    use tempfile::tempdir;

    struct Account(&'static [u8]);

    impl DeviceKeyProtection for Account {
        fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
            use rchat_crypto::record::{Header, Version, seal_random};
            seal_random(
                Header {
                    version: Version::Device,
                    key_id: 1,
                },
                &[7; 32],
                self.0,
                plain,
            )
            .map_err(|_| io::ErrorKind::InvalidData.into())
        }

        fn open(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
            use rchat_crypto::record::{Version, open};
            open(Version::Device, &[7; 32], self.0, sealed)
                .map(Zeroizing::new)
                .map_err(|_| io::ErrorKind::InvalidData.into())
        }
    }

    #[tokio::test]
    async fn account_protection_survives_rotation_and_cannot_be_downgraded() {
        let dir = tempdir().unwrap();
        let slot = dir.path().join("main");
        let vault = Arc::new(Account(b"account:main"));
        let data = IdentityStorage::create_protected(&slot, vault.clone())
            .await
            .unwrap();
        assert!(
            fs::read(slot.join("device.keys"))
                .unwrap()
                .starts_with(WRAPPED)
        );
        data.vault.rotate().await.unwrap();
        data.vault.forget(1).await.unwrap();
        drop(data);
        let saved = fs::read(slot.join("device.keys")).unwrap();
        assert!(saved.starts_with(WRAPPED));
        assert!(IdentityStorage::open(&slot).await.is_err());
        assert!(
            IdentityStorage::open_protected(&slot, Arc::new(Account(b"other:main")))
                .await
                .is_err()
        );
        assert_eq!(fs::read(slot.join("device.keys")).unwrap(), saved);
        let data = IdentityStorage::open_protected(&slot, vault.clone())
            .await
            .unwrap();
        assert_eq!(data.vault.current().await.unwrap(), 2);
        let other = dir.path().join("legacy");
        drop(IdentityStorage::create(&other).await.unwrap());
        assert!(
            IdentityStorage::open_protected(&other, vault)
                .await
                .is_err()
        );
        assert!(IdentityStorage::open(&other).await.is_ok());
    }

    #[tokio::test]
    async fn sealed_records_survive_restarts_rotation_and_retirement() {
        let dir = tempdir().unwrap();
        let slot = dir.path().join("alice");
        let data = IdentityStorage::create(&slot).await.unwrap();
        assert_eq!(data.vault.current().await.unwrap(), 1);
        assert!(IdentityStorage::create(&slot).await.is_err());
        let plain = b"stored on this device".to_vec();
        let wire = sealed::seal(
            &data.vault,
            &SystemRng,
            "events",
            "e",
            "room",
            plain.clone(),
        )
        .await
        .unwrap();
        let row = Record::new(
            Table::Events,
            Key::text("e"),
            serde_json::json!({"id":"e","wire":wire}),
        )
        .unwrap();
        data.store.write(vec![Write::Put(row)]).await.unwrap();
        let (a, b) = tokio::join!(data.vault.rotate(), data.vault.rotate());
        let mut ids = [a.unwrap(), b.unwrap()];
        ids.sort();
        assert_eq!(ids, [2, 3]);
        let held = data.vault.clone();
        drop(data);
        assert!(IdentityStorage::open(&slot).await.is_err());
        drop(held);

        let data = IdentityStorage::open(&slot).await.unwrap();
        assert_eq!(data.vault.current().await.unwrap(), 3);
        let row = data
            .store
            .read((Table::Events, Key::text("e")))
            .await
            .unwrap()
            .unwrap();
        let bytes: Vec<u8> = serde_json::from_value(row.value()["wire"].clone()).unwrap();
        assert_eq!(bytes, wire);
        assert_eq!(
            sealed::open(&data.vault, "events", "e", "room", &bytes)
                .await
                .unwrap(),
            Some(plain.clone())
        );
        for (table, id, room) in [
            ("rooms", "e", "room"),
            ("events", "f", "room"),
            ("events", "e", "other"),
        ] {
            assert!(
                sealed::open(&data.vault, table, id, room, &bytes)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let fresh = sealed::seal(
            &data.vault,
            &SystemRng,
            "events",
            "e",
            "room",
            plain.clone(),
        )
        .await
        .unwrap();
        assert!(data.vault.forget(3).await.is_err());
        data.vault.forget(1).await.unwrap();
        drop(data);
        let data = IdentityStorage::open(&slot).await.unwrap();
        assert!(
            sealed::open(&data.vault, "events", "e", "room", &wire)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sealed::open(&data.vault, "events", "e", "room", &fresh)
                .await
                .unwrap(),
            Some(plain)
        );
    }

    #[tokio::test]
    async fn a_missing_database_or_lost_or_damaged_keys_are_never_regenerated() {
        let dir = tempdir().unwrap();
        let slot = dir.path().join("slot");
        assert!(IdentityStorage::open(&slot).await.is_err());
        drop(IdentityStorage::create(&slot).await.unwrap());
        let path = slot.join("device.keys");
        let mut bytes = fs::read(&path).unwrap();
        bytes[FORMAT.len() + 5] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(IdentityStorage::open(&slot).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_file(&path).unwrap();
        assert!(IdentityStorage::open(&slot).await.is_err());
        assert!(!path.exists());
        let other = dir.path().join("other");
        drop(IdentityStorage::create(&other).await.unwrap());
        let db = other.join("p2p.redb");
        fs::remove_file(&db).unwrap();
        assert!(IdentityStorage::open(&other).await.is_err());
        assert!(!db.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_device_keys_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let slot = dir.path().join("slot");
        let data = IdentityStorage::create(&slot).await.unwrap();
        data.vault.rotate().await.unwrap();
        drop(data);
        let path = slot.join("device.keys");
        assert!(private(&fs::metadata(&slot).unwrap()));
        assert!(private(&fs::metadata(&path).unwrap()));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(IdentityStorage::open(&slot).await.is_err());
    }
}
