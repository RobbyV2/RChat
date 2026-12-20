//! One slot per target and minute. The slot contains no message or report text.
//! The destination stores the card body using its own sealing policy.
use rchat_automation::budget::{Gathered, Gatherer, RUN_IDS};
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Row};

use super::exec::Acts;
use crate::state::AppState;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub id: i64,
    pub summary: bool,
}

/// Keep different destinations separate. In particular, evidence for two channels must
/// never become visible to a moderator who can see just one of them.
pub(crate) async fn reserve(
    state: &AppState,
    by: &Acts,
    server: &str,
    audience: &str,
    target: &str,
    at: i64,
) -> sqlx::Result<Slot> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    if !crate::db::is_sqlite(&state.db) {
        sqlx::query("SELECT id FROM automations WHERE id=$1 FOR NO KEY UPDATE")
            .bind(by.id())
            .fetch_one(&mut *tx)
            .await?;
    }
    let minute = at.div_euclid(60);
    let target = hex::encode(Sha256::digest(format!("{}:{minute}:{target}", by.id())));
    let known = sqlx::query("SELECT id FROM automation_cards WHERE automation_id=$1 AND minute=$2 AND audience=$3 AND target=$4")
        .bind(by.id()).bind(minute).bind(audience).bind(&target)
        .fetch_optional(&mut *tx).await?;
    let made: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM automation_cards WHERE automation_id=$1 AND minute=$2 AND target <> ''")
        .bind(by.id()).bind(minute).fetch_one(&mut *tx).await?;
    let limit = state.limits.automation_cards_per_minute as u64;
    let summary = Gatherer::route(made as u64, known.is_some(), limit) == Gathered::Summarized;
    let id = match known {
        Some(row) => row.try_get(0)?,
        None => sqlx::query_scalar("INSERT INTO automation_cards(automation_id, server, minute, audience, target, updated_at) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(automation_id,minute,audience,target) DO UPDATE SET updated_at=excluded.updated_at RETURNING id")
            .bind(by.id()).bind(server).bind(minute).bind(audience)
            .bind(if summary { "" } else { &target }).bind(state.clock.unix())
            .fetch_one(&mut *tx).await?,
    };
    tx.commit().await?;
    Ok(Slot { id, summary })
}

pub(crate) struct Added {
    pub count: u64,
    pub message: Option<i64>,
    pub report: Option<i64>,
}

impl Slot {
    /// Attach the first post on the same transaction as its effect. A second writer
    /// loses the creation race and joins the winning message instead.
    pub(super) async fn attach(
        self,
        conn: &mut AnyConnection,
        message: i64,
        entry: &str,
        at: i64,
    ) -> sqlx::Result<bool> {
        let changed = sqlx::query("UPDATE automation_cards SET message_id=$2, count=1, ids=$3, updated_at=$4 WHERE id=$1 AND count=0")
            .bind(self.id).bind(message).bind(serde_json::json!([entry]).to_string()).bind(at)
            .execute(conn).await?;
        Ok(changed.rows_affected() == 1)
    }

    /// The caller commits together with its effect and the updated message or report.
    pub(crate) async fn add(
        self,
        conn: &mut AnyConnection,
        entry: &str,
        at: i64,
    ) -> sqlx::Result<Added> {
        let row = sqlx::query("UPDATE automation_cards SET count=count+1, updated_at=$2 WHERE id=$1 RETURNING count, ids, message_id, report_id")
            .bind(self.id).bind(at).fetch_one(&mut *conn).await?;
        let count: i64 = row.try_get(0)?;
        if count <= RUN_IDS as i64 {
            let mut ids: Vec<String> = serde_json::from_str(&row.try_get::<String, _>(1)?)
                .map_err(|e| sqlx::Error::Decode(e.into()))?;
            ids.push(entry.to_owned());
            sqlx::query("UPDATE automation_cards SET ids=$2 WHERE id=$1")
                .bind(self.id)
                .bind(serde_json::json!(ids).to_string())
                .execute(&mut *conn)
                .await?;
        }
        Ok(Added {
            count: count as u64,
            message: row.try_get(2)?,
            report: row.try_get(3)?,
        })
    }
}
