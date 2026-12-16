//! The keys that seal trust strings: the rows `trust_key_<n>` of the `settings` table, which
//! every copy shares. `GET /api/v1/settings` never reads them.

use std::collections::BTreeSet;

use rchat_pow::service::Keys;
use sqlx::Row;
use zeroize::Zeroizing;

use crate::db::Db;

type Stored = Vec<(String, Zeroizing<String>)>;

async fn rows<'e, E>(ex: E) -> sqlx::Result<Stored>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT key, value FROM settings WHERE key LIKE 'trust!_key!_%' ESCAPE '!'")
        .fetch_all(ex)
        .await?
        .iter()
        .map(|row| Ok((row.try_get(0)?, Zeroizing::new(row.try_get(1)?))))
        .collect()
}

fn keys(stored: &Stored, now: u64) -> anyhow::Result<Keys> {
    Keys::from_rows(
        stored
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
        now,
    )
    .map_err(|_| anyhow::anyhow!("the stored trust keys can't be read"))
}

async fn keep<'e, E>(ex: E, name: &str, value: &str) -> sqlx::Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(name)
        .bind(value)
        .execute(ex)
        .await
        .map(|_| ())
}

/// The stored keys as of `now`. An instance without one gets its first key, which seals at
/// once; copies that start together keep the one that was stored first.
pub async fn load(db: &Db, now: u64) -> anyhow::Result<Keys> {
    let mut stored = rows(db).await?;
    if stored.is_empty() {
        let first = Keys::first(now).map_err(|_| anyhow::anyhow!("no trust key could be made"))?;
        for (name, value) in first.storage_rows() {
            keep(db, &name, &value).await?;
        }
        stored = rows(db).await?;
    }
    keys(&stored, now)
}

/// What `turn` does to the stored keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// A new key once the newest is `days` old, and the rows older than `days + 31` days go.
    Due { days: u32 },
    /// A new key that seals at once, and every older row goes.
    EndAll,
}

/// Rotates the stored keys as of `now`. Whether a row changed: none does on an instance that
/// has no key yet. Copies that turn together store one new key: the row that was written first
/// stays.
pub async fn turn(db: &Db, now: u64, turn: Turn) -> anyhow::Result<bool> {
    let mut tx = crate::db::begin_write(db).await?;
    let stored = rows(&mut *tx).await?;
    if stored.is_empty() {
        return Ok(false);
    }
    let mut ring = keys(&stored, now)?;
    let (days, end_all) = match turn {
        Turn::Due { days } => (days, false),
        Turn::EndAll => (rchat_settings::items::POW_KEY_DAYS.default() as u32, true),
    };
    let changed = ring
        .rotate(now, days, end_all)
        .map_err(|_| anyhow::anyhow!("the trust keys could not be rotated"))?;
    if !changed {
        return Ok(false);
    }
    let before: BTreeSet<&str> = stored.iter().map(|(name, _)| name.as_str()).collect();
    let after: Stored = ring.storage_rows().collect();
    for (name, value) in &after {
        if !before.contains(name.as_str()) {
            keep(&mut *tx, name, value).await?;
        }
    }
    for name in before {
        if !after.iter().any(|(kept, _)| kept == name) {
            sqlx::query("DELETE FROM settings WHERE key = $1")
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// The hourly rotation: a new key once the newest is `POW_KEY_DAYS` old.
pub(crate) async fn rotate_due(job: crate::run::Jobs<'_>) -> anyhow::Result<bool> {
    let state = job.state();
    let now = u64::try_from(state.clock.unix()).unwrap_or(0);
    let days = state.limits.pow_key_days;
    turn(&state.db, now, Turn::Due { days }).await
}

#[cfg(test)]
mod tests;
