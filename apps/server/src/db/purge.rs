//! The work that runs without `DATABASE_STATEMENT_TIMEOUT_SECS`: purges of servers and
//! accounts, their logs and reports in batches, and bulk delete batches. Each opens its
//! transaction here; requests never do.

use sqlx::{Any, Transaction};

use super::pool::{Db, no_statement_limit};
use super::sweep::PURGE_BATCH;

/// Why a transaction runs without the statement limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Long {
    /// The last step of purging a server or an account.
    Purge,
    /// One batch of a bulk delete.
    BulkDelete,
}

/// A transaction of `db` without the statement limit, for `_why`.
pub(crate) async fn begin(db: &Db, _why: Long) -> sqlx::Result<Transaction<'static, Any>> {
    let mut tx = db.begin().await?;
    no_statement_limit(&mut tx).await?;
    Ok(tx)
}

/// Deletes the audit log of a server that is being purged, in batches.
pub(crate) async fn audit_of(db: &Db, server: &str) -> sqlx::Result<u64> {
    let mut total = 0;
    loop {
        let mut tx = db.begin().await?;
        no_statement_limit(&mut tx).await?;
        let n = sqlx::query("DELETE FROM audit_log WHERE id IN (SELECT id FROM audit_log WHERE server = $1 LIMIT $2)")
            .bind(server)
            .bind(PURGE_BATCH)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        total += n;
        if n < PURGE_BATCH as u64 {
            return Ok(total);
        }
        tokio::task::yield_now().await;
    }
}

/// Deletes the reports to the moderators of a server that is being purged, in batches.
pub(crate) async fn reports_of(db: &Db, server: &str) -> sqlx::Result<u64> {
    let mut total = 0;
    loop {
        let mut tx = db.begin().await?;
        no_statement_limit(&mut tx).await?;
        let n = sqlx::query("DELETE FROM reports WHERE id IN (SELECT id FROM reports WHERE kind = 'server' AND server = $1 LIMIT $2)")
            .bind(server)
            .bind(PURGE_BATCH)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        total += n;
        if n < PURGE_BATCH as u64 {
            return Ok(total);
        }
        tokio::task::yield_now().await;
    }
}
