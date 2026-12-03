use std::collections::HashMap;

use sqlx::{AnyConnection, Row};

use crate::api::follows::{AutoPublish, PublishRight, Published, files};
use crate::api::{ApiError, Message, access::not_found, placeholders};
use crate::db::{Db, is_sqlite};

/// Serialize publishing with channel setting changes, message deletion and other publishers.
pub(crate) async fn lock<'a>(
    db: &'a Db,
    right: &PublishRight<'_>,
) -> Result<sqlx::Transaction<'a, sqlx::Any>, ApiError> {
    let mut tx = if is_sqlite(db) {
        db.begin_with("BEGIN IMMEDIATE").await?
    } else {
        db.begin().await?
    };
    let channel_sql = if is_sqlite(db) {
        "SELECT announce FROM channels WHERE id=$1"
    } else {
        "SELECT announce FROM channels WHERE id=$1 FOR SHARE"
    };
    let announcement: i64 = sqlx::query_scalar(channel_sql)
        .bind(right.channel().key())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    if announcement != 1 {
        return Err(crate::api::follows::not_announcement());
    }
    crate::db::messages::lock(db, &mut tx, right.message().key()).await?;
    Ok(tx)
}

async fn add(
    tx: &mut AnyConnection,
    id: i64,
    channel: i64,
    at: i64,
) -> Result<(Published, bool), ApiError> {
    let inserted = sqlx::query("INSERT INTO published_messages(message_id,server,channel_id,published_at) SELECT m.id,c.server,c.id,$3 FROM messages m JOIN channels c ON c.id=m.channel_id WHERE m.id=$1 AND c.id=$2 AND c.announce=1 AND m.thread_root_id IS NULL AND m.kind IN ('user','poll') ON CONFLICT(message_id) DO NOTHING")
        .bind(id).bind(channel).bind(at).execute(&mut *tx).await?.rows_affected() != 0;
    Ok((
        current(tx, id, channel).await?.ok_or_else(not_found)?,
        inserted,
    ))
}

pub(crate) async fn current(
    tx: &mut AnyConnection,
    id: i64,
    channel: i64,
) -> Result<Option<Published>, ApiError> {
    let Some(published_at) = sqlx::query_scalar(
        "SELECT published_at FROM published_messages WHERE message_id=$1 AND channel_id=$2",
    )
    .bind(id)
    .bind(channel)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let followers = crate::api::follows::subscriptions::follower_count(tx, channel).await?;
    Ok(Some(Published {
        id,
        published_at,
        followers,
    }))
}

pub(crate) async fn publish(
    tx: &mut AnyConnection,
    right: &PublishRight<'_>,
    at: i64,
) -> Result<(Published, bool), ApiError> {
    add(tx, right.message().key().id(), right.channel().id(), at).await
}

pub(crate) async fn finish_auto(
    tx: &mut AnyConnection,
    grant: AutoPublish,
    id: i64,
    at: i64,
) -> Result<i64, ApiError> {
    Ok(add(tx, id, grant.channel(), at).await?.0.published_at)
}

pub(crate) async fn unpublish(
    tx: &mut AnyConnection,
    right: &PublishRight<'_>,
) -> Result<(), ApiError> {
    if sqlx::query("DELETE FROM published_messages WHERE message_id=$1")
        .bind(right.message().key())
        .execute(tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(ApiError::invalid("This message isn't published", "id"));
    }
    Ok(())
}

/// Attach publication times to the channel rows that the caller has already cleared to read.
pub(crate) async fn attach(db: &Db, messages: &mut [Message]) -> Result<(), ApiError> {
    let ids: Vec<i64> = messages
        .iter()
        .filter(|m| m.channel_id.is_some() && m.thread_root_id.is_none())
        .map(|m| m.id)
        .collect();
    if ids.is_empty() {
        files::fill(messages, HashMap::new());
        return Ok(());
    }
    let sql = format!("SELECT m.id,p.published_at,x.message_id,f.hook_id,f.source_id,f.source_server_name,f.source_channel_name,f.published_at,{}
        FROM messages m LEFT JOIN published_messages p ON p.message_id=m.id
        LEFT JOIN missed_publications x ON x.message_id=m.id LEFT JOIN follow_copies f ON f.message_id=m.id {}
        WHERE m.id IN ({}) AND (p.message_id IS NOT NULL OR x.message_id IS NOT NULL OR f.id IS NOT NULL)",files::CARRIED_COLS,files::CARRIED_JOIN,placeholders(1,ids.len()));
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(id);
    }
    let mut found = HashMap::new();
    let mut carried = HashMap::new();
    for row in query.fetch_all(db).await? {
        if let Some(file) = files::Carried::read(&row, 8)? {
            carried.insert(row.try_get::<i64, _>(0)?, file);
        }
        let published: Option<i64> = row.try_get(1)?;
        let missed = row.try_get::<Option<i64>, _>(2)?.is_some();
        let followed = match row.try_get::<Option<i64>, _>(7)? {
            None => None,
            Some(at) => Some(crate::api::follows::MessageFollow {
                follow_id: row.try_get(3)?,
                source_id: row.try_get(4)?,
                server: row.try_get(5)?,
                channel: row.try_get(6)?,
                published_at: at,
            }),
        };
        found.insert(row.try_get::<i64, _>(0)?, (published, missed, followed));
    }
    for m in messages.iter_mut() {
        if let Some((p, missed, f)) = found.remove(&m.id) {
            m.published_at = p;
            m.publish_missed = missed;
            m.follow = f;
        }
    }
    files::fill(messages, carried);
    Ok(())
}

/// Materialize the current publication after a bus outage. The original's actual channel
/// and creation date keep the event behind the same history floor as a direct publish.
pub(crate) async fn publication_event(
    db: &Db,
    channel_id: i64,
    id: i64,
) -> Result<Option<crate::ws::WsEvent>, ApiError> {
    use crate::ws::WsEvent;
    let row = sqlx::query("SELECT c.server,m.created_at,p.published_at FROM messages m JOIN channels c ON c.id=m.channel_id LEFT JOIN published_messages p ON p.message_id=m.id WHERE m.id=$1 AND m.channel_id=$2 AND m.thread_root_id IS NULL")
        .bind(id).bind(channel_id).fetch_optional(db).await?;
    let Some(row) = row else { return Ok(None) };
    let server = row.try_get(0)?;
    let created_at = row.try_get(1)?;
    Ok(Some(match row.try_get(2)? {
        Some(published_at) => WsEvent::MessagePublished {
            server,
            channel_id,
            id,
            published_at,
            created_at,
        },
        None => WsEvent::MessageUnpublished {
            server,
            channel_id,
            id,
            created_at,
        },
    }))
}
