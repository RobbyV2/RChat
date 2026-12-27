//! No transaction or pooled connection is held over a network request.
//! Each batch takes at most one lease per origin. Reclaiming after a crash
//! changes the lease token, while the ActivityStreams id stays the same.
use super::*;
use futures_util::future::join_all;
use std::time::Duration;

mod consent;
#[cfg(test)]
mod tests;

const LEASE: i64 = 90;
const PARALLEL: i64 = 4;
const BATCHES: usize = 4;

struct Job {
    id: i64,
    lease: String,
    uid: i64,
    username: String,
    host: String,
    remote: String,
    activity: String,
    kind: String,
    post: Option<i64>,
    payload: Option<Vec<u8>>,
    attempts: i64,
    expires: i64,
}

async fn claim(db: &Db, now: i64) -> Result<Vec<Job>, ApiError> {
    let lease = token()?;
    let rows = sqlx::query(
        "UPDATE ap_deliveries SET leased_by=$1, lease_until=$2, attempts=attempts+1
         WHERE id IN (
            SELECT MIN(d.id) FROM ap_deliveries d
            WHERE d.next_at<=$3 AND d.expires_at>$3 AND d.lease_until<=$3
              AND NOT EXISTS (SELECT 1 FROM ap_deliveries busy
                              WHERE busy.host=d.host AND busy.lease_until>$3)
            GROUP BY d.host ORDER BY MIN(d.next_at), MIN(d.id) LIMIT $4)
           AND next_at<=$3 AND lease_until<=$3 AND expires_at>$3
         RETURNING id,local_uid,username,host,remote,activity,kind,post,payload,attempts,expires_at",
    )
    .bind(&lease)
    .bind(now.saturating_add(LEASE))
    .bind(now)
    .bind(PARALLEL)
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(Job {
                id: row.try_get("id")?,
                lease: lease.clone(),
                uid: row.try_get("local_uid")?,
                username: row.try_get("username")?,
                host: row.try_get("host")?,
                remote: row.try_get("remote")?,
                activity: row.try_get("activity")?,
                kind: row.try_get("kind")?,
                post: row.try_get("post")?,
                payload: row.try_get("payload")?,
                attempts: row.try_get("attempts")?,
                expires: row.try_get("expires_at")?,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Delivered,
    Cancelled,
    Refused,
    Retry,
}

fn status(code: u16) -> Outcome {
    match code {
        200..=299 => Outcome::Delivered,
        408 | 425 | 429 | 500..=599 => Outcome::Retry,
        _ => Outcome::Refused,
    }
}

async fn settle(db: &Db, job: &Job, outcome: Outcome, now: i64) -> Result<(), ApiError> {
    let delay = (30_i64 << (job.attempts - 1).clamp(0, 10)).min(6 * 3600);
    let next = now.saturating_add(delay);
    if outcome == Outcome::Retry && next < job.expires {
        sqlx::query(
            "UPDATE ap_deliveries SET lease_until=0,leased_by=NULL,next_at=$1
             WHERE id=$2 AND leased_by=$3 AND lease_until>$4",
        )
        .bind(next)
        .bind(job.id)
        .bind(&job.lease)
        .bind(now)
        .execute(db)
        .await?;
    } else {
        let removed = sqlx::query(
            "DELETE FROM ap_deliveries WHERE id=$1 AND leased_by=$2 AND lease_until>$3",
        )
        .bind(job.id)
        .bind(&job.lease)
        .bind(now)
        .execute(db)
        .await?;
        if removed.rows_affected() > 0 && matches!(outcome, Outcome::Refused | Outcome::Retry) {
            tracing::warn!(delivery = job.id, "ActivityPub delivery refused or expired");
        }
    }
    Ok(())
}

impl Job {
    fn withdrawal(&self) -> bool {
        matches!(self.kind.as_str(), "Delete" | "Undo")
    }

    async fn send(&self, state: &AppState) -> Result<Outcome, ApiError> {
        if self.authorized(state).await?.is_none() {
            return Ok(Outcome::Cancelled);
        }
        // A stale actor may require network I/O. Complete it before the
        // final read of the lease, publication, author and relationship.
        let resolved = if self.withdrawal() {
            transport::actor_by_id(state, &self.remote, false).await?
        } else {
            transport::actor_by_id_as(state, &self.remote, false, &self.username, self.uid).await?
        };
        let Some((peer, body)) = self.prepare(state).await? else {
            return Ok(Outcome::Cancelled);
        };
        if resolved.id != peer.id || resolved.inbox != peer.inbox {
            return Ok(Outcome::Retry);
        }
        let code = if self.withdrawal() {
            transport::withdraw(state, &self.username, self.uid, &peer, &body).await?
        } else {
            transport::send(state, &self.username, self.uid, &peer, &body).await?
        };
        Ok(status(code))
    }

    async fn deliver(&self, state: &AppState) -> Result<(), ApiError> {
        let outcome = match tokio::time::timeout(Duration::from_secs(30), self.send(state)).await {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => status(error.status().as_u16()),
            Err(_) => Outcome::Retry,
        };
        settle(&state.db, self, outcome, state.clock.unix()).await
    }
}

pub(crate) async fn drain(state: &AppState) -> Result<(), ApiError> {
    // Expiry applies even if delivery has been switched off.
    sqlx::query(
        "DELETE FROM ap_deliveries WHERE id IN (
             SELECT id FROM ap_deliveries WHERE expires_at<=$1 ORDER BY expires_at LIMIT 256)",
    )
    .bind(state.clock.unix())
    .execute(&state.db)
    .await?;
    if !policy::enabled(state).await? {
        return Ok(());
    }
    // Re-read policy, account, post and relationship state on the primary.
    let state = state.clone().with_reader(state.db.clone());
    for _ in 0..BATCHES {
        let jobs = claim(&state.db, state.clock.unix()).await?;
        if jobs.is_empty() {
            break;
        }
        for result in join_all(jobs.iter().map(|job| job.deliver(&state))).await {
            result?;
        }
    }
    Ok(())
}
