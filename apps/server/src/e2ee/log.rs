//! The handshake log of each group: the proposals the delivery service issued and the commits
//! it accepted, in order.

use sqlx::{AnyConnection, Row};

use crate::db::Db;

/// Most entries in one page of the log.
pub const PAGE: usize = 50;
/// Most bytes of handshake data in one page of the log.
pub const PAGE_BYTES: usize = 8 * 1024 * 1024;
/// Most bytes of data a handshake event carries inline; larger ones are read through the log.
pub const INLINE_BYTES: usize = 8 * 1024;
/// The sender of the delivery service's own proposals.
pub const DS: &str = "ds";
const SWEEP_BATCH: i64 = 500;

/// One logged handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub epoch: i64,
    /// `proposal`, `commit` or `external`.
    pub kind: String,
    /// `ds`, or the device that committed.
    pub sender: String,
    pub proposal_ref: Option<String>,
    pub data: Vec<u8>,
    pub created_at: i64,
}

/// Appends a handshake to the log of `gid`; returns its id.
#[allow(clippy::too_many_arguments)]
pub async fn append(
    conn: &mut AnyConnection,
    gid: &str,
    epoch: i64,
    kind: &str,
    sender: &str,
    proposal_ref: Option<&str>,
    data: &[u8],
    now: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("INSERT INTO e2ee_handshakes(group_id, epoch, kind, sender, proposal_ref, data, created_at) VALUES($1, $2, $3, $4, $5, $6, $7) RETURNING id")
        .bind(gid)
        .bind(epoch)
        .bind(kind)
        .bind(sender)
        .bind(proposal_ref)
        .bind(data)
        .bind(now)
        .fetch_one(&mut *conn)
        .await
}

/// The newest handshake id of `gid`, or 0 for an empty log.
pub async fn last_id(conn: &mut AnyConnection, gid: &str) -> sqlx::Result<i64> {
    let id: Option<i64> =
        sqlx::query_scalar("SELECT MAX(id) FROM e2ee_handshakes WHERE group_id = $1")
            .bind(gid)
            .fetch_one(&mut *conn)
            .await?;
    Ok(id.unwrap_or(0))
}

/// Whether entries after `after` were swept: the entry `after` is gone and older than every
/// kept one.
pub async fn pruned(db: &Db, gid: &str, after: i64) -> sqlx::Result<bool> {
    if after <= 0 {
        return Ok(false);
    }
    let kept = sqlx::query("SELECT MIN(id), SUM(CASE WHEN id = $2 THEN 1 ELSE 0 END) FROM e2ee_handshakes WHERE group_id = $1")
        .bind(gid)
        .bind(after)
        .fetch_one(db)
        .await?;
    let (oldest, found): (Option<i64>, Option<i64>) = (kept.try_get(0)?, kept.try_get(1)?);
    Ok(found.unwrap_or(0) == 0 && oldest.is_some_and(|id| id > after))
}

/// Entries of `gid` after `after`: at most `limit`, and at most `max_bytes` of data unless the
/// first alone is larger. The second value says whether more follow.
pub async fn page(
    db: &Db,
    gid: &str,
    after: i64,
    limit: usize,
    max_bytes: usize,
) -> sqlx::Result<(Vec<Entry>, bool)> {
    let rows = sqlx::query("SELECT id, epoch, kind, sender, proposal_ref, data, created_at FROM e2ee_handshakes WHERE group_id = $1 AND id > $2 ORDER BY id LIMIT $3")
        .bind(gid)
        .bind(after)
        .bind(limit as i64 + 1)
        .fetch_all(db)
        .await?;
    let mut out = Vec::new();
    let mut bytes = 0;
    for r in &rows {
        let data: Vec<u8> = r.try_get(5)?;
        if out.len() == limit || (!out.is_empty() && bytes + data.len() > max_bytes) {
            return Ok((out, true));
        }
        bytes += data.len();
        out.push(Entry {
            id: r.try_get(0)?,
            epoch: r.try_get(1)?,
            kind: r.try_get(2)?,
            sender: r.try_get(3)?,
            proposal_ref: r.try_get(4)?,
            data,
            created_at: r.try_get(6)?,
        });
    }
    Ok((out, false))
}

/// Deletes handshakes written before `cutoff`, oldest first, a batch at a time.
pub async fn sweep(db: &Db, cutoff: i64) -> sqlx::Result<u64> {
    let mut gone = 0;
    loop {
        let oldest: Option<i64> =
            sqlx::query_scalar("SELECT created_at FROM e2ee_handshakes ORDER BY id LIMIT 1")
                .fetch_optional(db)
                .await?;
        if oldest.is_none_or(|at| at >= cutoff) {
            return Ok(gone);
        }
        let n = sqlx::query("DELETE FROM e2ee_handshakes WHERE id IN (SELECT id FROM e2ee_handshakes WHERE created_at < $1 ORDER BY id LIMIT $2)")
            .bind(cutoff)
            .bind(SWEEP_BATCH)
            .execute(db)
            .await?
            .rows_affected();
        gone += n;
        if n == 0 {
            return Ok(gone);
        }
    }
}
