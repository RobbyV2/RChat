//! Private drafts and scheduled delivery. The draft is consumed by the same transaction
//! that fans out local copies and queues each remote delivery.

use super::{Db, SendInput, begin_write, check_input, deliver};
use sqlx::{AnyConnection, Row};

pub struct Draft {
    pub id: String,
    pub input: SendInput,
    pub parent: Option<String>,
    pub send_at: Option<i64>,
    pub updated_at: i64,
}

/// This account's message and Letter queues share SCHEDULED_PER_ACCOUNT.
/// Callers hold the users row while checking capacity and writing a new job.
pub(crate) async fn waiting(conn: &mut AnyConnection, username: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM scheduled_messages WHERE username=$1 AND status IN ('waiting','sending'))
              + (SELECT COUNT(*) FROM letter_drafts WHERE username=$1 AND send_at IS NOT NULL)",
    )
    .bind(username)
    .fetch_one(conn)
    .await
}

async fn check_account(conn: &mut AnyConnection, username: &str) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        crate::db::friends::lock_user(conn, username).await?;
    }
    let current = sqlx::query(
        "SELECT 1 FROM users WHERE username=$1 AND password_hash<>'!purging' AND suspended_at IS NULL
         AND NOT EXISTS(SELECT 1 FROM pending_purges WHERE kind IN ('user','ban') AND key=$1)",
    )
    .bind(username)
    .fetch_optional(conn)
    .await?;
    if current.is_none() {
        return Err(sqlx::Error::Protocol("schedule_disabled".into()));
    }
    Ok(())
}

pub async fn save(
    db: &Db,
    username: &str,
    draft: &Draft,
    previous: Option<i64>,
    cap: i64,
) -> sqlx::Result<()> {
    check_input(&draft.input).map_err(|e| sqlx::Error::Protocol(e.into()))?;
    let mut hosts = std::collections::BTreeSet::new();
    for addr in draft
        .input
        .to
        .iter()
        .chain(&draft.input.cc)
        .chain(&draft.input.bcc)
    {
        let Some((_, host)) = super::address_parts(addr).filter(|_| addr.chars().count() <= 320)
        else {
            return Err(sqlx::Error::Protocol("invalid recipient address".into()));
        };
        if let Some(host) = host {
            hosts.insert(host);
        }
    }
    if hosts.len() > 10 {
        return Err(sqlx::Error::Protocol("too_many_hosts".into()));
    }
    if !hosts.is_empty() && matches!(super::remote_mode(db).await?.as_str(), "off" | "0") {
        return Err(sqlx::Error::Protocol("remote_off".into()));
    }
    let data =
        serde_json::to_string(&draft.input).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let mut tx = begin_write(db).await?;
    check_account(&mut tx, username).await?;
    if !crate::api::access_profiles::letters_allowed(
        &mut tx,
        username,
        hosts.iter().map(String::as_str),
        !draft.input.files.is_empty(),
    )
    .await?
    {
        return Err(sqlx::Error::Protocol("letters_off".into()));
    }
    if let Some(parent) = draft.parent.as_deref() {
        let held = sqlx::query(
            "SELECT 1 FROM letter_box b WHERE b.username=$1 AND b.id=$2 AND b.hidden=0
            AND NOT EXISTS (SELECT 1 FROM letter_sealed WHERE id=b.id)",
        )
        .bind(username)
        .bind(parent)
        .fetch_optional(&mut *tx)
        .await?;
        if held.is_none() {
            return Err(sqlx::Error::Protocol(
                "parent is not held by this recipient".into(),
            ));
        }
    }
    // A pending Letter already occupies its slot. Resuming a paused Letter takes a new one.
    if cap != 0 && draft.send_at.is_some() && waiting(&mut tx, username).await? >= cap {
        let existing = sqlx::query(
            "SELECT 1 FROM letter_drafts WHERE username=$1 AND id=$2 AND updated_at=$3 AND send_at IS NOT NULL",
        )
        .bind(username)
        .bind(&draft.id)
        .bind(previous)
        .fetch_optional(&mut *tx)
        .await?;
        if existing.is_none() {
            return Err(sqlx::Error::Protocol("schedule_limit".into()));
        }
    }
    let changed = if let Some(old) = previous {
        sqlx::query(
            "UPDATE letter_drafts SET parent=$3,data=$4,send_at=$5,updated_at=$6
             WHERE id=$1 AND username=$2 AND updated_at=$7",
        )
        .bind(&draft.id)
        .bind(username)
        .bind(&draft.parent)
        .bind(data)
        .bind(draft.send_at)
        .bind(draft.updated_at)
        .bind(old)
        .execute(&mut *tx)
        .await?
    } else {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM letter_drafts WHERE username=$1")
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
        if count >= 100 {
            return Err(sqlx::Error::Protocol("draft_limit".into()));
        }
        sqlx::query(
            "INSERT INTO letter_drafts(id,username,parent,data,send_at,updated_at)
             VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(id) DO NOTHING",
        )
        .bind(&draft.id)
        .bind(username)
        .bind(&draft.parent)
        .bind(data)
        .bind(draft.send_at)
        .bind(draft.updated_at)
        .execute(&mut *tx)
        .await?
    };
    if changed.rows_affected() == 0 {
        return Err(sqlx::Error::Protocol("draft_changed".into()));
    }
    tx.commit().await
}

pub async fn list(db: &Db, username: &str) -> sqlx::Result<Vec<Draft>> {
    sqlx::query(
        "SELECT id,parent,data,send_at,updated_at FROM letter_drafts
        WHERE username=$1 ORDER BY COALESCE(send_at,0),id LIMIT 100",
    )
    .bind(username)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Draft {
            id: row.try_get("id")?,
            parent: row.try_get("parent")?,
            input: serde_json::from_str(&row.try_get::<String, _>("data")?)
                .map_err(|e| sqlx::Error::Protocol(e.to_string()))?,
            send_at: row.try_get("send_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    })
    .collect()
}

pub async fn delete(db: &Db, username: &str, id: &str, updated_at: i64) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM letter_drafts WHERE username=$1 AND id=$2 AND updated_at=$3")
            .bind(username)
            .bind(id)
            .bind(updated_at)
            .execute(db)
            .await?
            .rows_affected()
            != 0,
    )
}

pub(super) struct Due {
    id: String,
    username: String,
    updated_at: i64,
    send_at: i64,
    data: String,
    parent: Option<String>,
}

impl Due {
    pub(super) async fn take(&self, conn: &mut AnyConnection, now: i64) -> sqlx::Result<()> {
        if !crate::db::setting_on(&mut *conn, "letters").await?
            || !crate::db::setting_on(&mut *conn, "scheduled_messages").await?
        {
            return Err(sqlx::Error::Protocol("schedule_disabled".into()));
        }
        check_account(conn, &self.username).await?;
        let changed = sqlx::query(
            "DELETE FROM letter_drafts WHERE id=$1 AND username=$2 AND updated_at=$3
             AND send_at<=$4 AND data=$5 AND send_at=$6 AND COALESCE(parent,'')=COALESCE($7,'')",
        )
        .bind(&self.id)
        .bind(&self.username)
        .bind(self.updated_at)
        .bind(now)
        .bind(&self.data)
        .bind(self.send_at)
        .bind(&self.parent)
        .execute(conn)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(sqlx::Error::Protocol("draft_changed".into()));
        }
        Ok(())
    }

    async fn send(&self, db: &Db, now: i64) -> sqlx::Result<bool> {
        let result = match serde_json::from_str::<SendInput>(&self.data) {
            Ok(input) => {
                deliver(
                    db,
                    &self.username,
                    &input,
                    self.parent.as_deref(),
                    now,
                    Some(self),
                )
                .await
            }
            Err(_) => Err(sqlx::Error::Protocol("invalid draft".into())),
        };
        match result {
            Ok(_) => Ok(true),
            Err(sqlx::Error::Protocol(_)) => {
                // Preserve rejected drafts for editing. Never replace an edit or retry a
                // permanent refusal later when the person's permissions might differ.
                sqlx::query(
                    "UPDATE letter_drafts SET send_at=NULL,updated_at=updated_at+1
                    WHERE id=$1 AND username=$2 AND updated_at=$3 AND send_at<=$4 AND data=$5
                    AND send_at=$6 AND COALESCE(parent,'')=COALESCE($7,'')",
                )
                .bind(&self.id)
                .bind(&self.username)
                .bind(self.updated_at)
                .bind(now)
                .bind(&self.data)
                .bind(self.send_at)
                .bind(&self.parent)
                .execute(db)
                .await?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

async fn due(db: &Db, now: i64) -> sqlx::Result<Vec<Due>> {
    sqlx::query(
        "SELECT id,username,updated_at,send_at,data,parent FROM letter_drafts
         WHERE send_at <= $1 ORDER BY send_at,id LIMIT 50",
    )
    .bind(now)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Due {
            id: row.try_get("id")?,
            username: row.try_get("username")?,
            updated_at: row.try_get("updated_at")?,
            send_at: row.try_get("send_at")?,
            data: row.try_get("data")?,
            parent: row.try_get("parent")?,
        })
    })
    .collect()
}

pub(crate) async fn run_due(state: &crate::state::AppState) -> sqlx::Result<()> {
    let now = state.clock.unix();
    for draft in due(&state.db, now).await? {
        if let Err(e) = draft.send(&state.db, now).await {
            tracing::warn!("scheduled Letter delivery failed: {e}");
        }
        tokio::task::yield_now().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::each_db;
    use crate::db::{NewUser, letters};

    fn sample() -> Draft {
        Draft {
            id: "one".into(),
            input: SendInput {
                to: vec!["bob".into()],
                cc: vec![],
                bcc: vec!["carol".into()],
                subject: "Schedule".into(),
                body: "first".into(),
                files: vec![],
            },
            parent: None,
            send_at: Some(100),
            updated_at: 1,
        }
    }

    #[tokio::test]
    async fn only_the_current_private_revision_can_be_sent_or_canceled() {
        for (state, db) in each_db("letters_schedule").await {
            let pool = &state.db;
            for name in ["alice", "bob", "carol"] {
                NewUser::plain(name).add(pool).await;
            }
            let mut draft = sample();
            save(pool, "alice", &draft, None, 1).await.unwrap();
            assert!(list(pool, "bob").await.unwrap().is_empty());
            assert!(!delete(pool, "bob", &draft.id, 1).await.unwrap());
            assert!(due(pool, 99).await.unwrap().is_empty());
            let first = due(pool, 100).await.unwrap().pop().unwrap();
            draft.send_at = Some(110);
            draft.input.body = "edited".into();
            draft.updated_at = 2;
            save(pool, "alice", &draft, Some(1), 1).await.unwrap();
            assert!(!delete(pool, "alice", &draft.id, 1).await.unwrap());
            assert!(!first.send(pool, 120).await.unwrap());
            assert_eq!(list(pool, "alice").await.unwrap()[0].send_at, Some(110));
            let job = due(pool, 110).await.unwrap().pop().unwrap();
            let (a, b) = tokio::join!(job.send(pool, 110), job.send(pool, 111));
            assert_ne!(a.unwrap(), b.unwrap());
            assert!(list(pool, "alice").await.unwrap().is_empty());
            assert!(save(pool, "alice", &draft, Some(2), 1).await.is_err());
            let inbox = letters::list(pool, "bob", None, 10, 0, 112).await.unwrap();
            assert_eq!(inbox.len(), 1);
            assert_eq!(inbox[0].snippet, "edited");
            let cid = &inbox[0].cid;
            for name in ["alice", "bob", "carol"] {
                let view = letters::thread(pool, name, cid, 112)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(view.messages.len(), 1);
                if name == "alice" {
                    assert_eq!(view.messages[0].bcc, ["carol"]);
                } else {
                    assert!(
                        !serde_json::to_value(&view.messages[0])
                            .unwrap()
                            .as_object()
                            .unwrap()
                            .contains_key("bcc")
                    );
                }
            }

            // A queued reply can be canceled even after another worker read it.
            draft.id = "reply".into();
            draft.parent = Some(cid.clone());
            draft.send_at = Some(200);
            save(pool, "alice", &draft, None, 1).await.unwrap();
            let job = due(pool, 200).await.unwrap().pop().unwrap();
            assert!(
                delete(pool, "alice", &draft.id, draft.updated_at)
                    .await
                    .unwrap()
            );
            assert!(!job.send(pool, 201).await.unwrap());
            assert_eq!(
                letters::thread(pool, "bob", cid, 202)
                    .await
                    .unwrap()
                    .unwrap()
                    .messages
                    .len(),
                1
            );
            db.done(state).await;
        }
    }

    #[tokio::test]
    async fn a_paused_letter_only_counts_toward_the_queue_limit_when_resumed() {
        for (state, db) in each_db("letters_schedule_quota").await {
            let pool = &state.db;
            NewUser::plain("alice").add(pool).await;
            let mut draft = sample();
            draft.send_at = None;
            save(pool, "alice", &draft, None, 1).await.unwrap();
            sqlx::query(
                "INSERT INTO scheduled_messages(username,content,due_at,next_at,status,created_at,updated_at)
                 VALUES('alice','hello',100,100,'waiting',1,1)",
            )
            .execute(pool)
            .await
            .unwrap();
            draft.updated_at = 2;
            draft.send_at = Some(100);
            assert!(matches!(save(pool, "alice", &draft, Some(1), 1).await,
                Err(sqlx::Error::Protocol(reason)) if reason == "schedule_limit"));
            save(pool, "alice", &draft, Some(1), 0).await.unwrap();
            let mut conn = pool.acquire().await.unwrap();
            assert_eq!(waiting(&mut conn, "alice").await.unwrap(), 2);
            drop(conn);
            db.done(state).await;
        }
    }

    #[tokio::test]
    async fn ending_sessions_pauses_even_a_job_already_read_by_a_worker() {
        for (state, db) in each_db("letters_schedule_pause").await {
            let pool = &state.db;
            for name in ["alice", "bob", "carol"] {
                NewUser::plain(name).add(pool).await;
            }
            save(pool, "alice", &sample(), None, 1).await.unwrap();
            let job = due(pool, 100).await.unwrap().pop().unwrap();
            let mut tx = begin_write(pool).await.unwrap();
            crate::api::scheduled::pause_account(&mut tx, "alice", 100)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert!(!job.send(pool, 101).await.unwrap());
            let paused = list(pool, "alice").await.unwrap().pop().unwrap();
            assert_eq!(paused.send_at, None);
            assert!(paused.updated_at > job.updated_at);
            assert!(
                letters::list(pool, "bob", None, 10, 0, 102)
                    .await
                    .unwrap()
                    .is_empty()
            );
            db.done(state).await;
        }
    }

    #[tokio::test]
    async fn rejected_schedule_stays_editable_without_partial_delivery_or_automatic_retry() {
        for (state, db) in each_db("letters_schedule_refused").await {
            let pool = &state.db;
            for name in ["alice", "bob"] {
                NewUser::plain(name).add(pool).await;
            }
            let mut draft = sample();
            save(pool, "alice", &draft, None, 1).await.unwrap();
            let job = due(pool, 100).await.unwrap().pop().unwrap();
            assert!(!job.send(pool, 100).await.unwrap());
            assert!(due(pool, 101).await.unwrap().is_empty());
            let held = list(pool, "alice").await.unwrap().pop().unwrap();
            assert_eq!(held.send_at, None);
            assert_eq!(held.input.bcc, ["carol"]);
            assert!(
                letters::list(pool, "bob", None, 10, 0, 101)
                    .await
                    .unwrap()
                    .is_empty()
            );
            draft.input.bcc.clear();
            draft.updated_at = held.updated_at + 1;
            draft.send_at = Some(150);
            save(pool, "alice", &draft, Some(held.updated_at), 1)
                .await
                .unwrap();
            let job = due(pool, 150).await.unwrap().pop().unwrap();
            assert!(job.send(pool, 150).await.unwrap());
            assert_eq!(
                letters::list(pool, "bob", None, 10, 0, 151)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            db.done(state).await;
        }
    }
}
