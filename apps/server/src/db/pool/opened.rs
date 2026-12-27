//! State for one opening of a database. SQLx clones share their connection options.
//! The weak reference reserves the identity until removal without keeping the URL alive.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock, Weak};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use sqlx::any::AnyConnectOptions;
use zeroize::Zeroizing;

use super::{ConfigStart, Db, DbOptions, LightCommits, Limits, Ring};

type Id = usize;

fn id(db: &Db) -> Id {
    Arc::as_ptr(&db.connect_options()).addr()
}

struct Entry {
    options: Weak<AnyConnectOptions>,
    state: Arc<Opened>,
}

static ACTIVE: LazyLock<RwLock<HashMap<Id, Entry>>> = LazyLock::new(Default::default);

pub(super) struct Opened {
    primary: Id,
    key: String,
    pub(super) ring: Arc<Ring>,
    pub(super) limits: Limits,
    pub(super) light: LightCommits,
    started: Mutex<ConfigStart>,
    pub(super) config_file: Arc<crate::api::config_file::Runtime>,
    pepper: Mutex<Option<Zeroizing<Vec<u8>>>>,
    fts: AtomicBool,
    pair: Option<(Db, Db)>,
}

impl Opened {
    pub(super) fn get(db: &Db) -> Option<Arc<Self>> {
        ACTIVE
            .read()
            .unwrap()
            .get(&id(db))
            .map(|entry| entry.state.clone())
    }

    pub(super) fn register(
        writer: &Db,
        reader: Option<Db>,
        opts: &DbOptions,
        started: ConfigStart,
        fts: bool,
    ) -> Pending {
        let state = Arc::new(Self {
            primary: id(writer),
            key: cache_key(writer),
            ring: opts.ring.clone().unwrap_or_default(),
            limits: opts.limits.clone(),
            light: opts.light_commits,
            config_file: Arc::new(crate::api::config_file::Runtime::new(opts, &started.access)),
            started: Mutex::new(started),
            pepper: Mutex::new(None),
            fts: AtomicBool::new(fts),
            pair: reader.map(|read| (writer.clone(), read)),
        });
        let mut all = ACTIVE.write().unwrap();
        all.retain(|_, entry| entry.options.strong_count() > 0);
        state.attach(&mut all, writer);
        if let Some((_, read)) = &state.pair {
            state.attach(&mut all, read);
        }
        Pending(Some(state))
    }

    fn attach(self: &Arc<Self>, all: &mut HashMap<Id, Entry>, db: &Db) {
        let options = Arc::downgrade(&db.connect_options());
        all.insert(
            id(db),
            Entry {
                options,
                state: self.clone(),
            },
        );
    }

    fn detach(self: &Arc<Self>) {
        ACTIVE
            .write()
            .unwrap()
            .retain(|_, entry| !Arc::ptr_eq(&entry.state, self));
    }

    pub(super) fn take_start(&self) -> ConfigStart {
        std::mem::take(&mut *self.started.lock().unwrap())
    }

    pub(super) fn read(&self) -> Option<Db> {
        self.pair.as_ref().map(|(_, read)| read.clone())
    }

    pub(super) fn write(&self) -> Option<Db> {
        self.pair.as_ref().map(|(write, _)| write.clone())
    }
}

/// A failed or cancelled secret read cannot publish a half-open database.
pub(super) struct Pending(Option<Arc<Opened>>);

impl Pending {
    pub(super) fn finish(mut self) {
        self.0 = None;
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(state) = &self.0 {
            state.detach();
        }
    }
}

/// Physical replicas use the primary's secrets and limits only for their own lifetime.
pub(in crate::db) struct ReplicaBinding(Id);

impl ReplicaBinding {
    pub(in crate::db) fn attach(primary: &Db, replica: &Db) -> anyhow::Result<Self> {
        let mut all = ACTIVE.write().unwrap();
        let Some(state) = all.get(&id(primary)).map(|entry| entry.state.clone()) else {
            anyhow::bail!("Read replicas require an open primary database");
        };
        state.attach(&mut all, replica);
        Ok(Self(id(replica)))
    }
}

impl Drop for ReplicaBinding {
    fn drop(&mut self) {
        ACTIVE.write().unwrap().remove(&self.0);
    }
}

pub async fn close(db: &Db) {
    if let Some(state) = Opened::get(db) {
        let pool = id(db);
        if pool != state.primary
            && !state
                .pair
                .as_ref()
                .is_some_and(|(_, read)| id(read) == pool)
        {
            // Closing a replica leaves its primary and the other replicas available.
            ACTIVE.write().unwrap().remove(&pool);
            db.close().await;
            return;
        }
        state.detach();
        if let Some((writer, reader)) = &state.pair {
            tokio::join!(reader.close(), writer.close());
            return;
        }
    }
    db.close().await;
}

pub fn has_fts(db: &Db) -> bool {
    Opened::get(db).is_some_and(|state| state.fts.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn set_fts(db: &Db, ready: bool) {
    Opened::get(db)
        .expect("open database")
        .fts
        .store(ready, Ordering::Relaxed);
}

pub(in crate::db) fn cached_pepper(db: &Db) -> Option<Vec<u8>> {
    Opened::get(db)?
        .pepper
        .lock()
        .unwrap()
        .as_ref()
        .map(|bytes| bytes.to_vec())
}

pub(in crate::db) fn cache_pepper(db: &Db, value: Option<Vec<u8>>) {
    if let Some(state) = Opened::get(db) {
        *state.pepper.lock().unwrap() = value.map(Zeroizing::new);
    }
}

/// Reopening a file keeps local rate buckets. Neither the bucket names nor their
/// prefixes contain credentials or a reversible encoding of the connection string.
fn cache_key(db: &Db) -> String {
    static SALT: LazyLock<String> = LazyLock::new(crate::identity::random_id);
    let mut mac = Hmac::<Sha256>::new_from_slice(SALT.as_bytes()).expect("HMAC accepts any key");
    mac.update(db.connect_options().database_url.as_str().as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub(crate) fn pool_key(db: &Db) -> String {
    Opened::get(db).map_or_else(|| cache_key(db), |state| state.key.clone())
}

#[cfg(test)]
static SESSION_LOOKUPS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, u64>>,
> = std::sync::LazyLock::new(Default::default);

/// Counts a session lookup on `db`, for tests that check a request reads its session once.
pub(crate) fn count_session_lookup(_db: &Db) {
    #[cfg(test)]
    if let Ok(mut seen) = SESSION_LOOKUPS.lock() {
        *seen.entry(pool_key(_db)).or_default() += 1;
    }
}

#[cfg(test)]
pub(crate) fn session_lookups(db: &Db) -> u64 {
    SESSION_LOOKUPS
        .lock()
        .ok()
        .and_then(|seen| seen.get(&pool_key(db)).copied())
        .unwrap_or(0)
}
