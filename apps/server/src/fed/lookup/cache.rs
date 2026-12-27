//! Expiring, host-scoped answers. The caller checks authorization before a read.
//! An image is usable only through the hash on an authorized card.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};

use axum::{http::header, response::IntoResponse};
use rchat_fed::{blobs, limits::BLOB_MAX};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::*;
use crate::limits::{bucket::Policy, shared::Rate};

pub(in crate::fed) async fn spend(
    state: &AppState,
    key: &str,
    limit: u32,
    seconds: u64,
) -> Result<(), Duration> {
    static RATE: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_lookup", 100_000));
    let window = Duration::from_secs(seconds);
    RATE.take(state, key, Policy::Window { limit, window }, 1.0)
        .await
}

/// Serialize fills for a single key. No global lock is held across I/O and a
/// cancelled request leaves no live entry. Waiters recheck the database.
pub(super) async fn lock(db: &Db, host: &str, kind: &str, key: &str) -> OwnedMutexGuard<()> {
    type Flights = HashMap<(String, String, String, String), Weak<AsyncMutex<()>>>;
    static FLIGHTS: LazyLock<Mutex<Flights>> = LazyLock::new(Default::default);
    let lock = {
        let mut flights = FLIGHTS.lock().unwrap_or_else(|e| e.into_inner());
        flights.retain(|_, weak| weak.strong_count() > 0);
        let k = (
            db::pool_key(db),
            host.to_owned(),
            kind.to_owned(),
            key.to_owned(),
        );
        match flights.get(&k).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(AsyncMutex::new(()));
                flights.insert(k, Arc::downgrade(&lock));
                lock
            }
        }
    };
    lock.lock_owned().await
}

pub(super) async fn read(
    state: &AppState,
    host: &str,
    kind: &str,
    key: &str,
) -> sqlx::Result<Option<Vec<u8>>> {
    sqlx::query_scalar(
        "SELECT value FROM fed_cache WHERE host=$1 AND kind=$2 AND key=$3 AND expires_at>$4",
    )
    .bind(host)
    .bind(kind)
    .bind(key)
    .bind(state.clock.unix())
    .fetch_optional(&state.db)
    .await
}

pub(super) async fn store(
    state: &AppState,
    host: &str,
    kind: &str,
    key: &str,
    bytes: &[u8],
    ttl: i64,
) -> sqlx::Result<()> {
    let now = state.clock.unix();
    sqlx::query(
        "INSERT INTO fed_cache(host,kind,key,value,fetched_at,expires_at) VALUES($1,$2,$3,$4,$5,$6)
         ON CONFLICT(host,kind,key) DO UPDATE SET value=excluded.value,fetched_at=excluded.fetched_at,expires_at=excluded.expires_at"
    )
    .bind(host).bind(kind).bind(key).bind(bytes).bind(now).bind(now+ttl)
    .execute(&state.db).await?;
    Ok(())
}

/// Use the stored 128px still, through the same at-rest decryption as local
/// avatars. A missing picture never prevents returning the rest of the card.
pub(super) async fn picture(db: &Db, id: Option<&str>) -> Result<Option<Vec<u8>>, ApiError> {
    let Some(id) = id else { return Ok(None) };
    if !Settings::cached(db).await.profile_pictures {
        return Ok(None);
    }
    Ok(api::avatars::stored::file(db, id, 1)
        .await?
        .map(|(_, data)| data)
        .filter(|bytes| bytes.len() <= BLOB_MAX && blobs::sniff(bytes).is_some()))
}

pub(in crate::fed) async fn picture_hash(db: &Db, id: Option<&str>) -> Result<Vec<u8>, ApiError> {
    Ok(picture(db, id)
        .await?
        .map(|data| Sha256::digest(data).to_vec())
        .unwrap_or_default())
}

pub(super) async fn blob(
    state: &AppState,
    host: &str,
    hash: &str,
) -> sqlx::Result<Option<Vec<u8>>> {
    let now = state.clock.unix();
    sqlx::query_scalar(
        "UPDATE fed_blobs SET used_at=$3 WHERE sha256=$1 AND host=$2 AND fetched_at>$4 RETURNING data"
    )
    .bind(hash).bind(host).bind(now).bind(now-7*86400)
    .fetch_optional(&state.db).await
}

pub(super) async fn serve(
    state: &AppState,
    host: &str,
    hash: &str,
    data: Vec<u8>,
    save: bool,
) -> Result<Response, ApiError> {
    let mime = blobs::accept_blob(hash, &data).map_err(|_| not_found())?;
    if save && state.limits.fed_blobs_mib > 0 {
        sqlx::query(
            "INSERT INTO fed_blobs(sha256,host,mime,size,data,fetched_at,used_at) VALUES($1,$2,$3,$4,$5,$6,$6)
             ON CONFLICT(sha256) DO UPDATE SET host=excluded.host,mime=excluded.mime,size=excluded.size,
             data=excluded.data,fetched_at=excluded.fetched_at,used_at=excluded.used_at"
        )
        .bind(hash).bind(host).bind(mime).bind(data.len() as i64).bind(&data)
        .bind(state.clock.unix()).execute(&state.db).await?;
    }
    Ok(([(header::CONTENT_TYPE, mime)], blobs::SERVE_HEADERS, data).into_response())
}
