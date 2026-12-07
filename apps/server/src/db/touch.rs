use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use super::now;
use super::pool::{Db, light, pool_key};

const TOUCH_EVERY: Duration = Duration::from_secs(60);
const TOUCH_MAX: usize = 100_000;

type Touched = HashMap<(String, String, String), Instant>;

static TOUCHED: LazyLock<Mutex<Touched>> = LazyLock::new(Default::default);

fn recently_touched(db: &Db, server: &str, username: &str) -> bool {
    let key = (pool_key(db), server.to_string(), username.to_string());
    let Ok(mut map) = TOUCHED.lock() else {
        return false;
    };
    if map.get(&key).is_some_and(|at| at.elapsed() < TOUCH_EVERY) {
        return true;
    }
    if map.len() >= TOUCH_MAX {
        map.retain(|_, at| at.elapsed() < TOUCH_EVERY);
        if map.len() >= TOUCH_MAX {
            map.clear();
        }
    }
    map.insert(key, Instant::now());
    false
}

/// Forgets what this process noted about `db`, when its server stops: its recent interactions
/// and the grant uses still queued. Another database may open at the same address.
/// Counts one login or recovery attempt on `day` at `t`, in one light transaction committed
/// only when every row of `paced` had no attempt in the last 3 seconds: under each of `paced`,
/// which lock past `paced_max` attempts a day, and under each of `counted`, which have no pace
/// and lock past `counted_max`. Whether it was admitted, and whether a row is locked.
pub(crate) async fn count_attempts(
    db: &Db,
    paced: (&[impl AsRef<str>], i64),
    counted: (&[impl AsRef<str>], i64),
    day: &str,
    t: i64,
) -> sqlx::Result<(bool, bool)> {
    let (paced, paced_max) = paced;
    let (counted, counted_max) = counted;
    let mut tx = db.begin().await?;
    light(db, &mut tx).await?;
    let (mut admitted, mut locked) = (true, false);
    let rows = paced
        .iter()
        .map(|row| (row.as_ref(), true, paced_max))
        .chain(counted.iter().map(|row| (row.as_ref(), false, counted_max)));
    for (row, paces, max) in rows {
        let counted = sqlx::query(
            "INSERT INTO login_attempts(username, day, count, last_at) VALUES($1, $2, 1, $3) ON CONFLICT(username) DO UPDATE SET count = CASE WHEN login_attempts.day = excluded.day THEN login_attempts.count + 1 ELSE 1 END, day = excluded.day, last_at = excluded.last_at WHERE $4 = 0 OR login_attempts.day <> excluded.day OR excluded.last_at - login_attempts.last_at >= 3 RETURNING count",
        )
        .bind(row)
        .bind(day)
        .bind(t)
        .bind(i64::from(paces))
        .fetch_optional(&mut *tx)
        .await?;
        let count: i64 = match &counted {
            Some(r) => sqlx::Row::try_get(r, 0)?,
            None => sqlx::Row::try_get(
                &sqlx::query("SELECT count FROM login_attempts WHERE username = $1")
                    .bind(row)
                    .fetch_one(&mut *tx)
                    .await?,
                0,
            )?,
        };
        admitted &= counted.is_some();
        locked |= count > max;
    }
    match admitted {
        true => tx.commit().await?,
        false => tx.rollback().await?,
    }
    Ok((admitted, locked))
}

/// Moves the read mark of `username` in `scope` to `last_read` unless it is past it already, in
/// a light transaction. The stored mark.
pub(crate) async fn store_read(
    db: &Db,
    username: &str,
    scope: &str,
    last_read: i64,
) -> sqlx::Result<i64> {
    let mut tx = db.begin().await?;
    light(db, &mut tx).await?;
    let stored = sqlx::Row::try_get(
        &sqlx::query(
            "INSERT INTO read_state(username, scope, last_read) VALUES($1, $2, $3) ON CONFLICT(username, scope) DO UPDATE SET last_read = CASE WHEN excluded.last_read > read_state.last_read THEN excluded.last_read ELSE read_state.last_read END RETURNING last_read",
        )
        .bind(username)
        .bind(scope)
        .bind(last_read)
        .fetch_one(&mut *tx)
        .await?,
        0,
    )?;
    tx.commit().await?;
    Ok(stored)
}

/// Moves the read mark of `username` in `scope` back to `last_read` when it is past it. The
/// stored mark, and whether it moved.
pub(crate) async fn store_unread(
    db: &Db,
    username: &str,
    scope: &str,
    last_read: i64,
) -> sqlx::Result<(i64, bool)> {
    let moved = sqlx::query(
        "UPDATE read_state SET last_read = $3 WHERE username = $1 AND scope = $2 AND last_read > $3",
    )
    .bind(username)
    .bind(scope)
    .bind(last_read)
    .execute(db)
    .await?
    .rows_affected()
        > 0;
    let stored: Option<i64> =
        sqlx::query_scalar("SELECT last_read FROM read_state WHERE username = $1 AND scope = $2")
            .bind(username)
            .bind(scope)
            .fetch_optional(db)
            .await?;
    Ok((stored.unwrap_or(0), moved))
}

pub fn forget(db: &Db) {
    let key = pool_key(db);
    if let Ok(mut touched) = TOUCHED.lock() {
        touched.retain(|(pool, _, _), _| *pool != key);
    }
    if let Ok(mut touches) = GRANT_TOUCHES.lock() {
        touches.remove(&key);
    }
    if let Ok(mut touches) = TOKEN_TOUCHES.lock() {
        touches.remove(&key);
    }
}

pub async fn touch_interaction(db: &Db, server: &str, username: &str) -> sqlx::Result<()> {
    if recently_touched(db, server, username) {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    light(db, &mut tx).await?;
    sqlx::query(
        "INSERT INTO interactions(server, username, last_at) VALUES($1, $2, $3) ON CONFLICT(server, username) DO UPDATE SET last_at = excluded.last_at",
    )
    .bind(server)
    .bind(username)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Session uses waiting to be written, per database: the token key and when it was queued.
static TOKEN_TOUCHES: LazyLock<Mutex<HashMap<String, HashMap<String, Instant>>>> =
    LazyLock::new(Default::default);

/// Sessions whose use waits to be written, per database; past it a use is dropped until the
/// next flush.
pub const TOKEN_TOUCHES_MAX: usize = 100_000;

/// Notes a use of the session with the token key `token_key`, written by the next
/// `flush_token_touches`: at most once a minute per session and process.
pub fn queue_token_touch(db: &Db, token_key: &str) {
    let Ok(mut touches) = TOKEN_TOUCHES.lock() else {
        return;
    };
    let queued = touches.entry(pool_key(db)).or_default();
    let now = Instant::now();
    if queued
        .get(token_key)
        .is_some_and(|at| now.duration_since(*at) < TOUCH_EVERY)
    {
        return;
    }
    if queued.len() >= TOKEN_TOUCHES_MAX && !queued.contains_key(token_key) {
        return;
    }
    queued.insert(token_key.to_string(), now);
}

#[cfg(test)]
pub(crate) fn token_touch_queued(db: &Db, token_key: &str) -> bool {
    TOKEN_TOUCHES
        .lock()
        .ok()
        .and_then(|touches| {
            touches
                .get(&pool_key(db))
                .map(|queued| queued.contains_key(token_key))
        })
        .unwrap_or(false)
}

/// Writes the queued session uses as `tokens.last_used_at`. Returns the rows written.
pub async fn flush_token_touches(db: &Db) -> sqlx::Result<u64> {
    let keys: Vec<String> = TOKEN_TOUCHES
        .lock()
        .ok()
        .and_then(|mut touches| touches.remove(&pool_key(db)))
        .map(|queued| queued.into_keys().collect())
        .unwrap_or_default();
    let t = now();
    let mut total = 0;
    for chunk in keys.chunks(100) {
        let sql = format!(
            "UPDATE tokens SET last_used_at = $1 WHERE last_used_at < $1 AND token IN ({})",
            (0..chunk.len())
                .map(|i| format!("${}", i + 2))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(t);
        for key in chunk {
            query = query.bind(key);
        }
        let mut tx = db.begin().await?;
        light(db, &mut tx).await?;
        total += query.execute(&mut *tx).await?.rows_affected();
        tx.commit().await?;
    }
    Ok(total)
}

pub const GRANT_TOUCH_SECS: i64 = 86400;

static GRANT_TOUCHES: LazyLock<Mutex<HashMap<String, HashSet<String>>>> =
    LazyLock::new(Default::default);

pub const GRANT_TOUCHES_MAX: usize = 10_000;

#[cfg(test)]
pub(crate) fn grant_touch_queued(db: &Db, grant: &str) -> bool {
    GRANT_TOUCHES
        .lock()
        .ok()
        .and_then(|touches| touches.get(&pool_key(db)).map(|set| set.contains(grant)))
        .unwrap_or(false)
}

pub fn queue_grant_touches(db: &Db, grants: impl IntoIterator<Item = String>) {
    if let Ok(mut touches) = GRANT_TOUCHES.lock() {
        let queued = touches.entry(pool_key(db)).or_default();
        for grant in grants {
            if queued.len() >= GRANT_TOUCHES_MAX {
                break;
            }
            queued.insert(grant);
        }
    }
}

/// Writes the queued grant uses, skipping grants older than `grant_ttl` seconds.
pub async fn flush_grant_touches(db: &Db, grant_ttl: i64) -> sqlx::Result<u64> {
    let grants: Vec<String> = GRANT_TOUCHES
        .lock()
        .ok()
        .and_then(|mut touches| touches.remove(&pool_key(db)))
        .map(|set| set.into_iter().collect())
        .unwrap_or_default();
    let t = now();
    let cutoff = t - grant_ttl;
    let mut total = 0;
    for (i, chunk) in grants.chunks(100).enumerate() {
        let sql = format!(
            "UPDATE guest_grants SET last_used_at = $1 WHERE last_used_at <= $2 AND (last_used_at >= $3 OR (last_used_at = 0 AND created_at >= $3)) AND \"grant\" IN ({})",
            (0..chunk.len())
                .map(|i| format!("${}", i + 4))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(t)
            .bind(t - GRANT_TOUCH_SECS)
            .bind(cutoff);
        for grant in chunk {
            query = query.bind(grant);
        }
        let written = async {
            let mut tx = db.begin().await?;
            light(db, &mut tx).await?;
            let done = query.execute(&mut *tx).await?;
            tx.commit().await?;
            Ok::<u64, sqlx::Error>(done.rows_affected())
        };
        match written.await {
            Ok(rows) => total += rows,
            Err(e) => {
                queue_grant_touches(db, grants.chunks(100).skip(i).flatten().cloned());
                return Err(e);
            }
        }
    }
    Ok(total)
}
