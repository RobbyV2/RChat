//! The job queue. Workers claim due jobs with a token of their own on the database's clock,
//! hold them for `LEASE` seconds, and delete a finished job only while they still hold it.

use crate::api::SettingsExt as _;
use std::sync::Arc;
use std::time::Duration;

use rchat_settings::features::{Automations, ServerOnboarding};
use serde_json::Value;
use sqlx::{AnyConnection, AssertSqlSafe, Row};
use tokio::sync::Semaphore;

use super::exec::{self, RunOutcome};
use crate::api::Settings;
use crate::api::access::switches::On;
use crate::db::{Db, db_now, delete_batched};
use crate::limits::Limits;
use crate::state::AppState;

/// Seconds a claimed job is held before another worker may take it.
pub const LEASE: i64 = 120;
/// How long one run may take.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// Seconds before each try again after a transient error; then the run failed.
pub const BACKOFF: [i64; 3] = [10, 60, 600];
/// Seconds a finished job's dedupe key keeps a replayed event from running again.
pub const TOMBSTONE: i64 = 86_400;
/// Seconds past due after which an `event` or `schedule` job is dropped.
pub const EXPIRES: i64 = 86_400;
/// Seconds an effect's key is kept.
pub const EFFECTS_KEEP: i64 = 7 * 86_400;
/// The runs kept per automation.
pub const RUNS_KEPT: i64 = 100;
const BATCH: usize = 100;
const SWEEP_BATCH: i64 = 500;

/// What a job is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// An event an automation's trigger matched.
    Event,
    /// A scheduled slot.
    Schedule,
    /// Takes back what a run did for a time.
    Undo,
    /// Ends what a run started (a draw).
    Finish,
    /// Onboarding work: it waits while server onboarding is off.
    Onboarding,
    /// A member's own reminder or scheduled send.
    Personal,
    /// Pauses or resumes an automation by its owner's rights now.
    OwnerCheck,
    /// Queues the events of one change for the servers past the first batch.
    Fanout,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Event,
        Kind::Schedule,
        Kind::Undo,
        Kind::Finish,
        Kind::Onboarding,
        Kind::Personal,
        Kind::OwnerCheck,
        Kind::Fanout,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Event => "event",
            Kind::Schedule => "schedule",
            Kind::Undo => "undo",
            Kind::Finish => "finish",
            Kind::Onboarding => "onboarding",
            Kind::Personal => "personal",
            Kind::OwnerCheck => "owner_check",
            Kind::Fanout => "fanout",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == s)
    }

    /// Whether the job is dropped once `EXPIRES` past due. The others never expire.
    pub fn expires(self) -> bool {
        match self {
            Kind::Event | Kind::Schedule | Kind::Fanout => true,
            Kind::Undo | Kind::Finish | Kind::Onboarding | Kind::Personal | Kind::OwnerCheck => {
                false
            }
        }
    }
}

/// The automations whose actions led to an event, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cause(Vec<i64>);

impl Cause {
    /// The longest chain that still fires automations.
    pub const MAX: usize = rchat_automation::eval::CHAIN_MAX;

    pub fn none() -> Cause {
        Cause(Vec::new())
    }

    pub fn of(ids: Vec<i64>) -> Cause {
        Cause(ids)
    }

    pub fn ids(&self) -> &[i64] {
        &self.0
    }

    /// Whether an event with this cause may fire automation `id`: never one already in the
    /// chain, and never past `MAX`.
    pub fn fires(&self, id: i64) -> bool {
        use rchat_automation::eval::{Author, Id, chained};
        let ids: Vec<Id> = self.0.iter().map(|i| Id::Num(*i)).collect();
        chained(&Id::Num(id), false, &Author::Member, &ids)
    }

    /// The cause of what a run of `id` does.
    pub fn then(&self, id: i64) -> Cause {
        let mut next = self.0.clone();
        next.push(id);
        Cause(next)
    }

    /// Whether a job's stored chain may run: at most `MAX` long, each automation once.
    pub fn sound(&self) -> bool {
        let mut seen = self.0.clone();
        seen.sort_unstable();
        seen.dedup();
        self.0.len() <= Cause::MAX && seen.len() == self.0.len()
    }

    pub(crate) fn text(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_else(|_| "[]".into())
    }

    fn read(s: &str) -> Cause {
        Cause(serde_json::from_str(s).unwrap_or_default())
    }
}

/// A job to queue.
pub struct NewJob<'a> {
    pub server: Option<&'a str>,
    /// The member it is about, if one: jobs of one automation on one member run in order.
    pub username: Option<&'a str>,
    pub automation: Option<i64>,
    pub kind: Kind,
    pub payload: &'a Value,
    pub cause: &'a Cause,
    pub due_at: i64,
    /// Keeps a second job with the same key out while the first exists, and for `TOMBSTONE`
    /// seconds after it finished.
    pub dedupe: Option<&'a str>,
}

/// Queues `job` on the caller's transaction. False when its dedupe key is taken or kept.
pub async fn insert(conn: &mut AnyConnection, job: &NewJob<'_>, now: i64) -> sqlx::Result<bool> {
    let NewJob {
        server,
        username,
        automation,
        kind,
        payload,
        cause,
        due_at,
        dedupe,
    } = job;
    let done = sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, payload, cause, due_at, dedupe, created_at) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 WHERE NOT EXISTS(SELECT 1 FROM automation_dedupe WHERE key = $8 AND until > $9) ON CONFLICT DO NOTHING")
        .bind(*server)
        .bind(*username)
        .bind(*automation)
        .bind(kind.name())
        .bind(payload.to_string())
        .bind(cause.text())
        .bind(*due_at)
        .bind(*dedupe)
        .bind(now)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// `insert`, answering the new job's id.
pub async fn insert_id(
    conn: &mut AnyConnection,
    job: &NewJob<'_>,
    now: i64,
) -> sqlx::Result<Option<i64>> {
    let NewJob {
        server,
        username,
        automation,
        kind,
        payload,
        cause,
        due_at,
        dedupe,
    } = job;
    sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, payload, cause, due_at, dedupe, created_at) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 WHERE NOT EXISTS(SELECT 1 FROM automation_dedupe WHERE key = $8 AND until > $9) ON CONFLICT DO NOTHING RETURNING id")
        .bind(*server)
        .bind(*username)
        .bind(*automation)
        .bind(kind.name())
        .bind(payload.to_string())
        .bind(cause.text())
        .bind(*due_at)
        .bind(*dedupe)
        .bind(now)
        .fetch_optional(conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// A claimed job.
#[derive(Debug)]
pub struct Job {
    pub id: i64,
    pub server: Option<String>,
    pub username: Option<String>,
    pub automation: Option<i64>,
    pub kind: Kind,
    pub payload: Value,
    pub cause: Cause,
    pub due_at: i64,
    pub attempts: i64,
    pub dedupe: Option<String>,
}

/// A worker's claim: only the holder of its token finishes, retries or releases its jobs.
pub struct Token(String);

impl Token {
    fn new() -> Token {
        Token(hex::encode(rand::random::<[u8; 16]>()))
    }
}

pub struct Claim {
    pub token: Token,
    /// The database's time at the claim.
    pub now: i64,
    pub jobs: Vec<Job>,
}

/// The kinds of job that may run now: `event` and `schedule` only while the site has
/// automations on, `onboarding` only while it has server onboarding on.
pub struct Claimable<'a> {
    automations: Option<On<'a, Automations>>,
    onboarding: Option<On<'a, ServerOnboarding>>,
}

impl<'a> Claimable<'a> {
    pub fn of(settings: &'a Settings) -> Claimable<'a> {
        Claimable {
            automations: On::at_site(settings),
            onboarding: On::at_site(settings),
        }
    }

    fn kinds(&self) -> String {
        Kind::ALL
            .into_iter()
            .filter(|k| match k {
                Kind::Event | Kind::Schedule | Kind::Fanout => self.automations.is_some(),
                Kind::Onboarding => self.onboarding.is_some(),
                Kind::Undo | Kind::Finish | Kind::Personal | Kind::OwnerCheck => true,
            })
            .map(|k| format!("'{}'", k.name()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

const JOB_COLUMNS: &str =
    "id, server, username, automation_id, kind, payload, cause, due_at, attempts, dedupe";

fn job_of(r: &sqlx::any::AnyRow) -> sqlx::Result<Option<Job>> {
    let kind: String = r.try_get(4)?;
    let Some(kind) = Kind::parse(&kind) else {
        return Ok(None);
    };
    let payload: String = r.try_get(5)?;
    let cause: String = r.try_get(6)?;
    Ok(Some(Job {
        id: r.try_get(0)?,
        server: r.try_get(1)?,
        username: r.try_get(2)?,
        automation: r.try_get(3)?,
        kind,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        cause: Cause::read(&cause),
        due_at: r.try_get(7)?,
        attempts: r.try_get(8)?,
        dedupe: r.try_get(9)?,
    }))
}

/// Claims up to `limit` due jobs of the kinds `what` allows, oldest first, for `LEASE` seconds of
/// the database's time. A job waits while an earlier job of the same automation on the same
/// member is queued that is due no later than it or is being tried again.
pub async fn claim(db: &Db, what: &Claimable<'_>, limit: usize) -> sqlx::Result<Claim> {
    let token = Token::new();
    let mut conn = db.acquire().await?;
    let now = db_now(&mut conn).await?;
    let kinds = what.kinds();
    let (same, lock) = match conn.backend_name() {
        "PostgreSQL" => ("IS NOT DISTINCT FROM", " FOR UPDATE SKIP LOCKED"),
        _ => ("IS", ""),
    };
    let sql = format!(
        "UPDATE automation_jobs SET claimed_by = $1, claimed_until = $2 + {LEASE} WHERE id IN (SELECT j.id FROM automation_jobs j WHERE j.due_at <= $2 AND j.claimed_until < $2 AND j.kind IN ({kinds}) AND NOT EXISTS(SELECT 1 FROM automation_jobs e WHERE e.automation_id = j.automation_id AND e.username {same} j.username AND e.kind IN ({kinds}) AND e.id < j.id AND (e.due_at <= j.due_at OR e.attempts > 0)) ORDER BY j.due_at, j.id LIMIT $3{lock}) RETURNING {JOB_COLUMNS}"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(&token.0)
        .bind(now)
        .bind(limit.min(BATCH) as i64)
        .fetch_all(&mut *conn)
        .await?;
    let mut jobs = Vec::with_capacity(rows.len());
    for r in &rows {
        if let Some(job) = job_of(r)? {
            jobs.push(job);
        }
    }
    jobs.sort_by_key(|j| (j.due_at, j.id));
    Ok(Claim { token, now, jobs })
}

/// Claims the jobs `ids` that no worker holds and runs them now, one at a time, in id order: a
/// request that has to see their effect before it answers.
pub async fn run_now(state: &AppState, ids: &[i64]) -> sqlx::Result<()> {
    let token = Token::new();
    let mut conn = state.db.acquire().await?;
    let now = db_now(&mut conn).await?;
    let mut jobs = Vec::new();
    for id in ids {
        let row = sqlx::query(AssertSqlSafe(format!("UPDATE automation_jobs SET claimed_by = $1, claimed_until = $2 + {LEASE} WHERE id = $3 AND claimed_until < $2 RETURNING {JOB_COLUMNS}")))
            .bind(&token.0)
            .bind(now)
            .bind(*id)
            .fetch_optional(&mut *conn)
            .await?;
        if let Some(job) = row.as_ref().map(job_of).transpose()?.flatten() {
            jobs.push(job);
        }
    }
    drop(conn);
    jobs.sort_by_key(|j| j.id);
    for job in &jobs {
        Box::pin(settle(state, &token, job, now)).await?;
    }
    Ok(())
}

/// The `schedule` jobs of `server`, each with whether a worker holds it now.
pub async fn schedule_jobs(
    conn: &mut AnyConnection,
    server: &str,
    now: i64,
) -> sqlx::Result<Vec<(Job, bool)>> {
    let rows = sqlx::query(AssertSqlSafe(format!("SELECT {JOB_COLUMNS}, claimed_until FROM automation_jobs WHERE server = $1 AND kind = 'schedule' ORDER BY id")))
        .bind(server)
        .fetch_all(conn)
        .await?;
    let mut jobs = Vec::with_capacity(rows.len());
    for r in &rows {
        if let Some(job) = job_of(r)? {
            jobs.push((job, r.try_get::<i64, _>(10)? >= now));
        }
    }
    Ok(jobs)
}

/// Deletes a queued job no worker holds, leaving no dedupe key. False when one took it.
pub async fn drop_unheld(conn: &mut AnyConnection, job: &Job, now: i64) -> sqlx::Result<bool> {
    let gone = sqlx::query("DELETE FROM automation_jobs WHERE id = $1 AND claimed_until < $2")
        .bind(job.id)
        .bind(now)
        .execute(conn)
        .await?
        .rows_affected();
    Ok(gone == 1)
}

/// Deletes a finished job the token still holds and keeps its dedupe key for `TOMBSTONE`
/// seconds. False when the lease was lost.
pub async fn finish(db: &Db, token: &Token, job: &Job) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let now = db_now(&mut tx).await?;
    let gone = sqlx::query("DELETE FROM automation_jobs WHERE id = $1 AND claimed_by = $2")
        .bind(job.id)
        .bind(&token.0)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 1;
    if gone && let Some(key) = &job.dedupe {
        sqlx::query("INSERT INTO automation_dedupe(key, until) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET until = excluded.until")
            .bind(key)
            .bind(now + TOMBSTONE)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(gone)
}

/// What a try again came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Retried {
    /// Due again at this time.
    Later(i64),
    /// Every try failed: the run failed.
    GaveUp,
    /// The lease was lost; another worker has it.
    Lost,
}

/// Moves a job the token holds on by its next backoff.
pub async fn retry(db: &Db, token: &Token, job: &Job) -> sqlx::Result<Retried> {
    let Some(wait) = usize::try_from(job.attempts)
        .ok()
        .and_then(|n| BACKOFF.get(n))
    else {
        return Ok(Retried::GaveUp);
    };
    let mut conn = db.acquire().await?;
    let due = db_now(&mut conn).await? + wait;
    let moved = sqlx::query("UPDATE automation_jobs SET due_at = $3, attempts = attempts + 1, claimed_by = NULL, claimed_until = 0 WHERE id = $1 AND claimed_by = $2")
        .bind(job.id)
        .bind(&token.0)
        .bind(due)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    Ok(match moved {
        1 => Retried::Later(due),
        _ => Retried::Lost,
    })
}

/// Lets a job the token holds wait as it was, for when it can't run yet.
pub async fn release(db: &Db, token: &Token, job: &Job) -> sqlx::Result<()> {
    sqlx::query("UPDATE automation_jobs SET claimed_by = NULL, claimed_until = 0 WHERE id = $1 AND claimed_by = $2")
        .bind(job.id)
        .bind(&token.0)
        .execute(db)
        .await?;
    Ok(())
}

/// Gives the job back to be claimed again at `due_at`, without counting a try.
pub async fn postpone(db: &Db, token: &Token, job: &Job, due_at: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE automation_jobs SET claimed_by = NULL, claimed_until = 0, due_at = $3 WHERE id = $1 AND claimed_by = $2")
        .bind(job.id)
        .bind(&token.0)
        .bind(due_at)
        .execute(db)
        .await?;
    Ok(())
}

/// The key of one effect: an action of an automation on one event. The action's `aid` stays
/// with it across edits.
pub fn effect_key(automation: i64, event: &str, aid: &str) -> String {
    format!("{automation}:{event}:{aid}")
}

/// The decision that an effect has not happened before: its key is now written on the effect's
/// own transaction. Only `effect` makes one.
pub struct Fresh(());

/// Writes the effect's key on the transaction that makes the effect. `None` when a run before
/// this one already made it: the effect must not happen again.
pub async fn effect(conn: &mut AnyConnection, key: &str, at: i64) -> sqlx::Result<Option<Fresh>> {
    let done = sqlx::query(
        "INSERT INTO automation_effects(key, at) VALUES($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(key)
    .bind(at)
    .execute(conn)
    .await?;
    Ok((done.rows_affected() == 1).then_some(Fresh(())))
}

/// Claims and starts what is due, as many as the pool has room for.
pub async fn dispatch(state: &AppState, pool: &Arc<Semaphore>) -> sqlx::Result<()> {
    let free = pool.available_permits();
    if free == 0 {
        return Ok(());
    }
    let settings = Settings::cached(&state.db).await;
    let Claim { token, now, jobs } = claim(&state.db, &Claimable::of(&settings), free).await?;
    let token = Arc::new(token);
    for job in jobs {
        let Ok(permit) = pool.clone().acquire_owned().await else {
            return Ok(());
        };
        let (state, token) = (state.clone(), token.clone());
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = Box::pin(settle(&state, &token, &job, now)).await {
                tracing::warn!("automation job {} was not settled: {e}", job.id);
            }
            state.automations.wake();
        });
    }
    Ok(())
}

/// Runs a claimed job within `RUN_TIMEOUT` and settles it.
pub async fn settle(state: &AppState, token: &Token, job: &Job, now: i64) -> sqlx::Result<()> {
    let outcome =
        match tokio::time::timeout(RUN_TIMEOUT, Box::pin(exec::run(state, job, now))).await {
            Ok(outcome) => outcome,
            Err(_) => RunOutcome::Retry("The run took too long".into()),
        };
    match outcome {
        RunOutcome::Done => {
            finish(&state.db, token, job).await?;
        }
        RunOutcome::Wait => release(&state.db, token, job).await?,
        RunOutcome::Later(seconds) => postpone(&state.db, token, job, now + seconds).await?,
        RunOutcome::Retry(why) => match retry(&state.db, token, job).await? {
            Retried::Later(_) | Retried::Lost => {}
            Retried::GaveUp => {
                exec::failed(state, job, &why).await?;
                finish(&state.db, token, job).await?;
            }
        },
    }
    Ok(())
}

/// Runs every job due now, one at a time, until none is left. How many ran.
#[cfg(test)]
pub async fn run_due(state: &AppState) -> sqlx::Result<usize> {
    let mut ran = 0;
    loop {
        let settings = Settings::cached(&state.db).await;
        let Claim { token, now, jobs } = claim(&state.db, &Claimable::of(&settings), BATCH).await?;
        if jobs.is_empty() {
            return Ok(ran);
        }
        for job in &jobs {
            settle(state, &token, job, now).await?;
            ran += 1;
        }
    }
}

/// Deletes what the engine no longer needs: dedupe keys past their time, effects older than
/// `EFFECTS_KEEP`, runs older than `AUTOMATION_RUNS_KEEP_DAYS` or past `RUNS_KEPT` of their
/// automation, undo markers whose job is gone, and `event`, `schedule` and `fanout` jobs
/// `EXPIRES` past due (each of an automation with a run that says so). `undo`, `finish`, `onboarding`, `personal` and
/// `owner_check` jobs stay.
pub async fn sweep(db: &Db, limits: &Limits, t: i64) -> sqlx::Result<u64> {
    let mut total = expire(db, t - EXPIRES).await?;
    total += delete_batched(
        db,
        "DELETE FROM automation_dedupe WHERE key IN (SELECT key FROM automation_dedupe WHERE until < $1 LIMIT $2)",
        t,
    )
    .await?;
    total += delete_batched(
        db,
        "DELETE FROM automation_effects WHERE key IN (SELECT key FROM automation_effects WHERE at < $1 LIMIT $2)",
        t - EFFECTS_KEEP,
    )
    .await?;
    total += delete_batched(
        db,
        "DELETE FROM automation_runs WHERE id IN (SELECT id FROM automation_runs WHERE at < $1 LIMIT $2)",
        t - limits.automation_runs_keep_days * 86_400,
    )
    .await?;
    total += trim_runs(db).await?;
    total += super::marks::sweep(db).await?;
    Ok(total)
}

/// Drops `event` and `schedule` jobs due before `before` that no worker holds, with a run that
/// says each was dropped.
async fn expire(db: &Db, before: i64) -> sqlx::Result<u64> {
    let mut total = 0;
    loop {
        let mut tx = db.begin().await?;
        let now = db_now(&mut tx).await?;
        let rows = sqlx::query(AssertSqlSafe(format!("SELECT {JOB_COLUMNS} FROM automation_jobs WHERE kind IN ('event', 'schedule', 'fanout') AND due_at < $1 AND claimed_until < $2 ORDER BY due_at, id LIMIT $3")))
            .bind(before)
            .bind(now)
            .bind(SWEEP_BATCH)
            .fetch_all(&mut *tx)
            .await?;
        let mut jobs = Vec::with_capacity(rows.len());
        for r in &rows {
            if let Some(job) = job_of(r)? {
                jobs.push(job);
            }
        }
        for job in &jobs {
            exec::expired(&mut tx, job, now).await?;
            sqlx::query("DELETE FROM automation_jobs WHERE id = $1")
                .bind(job.id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        total += jobs.len() as u64;
        if (rows.len() as i64) < SWEEP_BATCH {
            return Ok(total);
        }
        tokio::task::yield_now().await;
    }
}

/// Keeps the newest `RUNS_KEPT` runs of each automation.
async fn trim_runs(db: &Db) -> sqlx::Result<u64> {
    let over = sqlx::query(
        "SELECT automation_id FROM automation_runs GROUP BY automation_id HAVING COUNT(*) > $1 LIMIT $2",
    )
    .bind(RUNS_KEPT)
    .bind(SWEEP_BATCH)
    .fetch_all(db)
    .await?;
    let mut total = 0;
    for r in &over {
        let automation: i64 = r.try_get(0)?;
        let Some(cut) = sqlx::query("SELECT id FROM automation_runs WHERE automation_id = $1 ORDER BY id DESC LIMIT 1 OFFSET $2")
            .bind(automation)
            .bind(RUNS_KEPT)
            .fetch_optional(db)
            .await?
        else {
            continue;
        };
        let cut: i64 = cut.try_get(0)?;
        total += sqlx::query("DELETE FROM automation_runs WHERE automation_id = $1 AND id <= $2")
            .bind(automation)
            .bind(cut)
            .execute(db)
            .await?
            .rows_affected();
    }
    Ok(total)
}
