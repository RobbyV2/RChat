//! The delivery service's groups: their rows and its view of each group's public state.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use rand::Rng;
use rchat_e2ee::ds::View;
use sqlx::{AnyConnection, Row};

use crate::api::ApiError;
use crate::db::{Db, pool_key};

/// Groups whose public state one copy keeps in memory.
pub const VIEWS_MAX: usize = 512;

/// A group as its row says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRow {
    pub id: String,
    pub space_id: String,
    /// `dm`, `everyone` or `viewset`.
    pub audience: String,
    /// `creating`, `live` or `closed`.
    pub state: String,
    pub epoch: i64,
    pub leaves: i64,
    pub guests: i64,
    pub compliance: bool,
    pub request_kind: Option<String>,
    pub request_device: Option<String>,
}

const GROUP_COLS: &str = "id, space_id, audience, state, epoch, leaves, guests, compliance, request_kind, request_device";

fn group_of(r: &sqlx::any::AnyRow) -> sqlx::Result<GroupRow> {
    Ok(GroupRow {
        id: r.try_get(0)?,
        space_id: r.try_get(1)?,
        audience: r.try_get(2)?,
        state: r.try_get(3)?,
        epoch: r.try_get(4)?,
        leaves: r.try_get(5)?,
        guests: r.try_get(6)?,
        compliance: r.try_get::<i64, _>(7)? != 0,
        request_kind: r.try_get(8)?,
        request_device: r.try_get(9)?,
    })
}

pub async fn group_row(db: &Db, gid: &str) -> sqlx::Result<Option<GroupRow>> {
    let sql = format!("SELECT {GROUP_COLS} FROM e2ee_groups WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(gid)
        .fetch_optional(db)
        .await?
        .map(|r| group_of(&r))
        .transpose()
}

/// Reserves a group of `space_id` for `audience` in state `creating`, with a new random id (16
/// bytes as lowercase hex).
pub async fn reserve_group(
    conn: &mut AnyConnection,
    space_id: &str,
    audience: &str,
    viewset_hash: Option<&str>,
    compliance: bool,
    now: i64,
) -> sqlx::Result<String> {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let gid = hex::encode(bytes);
    sqlx::query("INSERT INTO e2ee_groups(id, space_id, audience, viewset_hash, state, compliance, last_epoch_at, created_at) VALUES($1, $2, $3, $4, 'creating', $5, $6, $6)")
        .bind(&gid)
        .bind(space_id)
        .bind(audience)
        .bind(viewset_hash)
        .bind(i64::from(compliance))
        .bind(now)
        .execute(&mut *conn)
        .await?;
    Ok(gid)
}

/// A group's public state at an epoch.
type Held = (i64, Arc<Vec<u8>>);

/// The public state of groups as one copy last read it, by group: its epoch and blob.
#[derive(Default)]
pub struct Views {
    held: Mutex<HashMap<String, Held>>,
}

static VIEWS: LazyLock<Views> = LazyLock::new(Views::default);

fn invalid_state() -> ApiError {
    ApiError::internal("a stored encryption group cannot be read")
}

impl Views {
    /// This copy's views.
    pub fn shared() -> &'static Views {
        &VIEWS
    }

    fn key(db: &Db, gid: &str) -> String {
        format!("{}\n{gid}", pool_key(db))
    }

    /// The group's view at the epoch its row holds, read again when the row is newer than the
    /// copy's.
    pub async fn load(&self, db: &Db, gid: &str) -> Result<(i64, View), ApiError> {
        let key = Views::key(db, gid);
        let epoch: Option<i64> = sqlx::query_scalar(
            "SELECT epoch FROM e2ee_groups WHERE id = $1 AND public_state IS NOT NULL",
        )
        .bind(gid)
        .fetch_optional(db)
        .await?;
        let epoch = epoch.ok_or_else(crate::api::access::not_found)?;
        let held = self
            .held
            .lock()
            .ok()
            .and_then(|m| m.get(&key).cloned())
            .filter(|(at, _)| *at == epoch);
        let blob = match held {
            Some((_, blob)) => blob,
            None => {
                let row = sqlx::query("SELECT epoch, public_state FROM e2ee_groups WHERE id = $1")
                    .bind(gid)
                    .fetch_one(db)
                    .await?;
                let (epoch, blob): (i64, Vec<u8>) = (row.try_get(0)?, row.try_get(1)?);
                let blob = Arc::new(blob);
                self.keep(key, epoch, blob.clone());
                return Ok((epoch, View::load(&blob).map_err(|_| invalid_state())?));
            }
        };
        Ok((epoch, View::load(&blob).map_err(|_| invalid_state())?))
    }

    /// Notes the blob a copy wrote for `epoch`.
    pub fn wrote(&self, db: &Db, gid: &str, epoch: i64, blob: Vec<u8>) {
        self.keep(Views::key(db, gid), epoch, Arc::new(blob));
    }

    fn keep(&self, key: String, epoch: i64, blob: Arc<Vec<u8>>) {
        if let Ok(mut held) = self.held.lock() {
            if held.len() >= VIEWS_MAX && !held.contains_key(&key) {
                let oldest = held.keys().next().cloned();
                if let Some(oldest) = oldest {
                    held.remove(&oldest);
                }
            }
            held.insert(key, (epoch, blob));
        }
    }

    /// The group's view at `epoch` with the proposals logged for that epoch up to the handshake
    /// `after` stored in it, so any copy checks a commit as the one that issued them.
    pub async fn proposals_at(
        &self,
        db: &Db,
        gid: &str,
        epoch: i64,
        after: i64,
    ) -> Result<View, ApiError> {
        let (at, mut view) = self.load(db, gid).await?;
        if at != epoch {
            return Err(ApiError::conflict(
                axum::http::StatusCode::CONFLICT,
                "Stale epoch",
            ));
        }
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT data FROM e2ee_handshakes WHERE group_id = $1 AND epoch = $2 AND kind = 'proposal' AND id <= $3 ORDER BY id",
        )
        .bind(gid)
        .bind(epoch)
        .bind(after)
        .fetch_all(db)
        .await?;
        for data in rows {
            view.store_proposal(&data).map_err(|_| invalid_state())?;
        }
        Ok(view)
    }
}
