use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use sqlx::{AnyConnection, AssertSqlSafe};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::{Duration, timeout};

use crate::api::ApiError;
use crate::db::{Db, is_sqlite};

const CLAIM_SECS: i64 = 60;

pub(crate) static OUTGOING: LazyLock<Queue> = LazyLock::new(|| {
    Queue::new(
        "outgoing webhook",
        "webhook_deliveries",
        "outgoing_webhooks",
        "server",
        true,
    )
});

/// Deliveries of P2P rooms' outgoing webhooks, which take turns by room.
pub(crate) static PEER_OUTGOING: LazyLock<Queue> = LazyLock::new(|| {
    Queue::new(
        "P2P outgoing webhook",
        "p2p_out_deliveries",
        "p2p_out_hooks",
        "room",
        true,
    )
});

pub(crate) static LOGOUT: LazyLock<Queue> = LazyLock::new(|| {
    Queue::new(
        "application sign-out",
        "logout_deliveries",
        "logout_destinations",
        "app_id",
        true,
    )
});

pub(crate) static FOLLOW: LazyLock<Queue> =
    LazyLock::new(|| Queue::new("channel follow", "follow_jobs", "webhooks", "server", false));

/// The hook owns the key its jobs take turns by (`group`: its server or room) and serializes
/// competing claims across job workers.
/// Tables that keep completed deliveries select only their pending rows.
pub(crate) struct Queue {
    label: &'static str,
    candidates: String,
    claim: String,
    lock_hook: String,
    wake: Notify,
}

impl Queue {
    fn new(
        label: &'static str,
        jobs: &'static str,
        hooks: &'static str,
        group: &'static str,
        keeps_history: bool,
    ) -> Self {
        let pending = |alias: &str| {
            if keeps_history {
                format!("{alias}status = 'pending' AND ")
            } else {
                String::new()
            }
        };
        let idle = |hook: &str, cutoff: &str| {
            format!(
                "NOT EXISTS (SELECT 1 FROM {jobs} c WHERE c.hook_id = {hook}
                 AND {}c.claimed_at <> 0 AND c.claimed_at >= {cutoff})",
                pending("c.")
            )
        };
        Self {
            label,
            candidates: format!(
                "SELECT d.hook_id, MIN(d.id), h.{group} FROM {jobs} d JOIN {hooks} h ON h.id = d.hook_id
                 WHERE {}d.next_at <= $1 AND {} GROUP BY d.hook_id, h.{group}",
                pending("d."), idle("d.hook_id", "$2")
            ),
            claim: format!(
                "UPDATE {jobs} SET claimed_at = $5 WHERE id = $2 AND hook_id = $4
                 AND {}next_at <= $1 AND (claimed_at = 0 OR claimed_at < $3) AND {}",
                pending(""), idle("$4", "$3")
            ),
            lock_hook: format!("SELECT id FROM {hooks} WHERE id = $1 FOR UPDATE"),
            wake: Notify::new(),
        }
    }

    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(crate) async fn wait(&self) {
        let _ = timeout(Duration::from_secs(2), self.wake.notified()).await;
    }

    /// Returns when either queue is woken, or after the same pause as `wait`.
    pub(crate) async fn wait_with(&self, other: &Queue) {
        let either = async {
            tokio::select! {
                () = self.wake.notified() => {}
                () = other.wake.notified() => {}
            }
        };
        let _ = timeout(Duration::from_secs(2), either).await;
    }

    async fn claim_on(
        &self,
        conn: &mut AnyConnection,
        hook: i64,
        job: i64,
        at: i64,
    ) -> sqlx::Result<bool> {
        let updated = sqlx::query(AssertSqlSafe(self.claim.as_str()))
            .bind(at)
            .bind(job)
            .bind(at.saturating_sub(CLAIM_SECS))
            .bind(hook)
            .bind(at.max(1))
            .execute(conn)
            .await?;
        Ok(updated.rows_affected() == 1)
    }

    async fn claim(&self, db: &Db, hook: i64, job: i64, at: i64) -> sqlx::Result<bool> {
        if is_sqlite(db) {
            return self
                .claim_on(&mut *db.acquire().await?, hook, job, at)
                .await;
        }
        let mut tx = db.begin().await?;
        // Workers can have picked different due jobs of the same hook. Lock their common
        // parent before testing the lease so each sees the preceding worker's committed claim.
        let present = sqlx::query(AssertSqlSafe(self.lock_hook.as_str()))
            .bind(hook)
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
        let claimed = present && self.claim_on(&mut tx, hook, job, at).await?;
        tx.commit().await?;
        Ok(claimed)
    }

    pub(crate) async fn dispatch<F>(
        &'static self,
        db: &Db,
        at: i64,
        pool: &Pool,
        run: impl Fn(i64) -> F,
    ) -> Result<Vec<JoinHandle<bool>>, ApiError>
    where
        F: Future<Output = Result<bool, ApiError>> + Send + 'static,
    {
        self.dispatch_where(db, at, pool, |_, _| true, run).await
    }

    /// Filter before fair scheduling and before any SQL claim. A copy without
    /// this work must never hold a lease that would block an eligible peer.
    pub(crate) async fn dispatch_where<F>(
        &'static self,
        db: &Db,
        at: i64,
        pool: &Pool,
        eligible: impl Fn(&str, i64) -> bool,
        run: impl Fn(i64) -> F,
    ) -> Result<Vec<JoinHandle<bool>>, ApiError>
    where
        F: Future<Output = Result<bool, ApiError>> + Send + 'static,
    {
        if pool.permits.available_permits() == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<(i64, i64, String)> =
            sqlx::query_as(AssertSqlSafe(self.candidates.as_str()))
                .bind(at)
                .bind(at.saturating_sub(CLAIM_SECS))
                .fetch_all(db)
                .await?;
        rows.retain(|(hook, _, server)| eligible(server, *hook));
        let start = pool.turn.fetch_add(1, Ordering::Relaxed);
        let mut started = Vec::new();
        for (hook, job) in fair(rows, start) {
            if pool
                .busy
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&hook)
            {
                continue;
            }
            let Ok(permit) = pool.permits.clone().try_acquire_owned() else {
                break;
            };
            if !self.claim(db, hook, job, at).await? {
                continue;
            }
            pool.busy
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hook);
            let slot = Slot {
                hook,
                busy: pool.busy.clone(),
                permit: Some(permit),
                queue: self,
            };
            let work = run(job);
            started.push(tokio::spawn(async move {
                let _slot = slot;
                match work.await {
                    Ok(sent) => sent,
                    Err(e) => {
                        tracing::warn!("{} delivery {job} failed: {e}", self.label);
                        false
                    }
                }
            }));
        }
        Ok(started)
    }
}

/// Bounded concurrent jobs for this queue, with at most one local job per hook.
pub(crate) struct Pool {
    permits: Arc<Semaphore>,
    busy: Arc<Mutex<HashSet<i64>>>,
    turn: AtomicUsize,
}

impl Pool {
    pub(crate) fn new(size: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(size)),
            busy: Arc::new(Mutex::new(HashSet::new())),
            turn: AtomicUsize::new(0),
        }
    }
}

struct Slot {
    hook: i64,
    busy: Arc<Mutex<HashSet<i64>>>,
    permit: Option<OwnedSemaphorePermit>,
    queue: &'static Queue,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.hook);
        drop(self.permit.take());
        self.queue.wake();
    }
}

/// One hook from each server in turn, ordered by its oldest job. Skip exhausted groups.
fn fair(rows: Vec<(i64, i64, String)>, start: usize) -> Vec<(i64, i64)> {
    let mut groups = BTreeMap::<String, Vec<(i64, i64)>>::new();
    let mut ordered = Vec::with_capacity(rows.len());
    for (hook, job, server) in rows {
        groups.entry(server).or_default().push((hook, job));
    }
    let mut servers: VecDeque<_> = groups
        .into_values()
        .map(|mut jobs| {
            jobs.sort_unstable_by_key(|(_, job)| *job);
            jobs.into_iter()
        })
        .collect();
    if !servers.is_empty() {
        let shift = start % servers.len();
        servers.rotate_left(shift);
    }
    while let Some(mut jobs) = servers.pop_front() {
        if let Some(job) = jobs.next() {
            ordered.push(job);
        }
        if jobs.len() > 0 {
            servers.push_back(jobs);
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn workers_claim_one_due_job_per_hook_across_connections() {
        for (state, temp) in crate::api::test_util::each_db("hook_claim").await {
            let db = &state.db;
            for sql in [
                "CREATE TABLE queue_hooks (id BIGINT PRIMARY KEY, server TEXT NOT NULL)",
                "CREATE TABLE queue_jobs (id BIGINT PRIMARY KEY, hook_id BIGINT NOT NULL, next_at BIGINT NOT NULL, claimed_at BIGINT NOT NULL DEFAULT 0)",
                "INSERT INTO queue_hooks(id, server) VALUES (1, 'first'), (2, 'second')",
                "INSERT INTO queue_jobs(id,hook_id,next_at) VALUES (10,1,0), (11,1,0), (12,2,20)",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(db)
                    .await
                    .expect("queue data");
            }
            let queue = Queue::new("follow", "queue_jobs", "queue_hooks", "server", false);
            let (first, second) =
                tokio::join!(queue.claim(db, 1, 10, 0), queue.claim(db, 1, 11, 0));
            assert_ne!(first.expect("first claim"), second.expect("second claim"));
            assert!(!queue.claim(db, 2, 10, 21).await.expect("foreign job"));
            assert!(!queue.claim(db, 2, 12, 19).await.expect("future job"));
            assert!(queue.claim(db, 2, 12, 20).await.expect("independent hook"));
            assert!(!queue.claim(db, 1, 11, 55).await.expect("active lease"));
            assert!(queue.claim(db, 1, 11, 65).await.expect("expired lease"));
            temp.done(state).await;
        }
    }

    #[test]
    fn servers_take_turns() {
        let rows = vec![
            (1, 10, "a".to_string()),
            (2, 11, "a".to_string()),
            (3, 12, "a".to_string()),
            (4, 13, "b".to_string()),
            (5, 14, "c".to_string()),
        ];
        assert_eq!(
            fair(rows.clone(), 0),
            vec![(1, 10), (4, 13), (5, 14), (2, 11), (3, 12)]
        );
        assert_eq!(
            fair(rows, 1),
            vec![(4, 13), (5, 14), (1, 10), (2, 11), (3, 12)]
        );
        assert!(fair(Vec::new(), 3).is_empty());
    }
}
