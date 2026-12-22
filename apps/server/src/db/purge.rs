//! The work that runs without `DATABASE_STATEMENT_TIMEOUT_SECS`: purges of servers and
//! accounts, their logs and reports in batches, and bulk delete batches. Each opens its
//! transaction here; requests never do.

use sqlx::{Any, Row, Transaction};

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

/// The text channels of `server`, oldest first.
pub(crate) async fn text_channels(db: &Db, server: &str) -> sqlx::Result<Vec<i64>> {
    sqlx::query("SELECT id FROM channels WHERE server = $1 AND (kind = 'text' OR subkind = 'forum') ORDER BY id")
        .bind(server)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect()
}

/// Where `author` wrote in the channel `channel_id` since `since`: for the channel itself and
/// each thread, the first and last message and how many.
pub(crate) async fn places_written(
    db: &Db,
    channel_id: i64,
    author: &str,
    since: i64,
) -> sqlx::Result<Vec<sqlx::any::AnyRow>> {
    sqlx::query("SELECT thread_root_id, MIN(id), MAX(id), COUNT(*) FROM messages WHERE channel_id = $1 AND author = $2 AND created_at >= $3 GROUP BY thread_root_id ORDER BY thread_root_id")
        .bind(channel_id)
        .bind(author)
        .bind(since)
        .fetch_all(db)
        .await
}

/// A job that deletes the messages of one author in one place.
pub(crate) struct AuthorJob<'a> {
    pub(crate) by: &'a str,
    pub(crate) scope: &'a str,
    pub(crate) channel_id: i64,
    pub(crate) first: i64,
    pub(crate) last: i64,
    pub(crate) estimate: i64,
    pub(crate) at: i64,
    pub(crate) author: &'a str,
}

/// Queues the job unless one like it waits: its id.
pub(crate) async fn queue_author_job(db: &Db, job: &AuthorJob<'_>) -> sqlx::Result<Option<i64>> {
    sqlx::query("INSERT INTO bulk_delete_jobs(username, scope, channel_id, except_ids, after_id, upto_id, cursor_id, estimate, claimed_at, created_at, author_filter) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $9, $10) ON CONFLICT DO NOTHING RETURNING id")
        .bind(job.by)
        .bind(job.scope)
        .bind(job.channel_id)
        .bind("[]")
        .bind(job.first - 1)
        .bind(job.last)
        .bind(job.last + 1)
        .bind(job.estimate)
        .bind(job.at)
        .bind(job.author)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// Renews the lease of the running jobs among `jobs` to `t`.
pub(crate) async fn hold_lease(db: &Db, jobs: &[i64], t: i64) -> sqlx::Result<u64> {
    if jobs.is_empty() {
        return Ok(0);
    }
    let sql = format!(
        "UPDATE bulk_delete_jobs SET claimed_at = $1 WHERE status = 'running' AND id IN ({})",
        crate::api::placeholders(2, jobs.len())
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(t);
    for id in jobs {
        q = q.bind(id);
    }
    Ok(q.execute(db).await?.rows_affected())
}
