use std::collections::BTreeSet;

use sqlx::{AnyConnection, Row, Transaction};

use crate::api::ApiError;
use crate::api::audit::{self, Action, Actor, Details, Entry, Target, TargetKind};
use crate::db::{Db, is_sqlite};
use crate::state::AppState;
use crate::ws::WsEvent;

/// Minted when an automatic transition actually ends a subscription in the same transaction.
pub(in crate::api) struct EndedFollow(());

async fn begin(db: &Db) -> sqlx::Result<Transaction<'_, sqlx::Any>> {
    if is_sqlite(db) {
        db.begin_with("BEGIN IMMEDIATE").await
    } else {
        db.begin().await
    }
}

/// End only rows whose source disappeared or stopped publishing. Return the receiving
/// channels to notify after commit. Repeating the sweep or disabling twice adds no audit rows.
pub(in crate::api) async fn end_source(
    conn: &mut AnyConnection,
    source: Option<i64>,
    at: i64,
) -> Result<BTreeSet<i64>, ApiError> {
    let mut destinations = BTreeSet::new();
    let reason = if source.is_some() {
        "not_announcement"
    } else {
        "source_deleted"
    };
    loop {
        let condition = if source.is_some() {
            "f.source_channel_id=$1"
        } else {
            "f.source_channel_id IS NULL"
        };
        let sql=format!("SELECT f.hook_id,f.server,f.source_server_name,f.source_channel_name,h.channel_id FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id
            WHERE {condition} AND f.ended_at IS NULL ORDER BY f.hook_id LIMIT 50");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(ch) = source {
            query = query.bind(ch);
        }
        let rows = query.fetch_all(&mut *conn).await?;
        let len = rows.len();
        for row in rows {
            let hook: i64 = row.try_get(0)?;
            let changed=sqlx::query("UPDATE channel_follows SET ended_at=$1,ended_reason=$2 WHERE hook_id=$3 AND ended_at IS NULL")
                .bind(at).bind(reason).bind(hook).execute(&mut *conn).await?.rows_affected();
            if changed == 0 {
                continue;
            }
            let who = Actor::ended_follow(&EndedFollow(()));
            let name: String = row.try_get(3)?;
            let details = Details::new()
                .set("reason", reason)
                .set("source_server", row.try_get::<String, _>(2)?)
                .set("source_channel", name.clone());
            let entry = Entry::new(&row.try_get::<String, _>(1)?, &who, Action::FollowEnd)
                .target(Target::with_id(TargetKind::Webhook, hook, Some(&name)))
                .details(details);
            audit::record(&mut *conn, entry).await?;
            destinations.insert(row.try_get(4)?);
        }
        if source.is_none() || len < 50 {
            break;
        }
    }
    Ok(destinations)
}

pub(in crate::api) async fn changed_channels(
    state: &AppState,
    source: Option<i64>,
    channels: BTreeSet<i64>,
) -> Result<(), ApiError> {
    if let Some(id) = source {
        super::changed(state, Some(id), None).await?;
    }
    for (index, id) in channels.into_iter().enumerate() {
        super::changed(state, None, Some(id)).await?;
        if index % 50 == 49 {
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

/// A deletion, including a bulk purge or withdrawal, clears the original link by foreign
/// key. Only this exact orphan can delete its destination row, even across competing jobs.
pub(crate) async fn sweep(state: &AppState) -> Result<usize, ApiError> {
    let pending:i64=sqlx::query_scalar("SELECT CASE WHEN EXISTS (SELECT 1 FROM follow_copies WHERE source_id IS NULL) OR EXISTS (SELECT 1 FROM channel_follows WHERE source_channel_id IS NULL AND ended_at IS NULL) THEN CAST(1 AS BIGINT) ELSE CAST(0 AS BIGINT) END").fetch_one(&state.db).await?;
    if pending == 0 {
        return Ok(0);
    }
    let mut tx = begin(&state.db).await?;
    let gone=sqlx::query("SELECT f.id,f.message_id,f.server,m.channel_id FROM follow_copies f LEFT JOIN messages m ON m.id=f.message_id WHERE f.source_id IS NULL ORDER BY f.id LIMIT 50")
        .fetch_all(&mut *tx).await?;
    let mut events = Vec::new();
    for row in gone {
        let link: i64 = row.try_get(0)?;
        if let (Some(id), Some(ch)) = (
            row.try_get::<Option<i64>, _>(1)?,
            row.try_get::<Option<i64>, _>(3)?,
        ) {
            let n=sqlx::query("DELETE FROM messages WHERE id=$1 AND EXISTS (SELECT 1 FROM follow_copies WHERE id=$2 AND message_id=$1 AND source_id IS NULL)")
                .bind(id).bind(link).execute(&mut *tx).await?.rows_affected();
            if n != 0 {
                events.push(WsEvent::MessageDeleted {
                    server: Some(row.try_get(2)?),
                    channel_id: Some(ch),
                    dm_id: None,
                    dm_users: None,
                    id,
                    thread_root_id: None,
                    notice: Some(false),
                });
            }
        }
        sqlx::query(
            "DELETE FROM follow_copies WHERE id=$1 AND source_id IS NULL AND message_id IS NULL",
        )
        .bind(link)
        .execute(&mut *tx)
        .await?;
    }
    let channels = end_source(&mut tx, None, state.clock.unix()).await?;
    tx.commit().await?;
    let removed = events.len();
    for event in events {
        state.hub.broadcast(event);
    }
    changed_channels(state, None, channels).await?;
    Ok(removed)
}
