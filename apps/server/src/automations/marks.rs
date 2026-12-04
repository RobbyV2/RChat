//! Undo markers (`automation_marks`). An automation's timed change places the marker of the undo
//! job that takes it back, on the change's own transaction; every other change of the same object
//! (a person's ban or unban, lock, unlock or slow mode change, role assign or revoke, and an
//! automation's change for good) removes it. The undo runs only while its marker is its own.

use rchat_automation::undo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyConnection, Row};

use super::queue::{Cause, Kind};
use crate::db::Db;

/// What an undo puts back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Restore {
    /// The channel's send restriction as it was.
    Lock { channel: i64, to: bool },
    /// The channel's slow mode as it was.
    Slow { channel: i64, to: i64 },
    /// Takes the role given for a time.
    Role { user: String, role: i64 },
    /// Lifts the ban a softban set, as `by` set it.
    Ban { user: String, by: String },
    /// A closed ticket's channel, deleted when the ticket isn't reopened first.
    Ticket { channel: i64 },
}

impl Restore {
    /// The marker key of the object in `server`.
    pub fn key(&self, server: &str) -> String {
        match self {
            Restore::Lock { channel, .. } => undo::lock_key(channel),
            Restore::Slow { channel, .. } => undo::slow_key(channel),
            Restore::Role { user, role } => undo::role_key(server, user, role),
            Restore::Ban { user, .. } => undo::ban_key(server, user),
            Restore::Ticket { channel } => format!("ticket:{channel}"),
        }
    }

    /// The member it is about, if one.
    pub fn user(&self) -> Option<&str> {
        match self {
            Restore::Lock { .. } | Restore::Slow { .. } | Restore::Ticket { .. } => None,
            Restore::Role { user, .. } | Restore::Ban { user, .. } => Some(user),
        }
    }
}

/// What an undo job keeps: what to put back, the action it undoes, the automation as it acted,
/// and the member its run answered to.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub undo: Restore,
    pub aid: String,
    pub automation: i64,
    pub name: String,
    pub owner: String,
    #[serde(default)]
    pub answers: Option<String>,
}

/// An automation's timed change: the undo job it queues and the marker that job owns. Only the
/// executor makes one, for the change it is about to make.
pub struct Undo {
    key: String,
    server: String,
    automation: i64,
    record: Record,
    cause: Cause,
    due_at: i64,
}

impl Undo {
    pub(super) fn new(
        server: &str,
        automation: i64,
        record: Record,
        cause: Cause,
        due_at: i64,
    ) -> Undo {
        Undo {
            key: record.undo.key(server),
            server: server.to_string(),
            automation,
            record,
            cause,
            due_at,
        }
    }
}

/// A change of the object `key` on the caller's transaction: `undo`'s own change places its
/// marker and queues its job; any other change removes the marker.
pub async fn touch(conn: &mut AnyConnection, key: &str, undo: Option<&Undo>) -> sqlx::Result<()> {
    match undo {
        Some(undo) if undo.key == key => place(conn, undo).await,
        Some(_) | None => {
            sqlx::query("DELETE FROM automation_marks WHERE key = $1")
                .bind(key)
                .execute(conn)
                .await?;
            Ok(())
        }
    }
}

async fn place(conn: &mut AnyConnection, undo: &Undo) -> sqlx::Result<()> {
    let Undo {
        key,
        server,
        automation,
        record,
        cause,
        due_at,
    } = undo;
    let payload = serde_json::to_value(record).unwrap_or(Value::Null);
    let at = crate::db::db_now(&mut *conn).await?;
    let job: i64 = sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, payload, cause, due_at, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id")
        .bind(server)
        .bind(record.undo.user())
        .bind(automation)
        .bind(Kind::Undo.name())
        .bind(payload.to_string())
        .bind(cause.text())
        .bind(due_at)
        .bind(at)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)?;
    sqlx::query("INSERT INTO automation_marks(key, job_id, automation_id, server, at) VALUES($1, $2, $3, $4, $5) ON CONFLICT(key) DO UPDATE SET job_id = excluded.job_id, automation_id = excluded.automation_id, server = excluded.server, at = excluded.at")
        .bind(key)
        .bind(job)
        .bind(automation)
        .bind(server)
        .bind(at)
        .execute(conn)
        .await?;
    Ok(())
}

/// The decision that an undo job still owns its object: its marker was its own, and is now
/// gone on the undo's transaction. Only `take` makes one.
pub struct Taken(());

/// Takes the marker `key` if job `job` owns it, on the undo's transaction.
pub async fn take(conn: &mut AnyConnection, key: &str, job: i64) -> sqlx::Result<Option<Taken>> {
    let gone = sqlx::query("DELETE FROM automation_marks WHERE key = $1 AND job_id = $2")
        .bind(key)
        .bind(job)
        .execute(conn)
        .await?
        .rows_affected();
    Ok((gone == 1).then_some(Taken(())))
}

/// Deletes the markers whose job no longer exists.
pub async fn sweep(db: &Db) -> sqlx::Result<u64> {
    crate::db::delete_batched(
        db,
        "DELETE FROM automation_marks WHERE key IN (SELECT m.key FROM automation_marks m WHERE m.at < $1 AND NOT EXISTS(SELECT 1 FROM automation_jobs j WHERE j.id = m.job_id) LIMIT $2)",
        i64::MAX,
    )
    .await
}
