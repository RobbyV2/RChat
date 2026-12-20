//! The bridge's durable member identity. Initialize in a private sibling
//! directory and publish only a fully validated store. Never replace a broken
//! identity with a fresh one: the rooms admitted the original signing keys.
use crate::{IdentityStorage, blocking, local, vault::sync_parent};
use rchat_p2p::{
    host::Local,
    proto::{
        bytes::{b64u, bytes_of, from_b64u},
        keys::{self, KeyPair},
        rng::{Rng, SystemRng},
    },
    store::{Key, Record, Scan, Store, Table, Write, sealed},
    transfer::account,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::{Zeroize, Zeroizing};

pub struct Member {
    storage: IdentityStorage,
    pub ik: KeyPair,
    pub dk: KeyPair,
    pub peer: String,
    pub hello: Value,
}

impl Drop for Member {
    fn drop(&mut self) {
        self.ik.sk.zeroize();
        self.dk.sk.zeroize();
    }
}

pub(super) fn invalid() -> Local {
    Local::new("invalid bridge identity store")
}

fn create() -> Result<Value, Local> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(local)?
        .as_millis() as i64;
    let mut ik = KeyPair::from_seed(SystemRng.bytes());
    let mut dk = KeyPair::from_seed(SystemRng.bytes());
    let pair = |key: &KeyPair| json!({"sk":{"$b":b64u(&key.sk)},"pk":{"$b":b64u(&key.pk)}});
    let cert = keys::sign_cert(&ik, &dk.pk, now, "Bridge").ok_or_else(invalid)?;
    let profile = keys::sign_profile(&ik, "Widget bridge", now, None).ok_or_else(invalid)?;
    let row = json!({"id":"me","ik":pair(&ik),"dk":pair(&dk),"created":now,"cert":cert,
        "certs":[cert],"revocations":[],"profile":profile,"succession":null,"suffix":0,"moved":null});
    ik.sk.zeroize();
    dk.sk.zeroize();
    Ok(row)
}

fn field(table: Table) -> Result<&'static str, Local> {
    match table.path() {
        [name] => Ok(name),
        [] if table == Table::Meta => Ok("key"),
        _ => Err(invalid()),
    }
}

pub(super) async fn write(
    storage: &IdentityStorage,
    table: Table,
    key: &str,
    row: &Value,
) -> Result<Write, Local> {
    let field = field(table)?;
    if table != Table::Meta && row[field] != key {
        return Err(invalid());
    }
    let bytes = serde_json::to_vec(row).map_err(local)?;
    let data = sealed::seal(&storage.vault, &SystemRng, table.name(), key, "", bytes).await?;
    let outer = json!({(field):key,"sealed":b64u(&data)});
    Record::new(table, Key::text(key), outer).map(Write::Put)
}

async fn read(storage: &IdentityStorage, row: &Record) -> Result<Value, Local> {
    let table = row.table();
    let key = row.value()[field(table)?].as_str().ok_or_else(invalid)?;
    if row.key() != &Key::text(key) {
        return Err(invalid());
    }
    let bytes = row.value()["sealed"]
        .as_str()
        .and_then(from_b64u)
        .ok_or_else(invalid)?;
    let plain = Zeroizing::new(
        sealed::open(&storage.vault, table.name(), key, "", &bytes)
            .await?
            .ok_or_else(invalid)?,
    );
    serde_json::from_slice(&plain).map_err(|_| invalid())
}

async fn initialize(base: &Path, dir: &Path) -> Result<(), Local> {
    let temp = tempfile::Builder::new()
        .prefix(".bridge-")
        .tempdir_in(base)
        .map_err(local)?;
    let fresh = temp.path().join("member");
    let storage = IdentityStorage::create(&fresh).await?;
    let source = base.join("db").join(super::legacy::FILENAME);
    if source.try_exists().map_err(local)? {
        super::legacy::import(&storage, &source).await?;
    } else {
        if base.join("device.json").try_exists().map_err(local)? {
            return Err(Local::new("bridge database is missing"));
        }
        let row = create()?;
        storage
            .store
            .write(vec![write(&storage, Table::Identity, "me", &row).await?])
            .await?;
    }
    drop(Member::from_storage(storage).await?);
    fs::rename(&fresh, dir).map_err(local)?;
    sync_parent(dir)
}

impl Member {
    /// The old SQLite directory remains available for rollback. Once the new
    /// store exists it is authoritative, even if the previous files change.
    pub async fn open(base: impl AsRef<Path>) -> Result<Self, Local> {
        let base = base.as_ref().to_owned();
        let dir = base.join("member");
        if !dir.try_exists().map_err(local)? {
            let path = base.clone();
            blocking(move || {
                let mut create = fs::DirBuilder::new();
                create.recursive(true);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut create, 0o700);
                create.create(path).map_err(local)
            })
            .await?;
            initialize(&base, &dir).await?;
        }
        Self::from_storage(IdentityStorage::open(dir).await?).await
    }

    async fn from_storage(storage: IdentityStorage) -> Result<Self, Local> {
        let record = storage
            .store
            .read((Table::Identity, Key::text("me")))
            .await?
            .ok_or_else(invalid)?;
        let mut row = read(&storage, &record).await?;
        if !account::tagged_valid(&row) || !row["moving"].is_null() {
            return Err(invalid());
        }
        let key = |value: &mut Value| -> Result<KeyPair, Local> {
            let Value::String(mut encoded) = value["sk"]["$b"].take() else {
                return Err(invalid());
            };
            let seed = bytes_of(&encoded);
            encoded.zeroize();
            Ok(KeyPair::from_seed(seed.ok_or_else(invalid)?))
        };
        let ik = key(&mut row["ik"])?;
        let dk = key(&mut row["dk"])?;
        let suffix = row["suffix"]
            .as_u64()
            .filter(|&n| n <= u64::from(keys::SUFFIX_MAX))
            .ok_or_else(invalid)?;
        let peer = keys::with_suffix(&keys::peer_id(&dk.pk), suffix as u32);
        let hello = json!({"profile":row["profile"],"cert":row["cert"],"certs":row["certs"],"revs":row["revocations"]});
        Ok(Self {
            storage,
            ik,
            dk,
            peer,
            hello,
        })
    }

    pub async fn get(&self, table: Table, key: &str) -> Result<Option<Value>, Local> {
        let Some(row) = self.storage.store.read((table, Key::text(key))).await? else {
            return Ok(None);
        };
        read(&self.storage, &row).await.map(Some)
    }

    #[cfg(test)]
    pub async fn all(&self, table: Table) -> Result<Vec<Value>, Local> {
        let mut values = vec![];
        for row in self.storage.store.scan(Scan::all(table)).await? {
            values.push(read(&self.storage, &row).await?);
        }
        Ok(values)
    }

    pub async fn save(&self, rows: &[(Table, &str, &Value)]) -> Result<(), Local> {
        let mut changes = Vec::with_capacity(rows.len());
        for &(table, key, value) in rows {
            if table == Table::Identity {
                return Err(invalid());
            }
            changes.push(write(&self.storage, table, key, value).await?);
        }
        self.storage.store.write(changes).await
    }
}

// Numbered rows make replay independent of event timestamps and peer clocks.
// Keep the signing watermark across an explicit leave to prevent signing twice
// at the same sequence if the room is published again later.
pub(super) fn event_key(room: &str, seq: usize) -> String {
    format!("bridge_event\n{room}\n{seq:016x}")
}

impl Member {
    fn hint_rows(room: &str) -> Scan {
        use std::ops::Bound::Included;
        let mut scan = Scan::all(Table::Meta);
        scan.range = (
            Included(Key::text(&format!("summ\n{room}\n"))),
            Included(Key::text(&format!("summ\n{room}\n\u{ffff}"))),
        );
        scan
    }

    pub(super) async fn hints(&self, room: &str) -> Result<Vec<Value>, Local> {
        let mut hints = vec![];
        for row in self.storage.store.scan(Self::hint_rows(room)).await? {
            hints.push(read(&self.storage, &row).await?);
        }
        Ok(hints)
    }

    pub(super) async fn events(&self, room: &str) -> Result<Vec<Value>, Local> {
        use std::ops::Bound::Included;
        let mut scan = Scan::all(Table::Meta);
        scan.range = (
            Included(Key::text(&event_key(room, 0))),
            Included(Key::text(&event_key(room, usize::MAX))),
        );
        let mut events = vec![];
        for row in self.storage.store.scan(scan).await? {
            if row.key() != &Key::text(&event_key(room, events.len())) {
                return Err(invalid());
            }
            events.push(read(&self.storage, &row).await?);
        }
        Ok(events)
    }

    pub async fn forget(&self, room: &str, count: usize, kept: &Value) -> Result<(), Local> {
        let mut writes: Vec<_> = (0..count)
            .map(|seq| Write::Delete((Table::Meta, Key::text(&event_key(room, seq)))))
            .collect();
        for row in self.storage.store.scan(Self::hint_rows(room)).await? {
            writes.push(Write::Delete((Table::Meta, row.key().clone())));
        }
        writes.push(Write::Delete((Table::Rooms, Key::text(room))));
        writes.push(write(&self.storage, Table::Meta, "bridge_rooms", kept).await?);
        self.storage.store.write(writes).await
    }
}
