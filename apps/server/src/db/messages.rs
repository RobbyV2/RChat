//! Message reads by the place the gate resolved: each takes the key of a channel, thread or DM,
//! and leaves out messages by accounts being deleted.

use sqlx::any::AnyRow;

use crate::api::access::keys::{ChannelKey, DmKey, MessageKey};
use crate::db::{Db, LIVE_AUTHOR};

pub(crate) const COLS: &str = "m.id, m.channel_id, m.dm_id, m.thread_root_id, m.author, m.content, m.media_id, m.media_filename, m.media_removed, m.media_spoiler, m.created_at, (SELECT COUNT(*) FROM messages r WHERE r.thread_root_id = m.id), m.media_kind, m.media_hoster, m.media_expires_at, COALESCE(m.media_size, (SELECT md.size FROM media md WHERE md.id = m.media_id)), m.media_mime, m.kind, m.call_answered_at, m.call_ended_at, m.call_outcome, m.reply_to, m.reply_mention, m.edited_at, CASE WHEN EXISTS(SELECT 1 FROM users fu WHERE fu.username = m.fwd_author AND fu.password_hash = '!purging') THEN NULL ELSE m.fwd_author END, m.fwd_created_at, m.fwd_source_id, m.fwd_origin, m.fwd_dropped, m.pinned_at / 1000, m.pin_message_id, (SELECT pm.created_at FROM messages pm WHERE pm.id = m.pin_message_id), m.media_sha256, m.call_kind, m.call_video, m.group_mentions, m.webhook_id, m.webhook_name, m.webhook_avatar, m.webhook_embeds, m.no_previews, m.media_alt, m.body";
/// A run of messages in one place, read in id order.
#[derive(Clone, Copy)]
pub(crate) enum Run<'a> {
    /// Top-level messages of a channel, with or without join and leave notices.
    Channel { key: ChannelKey<'a>, notices: bool },
    /// Top-level messages people wrote in a channel.
    Said(ChannelKey<'a>),
    /// Replies in a thread.
    Thread(MessageKey<'a>),
    /// Top-level messages of a DM.
    Dm(DmKey<'a>),
}

impl Run<'_> {
    fn cond(self) -> (&'static str, i64) {
        match self {
            Run::Channel { key, notices: true } => {
                ("m.channel_id = $1 AND m.thread_root_id IS NULL", key.id())
            }
            Run::Channel {
                key,
                notices: false,
            } => (
                "m.channel_id = $1 AND m.thread_root_id IS NULL AND m.kind NOT IN ('join', 'leave')",
                key.id(),
            ),
            Run::Said(key) => (
                "m.channel_id = $1 AND m.thread_root_id IS NULL AND m.kind = 'user'",
                key.id(),
            ),
            Run::Thread(key) => ("m.thread_root_id = $1", key.id()),
            Run::Dm(key) => ("m.dm_id = $1 AND m.thread_root_id IS NULL", key.id()),
        }
    }
}

/// Which side of `edge` a slice reads.
#[derive(Clone, Copy)]
pub(crate) enum Span {
    Before,
    From,
    After,
}

/// The place whose pins are listed.
#[derive(Clone, Copy)]
pub(crate) enum Pinned<'a> {
    Channel(ChannelKey<'a>),
    Dm(DmKey<'a>),
}

/// One message by id, with no access check.
pub(crate) async fn one(db: &Db, id: i64) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!("SELECT {COLS} FROM messages m WHERE m.id = $1 AND {LIVE_AUTHOR}");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(db)
        .await
}

/// Up to `limit` messages of `stream` on `span`'s side of `edge`, sent at or after `min_ts`,
/// oldest first.
pub(crate) async fn slice(
    db: &Db,
    stream: Run<'_>,
    span: Span,
    edge: i64,
    min_ts: Option<i64>,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (cond, key) = stream.cond();
    let (bound, order) = match span {
        Span::Before => ("m.id < $2", "DESC"),
        Span::From => ("m.id >= $2", "ASC"),
        Span::After => ("m.id > $2", "ASC"),
    };
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE {cond} AND {bound} AND m.created_at >= $3 AND {LIVE_AUTHOR} ORDER BY m.id {order} LIMIT $4"
    );
    let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(key)
        .bind(edge)
        .bind(min_ts.unwrap_or(i64::MIN))
        .bind(limit)
        .fetch_all(db)
        .await?;
    if let Span::Before = span {
        rows.reverse();
    }
    Ok(rows)
}

/// Pinned top-level messages of `place` sent at or after `floor`, newest pin first.
pub(crate) async fn pinned(
    db: &Db,
    place: Pinned<'_>,
    floor: Option<i64>,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (col, key) = match place {
        Pinned::Channel(key) => ("m.channel_id", key.id()),
        Pinned::Dm(key) => ("m.dm_id", key.id()),
    };
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE {col} = $1 AND m.pinned_at IS NOT NULL AND m.thread_root_id IS NULL AND m.created_at >= $2 AND {LIVE_AUTHOR} ORDER BY m.pinned_at DESC, m.id DESC LIMIT $3"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(key)
        .bind(floor.unwrap_or(i64::MIN))
        .bind(limit)
        .fetch_all(db)
        .await
}
