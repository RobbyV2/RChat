//! Whether authenticator codes may be turned on: only once every copy of the site enforces them,
//! since an older copy would sign an account with codes in with its password alone. Once open it
//! stays open (`READY_SETTING`), and a build below the stored level refuses to start.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use super::{IDENTITY_LEVEL, READY_SETTING};
use crate::api::ApiError;
use crate::db::{Db, is_sqlite, pool_key};
use crate::state::AppState;

/// How long a copy on a shared bus listens before it trusts what it heard of the others.
pub(crate) const LISTEN_SECS: i64 = 120;

/// When this process first asked, per database.
static FIRST_ASKED: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Default::default);

pub(crate) const UPDATING: &str = "Not available while this site updates";

async fn latched(db: &Db) -> sqlx::Result<bool> {
    let level: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = $1")
        .bind(READY_SETTING)
        .fetch_optional(db)
        .await?;
    Ok(level
        .and_then(|v| v.parse::<i64>().ok())
        .is_some_and(|v| v >= 1))
}

async fn latch(db: &Db) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(READY_SETTING)
        .bind(IDENTITY_LEVEL.to_string())
        .execute(db)
        .await?;
    Ok(())
}

/// Whether every copy enforces authenticator codes, latching the answer once it is yes.
pub(crate) async fn open(state: &AppState) -> sqlx::Result<bool> {
    let db = &state.db;
    if latched(db).await? {
        return Ok(true);
    }
    let now = state.clock.unix();
    let ready = match (is_sqlite(db), state.hub.is_replicated()) {
        (true, _) => true,
        (false, true) => {
            let first = *FIRST_ASKED
                .lock()
                .map_err(|_| sqlx::Error::PoolClosed)?
                .entry(pool_key(db))
                .or_insert(now);
            now - first >= LISTEN_SECS
                && state.hub.other_copies().iter().all(|note| {
                    note.as_ref()
                        .is_some_and(|note| note.identity >= IDENTITY_LEVEL)
                })
        }
        (false, false) => crate::api::seal::copies(state).await? == Some(true),
    };
    if ready {
        latch(db).await?;
    }
    Ok(ready)
}

/// `open`, as the refusal of a change that needs it.
pub(crate) async fn require(state: &AppState) -> Result<(), ApiError> {
    match open(state).await? {
        true => Ok(()),
        false => Err(ApiError::unavailable_by(UPDATING, READY_SETTING)),
    }
}
