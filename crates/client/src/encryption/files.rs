//! Private, single-writer storage. The device thread owns the database lock.
use crate::storage::Storage;
use rchat_crypto::{
    aead::{self, Aead},
    random,
};
use rchat_e2ee::device::host::{
    Key, Local, Part, Sealed, Sealing, Store, StoreName, Vault, Write, key_of, starts,
};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{cell::RefCell, path::Path};
use zeroize::Zeroizing;

type Records = TableDefinition<'static, &'static [u8], &'static [u8]>;
const FILE: &str = "device.redb";
const KEY: &str = "device.key";

pub(super) struct Files {
    db: Database,
    dir: Storage,
    key: RefCell<Option<Zeroizing<[u8; 32]>>>,
}

fn failed(_: impl std::fmt::Display) -> Local {
    Local::new("could not open or save the encryption device")
}

fn table(store: StoreName) -> Records {
    Records::new(store.name())
}

fn encoded(key: &Key) -> Result<Vec<u8>, Local> {
    serde_json::to_vec(key).map_err(failed)
}

fn matching(
    rows: &impl ReadableTable<&'static [u8], &'static [u8]>,
    prefix: Option<&[Part]>,
) -> Result<Vec<Key>, Local> {
    let mut keys = Vec::new();
    for record in rows.iter().map_err(failed)? {
        let (bytes, _) = record.map_err(failed)?;
        let key = serde_json::from_slice(bytes.value()).map_err(failed)?;
        if starts(&key, prefix) {
            keys.push(key);
        }
    }
    keys.sort();
    Ok(keys)
}

impl Files {
    #[cfg(test)]
    pub(super) fn open(root: &Path, origin: &str, username: &str) -> Result<Self, Local> {
        Self::open_with_vault(root, origin, username, None)
    }

    pub(super) fn open_with_vault(
        root: &Path,
        origin: &str,
        username: &str,
        vault: crate::storage::Protection,
    ) -> Result<Self, Local> {
        Self::profile(root, origin, username, vault, true)
    }

    /// A phrase restore may resume an enrollment but must never provision one.
    pub(super) fn resume_with_vault(
        root: &Path,
        origin: &str,
        username: &str,
        vault: crate::storage::Protection,
    ) -> Result<Self, Local> {
        Self::profile(root, origin, username, vault, false)
    }

    fn profile(
        root: &Path,
        origin: &str,
        username: &str,
        vault: crate::storage::Protection,
        create: bool,
    ) -> Result<Self, Local> {
        let instance = Storage::open(root, origin).map_err(failed)?;
        let dir = Storage::open(&instance.0, username).map_err(failed)?;
        let path = dir.0.join(FILE);
        let new = !path.try_exists().map_err(failed)?;
        if !create
            && (new
                || !std::fs::symlink_metadata(dir.0.join(KEY))
                    .map_err(failed)?
                    .is_file())
        {
            return Err(failed("missing device"));
        }
        if !new && !std::fs::symlink_metadata(&path).map_err(failed)?.is_file() {
            return Err(failed("file"));
        }
        let db = if new {
            Database::create(&path)
        } else {
            Database::open(&path)
        }
        .map_err(failed)?;
        if !create {
            let tx = db.begin_read().map_err(failed)?;
            let rows = tx.open_table(table(StoreName::Meta)).map_err(failed)?;
            let device = encoded(&Key::text(rchat_e2ee::device::records::meta::DEVICE))?;
            if rows.get(device.as_slice()).map_err(failed)?.is_none() {
                return Err(failed("missing enrollment"));
            }
        }
        let dir = dir.protected(vault, &[(KEY, 32)]).map_err(failed)?;
        let mut empty = create;
        if create {
            let tx = db.begin_write().map_err(failed)?;
            for name in StoreName::ALL {
                let rows = tx.open_table(table(name)).map_err(failed)?;
                empty &= rows.iter().map_err(failed)?.next().is_none();
            }
            tx.commit().map_err(failed)?;
        }
        let files = Self {
            db,
            dir,
            key: RefCell::default(),
        };
        files.load_key(empty)?;
        Ok(files)
    }

    fn load_key(&self, create: bool) -> Result<(), Local> {
        let mut key = Zeroizing::new([0u8; 32]);
        if create && !self.dir.0.join(KEY).try_exists().map_err(failed)? {
            random::fill(&mut *key).map_err(failed)?;
            self.dir.write_secret(KEY, &*key).map_err(failed)?;
        }
        let bytes = Zeroizing::new(
            self.dir
                .read_secret(KEY, 32)
                .map_err(failed)?
                .ok_or_else(|| failed("missing"))?,
        );
        if bytes.len() != key.len() {
            return Err(failed("invalid"));
        }
        key.copy_from_slice(&bytes);
        *self.key.borrow_mut() = Some(key);
        Ok(())
    }

    fn with_key<T>(&self, which: Sealing, f: impl FnOnce(&[u8; 32]) -> T) -> Result<T, Local> {
        if which != Sealing::Own {
            return Err(failed("not a shared profile"));
        }
        let key = self.key.borrow();
        Ok(f(key.as_deref().ok_or_else(|| failed("locked"))?))
    }
}

impl Vault for Files {
    async fn ready(&self) -> Result<(), Local> {
        if self.key.borrow().is_none() {
            self.load_key(true)?;
        }
        Ok(())
    }

    async fn shared(&self, _: &[u8]) -> Result<Sealing, Local> {
        Err(Local::new(
            "shared-computer sessions cannot use a private client device",
        ))
    }

    async fn seal(
        &self,
        key: Sealing,
        iv: &[u8; 12],
        aad: &[u8],
        plain: &[u8],
    ) -> Result<Vec<u8>, Local> {
        self.with_key(key, |k| aead::seal(Aead::Aes256Gcm, k, iv, aad, plain))?
            .map_err(failed)
    }

    async fn open(
        &self,
        key: Sealing,
        aad: &[u8],
        sealed: &Sealed,
    ) -> Result<Option<Vec<u8>>, Local> {
        self.with_key(key, |k| {
            aead::open(Aead::Aes256Gcm, k, &sealed.iv, aad, &sealed.ct).ok()
        })
    }
}

impl Store for Files {
    type Value = Value;

    fn value<T: Serialize>(&self, record: &T) -> Result<Value, Local> {
        serde_json::to_value(record).map_err(failed)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        store: StoreName,
        key: &Key,
    ) -> Result<Option<T>, Local> {
        let tx = self.db.begin_read().map_err(failed)?;
        let rows = tx.open_table(table(store)).map_err(failed)?;
        let value = rows.get(encoded(key)?.as_slice()).map_err(failed)?;
        Ok(value.and_then(|bytes| serde_json::from_slice(bytes.value()).ok()))
    }

    async fn all<T: DeserializeOwned>(
        &self,
        store: StoreName,
        prefix: Option<&[Part]>,
    ) -> Result<Vec<T>, Local> {
        let tx = self.db.begin_read().map_err(failed)?;
        let rows = tx.open_table(table(store)).map_err(failed)?;
        let mut records = vec![];
        for key in matching(&rows, prefix)? {
            if let Some(row) = rows.get(encoded(&key)?.as_slice()).map_err(failed)?
                && let Ok(record) = serde_json::from_slice(row.value())
            {
                records.push(record);
            }
        }
        Ok(records)
    }

    async fn keys(&self, store: StoreName, prefix: Option<&[Part]>) -> Result<Vec<Key>, Local> {
        let tx = self.db.begin_read().map_err(failed)?;
        matching(&tx.open_table(table(store)).map_err(failed)?, prefix)
    }

    async fn write(&self, changes: Vec<Write<Value>>) -> Result<(), Local> {
        let tx = self.db.begin_write().map_err(failed)?;
        for change in changes {
            match change {
                Write::Put { store, key, value } => {
                    let key = match key {
                        Some(k) => k,
                        None => key_of(store, &value)?,
                    };
                    tx.open_table(table(store))
                        .map_err(failed)?
                        .insert(
                            encoded(&key)?.as_slice(),
                            serde_json::to_vec(&value).map_err(failed)?.as_slice(),
                        )
                        .map_err(failed)?;
                }
                Write::Delete { store, key } => {
                    tx.open_table(table(store))
                        .map_err(failed)?
                        .remove(encoded(&key)?.as_slice())
                        .map_err(failed)?;
                }
                Write::Clear { store } => {
                    tx.open_table(table(store))
                        .map_err(failed)?
                        .retain(|_, _| false)
                        .map_err(failed)?;
                }
                Write::DeletePrefix { store, prefix } => {
                    let mut rows = tx.open_table(table(store)).map_err(failed)?;
                    for key in matching(&rows, Some(&prefix))? {
                        rows.remove(encoded(&key)?.as_slice()).map_err(failed)?;
                    }
                }
            }
        }
        tx.commit().map_err(failed)
    }

    async fn wipe(&self) -> Result<(), Local> {
        self.write(
            StoreName::ALL
                .into_iter()
                .map(|store| Write::Clear { store })
                .collect(),
        )
        .await?;
        self.key.borrow_mut().take();
        match std::fs::remove_file(self.dir.0.join(KEY)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(failed(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn resuming_a_cleared_slot_never_makes_a_database_or_replacement_key() {
        let root = tempfile::tempdir().unwrap();
        let origin = "https://chat.example";
        let resume = || Files::resume_with_vault(root.path(), origin, "kim", None);
        let instance = Storage::open(root.path(), origin).unwrap();
        let dir = Storage::open(&instance.0, "kim").unwrap();
        assert!(resume().is_err());
        assert!(!dir.0.join(FILE).exists() && !dir.0.join(KEY).exists());
        drop(Files::open(root.path(), origin, "kim").unwrap());
        assert!(resume().is_err());
        let files = Files::open(root.path(), origin, "kim").unwrap();
        files
            .write(vec![Write::Put {
                store: StoreName::Meta,
                key: Some(Key::text("device")),
                value: json!({}),
            }])
            .await
            .unwrap();
        drop(files);
        drop(resume().unwrap());
        std::fs::remove_file(dir.0.join(KEY)).unwrap();
        assert!(resume().is_err());
        assert!(!dir.0.join(KEY).exists());
    }

    #[tokio::test]
    async fn transactions_survive_reopen_and_wiping_destroys_the_key() {
        let root = tempfile::tempdir().unwrap();
        let open = || Files::open(root.path(), "https://chat.example", "kim");
        let files = open().unwrap();
        assert!(open().is_err());
        let put = |gid, epoch| Write::Put {
            store: StoreName::Exports,
            key: None,
            value: json!({"gid":gid, "epoch":epoch}),
        };
        files
            .write(vec![put("g", 10), put("g", 2), put("h", 1)])
            .await
            .unwrap();
        assert!(
            files
                .write(vec![
                    put("g", 3),
                    Write::Put {
                        store: StoreName::Groups,
                        key: None,
                        value: Value::Null
                    }
                ])
                .await
                .is_err()
        );
        let iv = [2; 12];
        let sealed = Sealed {
            iv: iv.to_vec(),
            ct: files
                .seal(Sealing::Own, &iv, b"bound", b"private")
                .await
                .unwrap(),
        };
        drop(files);
        let files = open().unwrap();
        let prefix = vec![Part::Text("g".into())];
        let rows: Vec<Value> = files.all(StoreName::Exports, Some(&prefix)).await.unwrap();
        assert_eq!(
            rows.iter()
                .map(|v| v["epoch"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [2, 10]
        );
        assert_eq!(
            files
                .open(Sealing::Own, b"bound", &sealed)
                .await
                .unwrap()
                .unwrap(),
            b"private"
        );
        files
            .write(vec![Write::DeletePrefix {
                store: StoreName::Exports,
                prefix,
            }])
            .await
            .unwrap();
        assert_eq!(files.keys(StoreName::Exports, None).await.unwrap().len(), 1);
        files.wipe().await.unwrap();
        files.ready().await.unwrap();
        assert_eq!(
            files.open(Sealing::Own, b"bound", &sealed).await.unwrap(),
            None
        );
        assert!(
            files
                .keys(StoreName::Exports, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn an_existing_device_requires_its_original_key_file() {
        let root = tempfile::tempdir().unwrap();
        let open = || Files::open(root.path(), "https://chat.example", "kim");
        let files = open().unwrap();
        files
            .write(vec![Write::Put {
                store: StoreName::Meta,
                key: Some(Key::text("device")),
                value: json!({}),
            }])
            .await
            .unwrap();
        let key = files.dir.0.join(KEY);
        drop(files);
        std::fs::remove_file(&key).unwrap();
        assert!(open().is_err());
        assert!(!key.exists());
    }
}
