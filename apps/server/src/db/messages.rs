//! Message reads by the place the gate resolved: each takes the key of a channel, thread or DM,
//! and leaves out expired messages and messages by accounts being deleted.

use sqlx::any::AnyRow;

use crate::api::access::keys::{ChannelKey, DmKey, MessageKey};
use crate::api::access::{
    DeleteRight, EditRight, HistoryFloor, PinRight, ReactRight, ReactionTarget, UnpinRight,
    VoteRight,
};
use crate::api::polls::BallotKey;
use crate::db::{Db, LIVE_MESSAGE};

pub(crate) const COLS: &str = concat!(
    "m.id, m.channel_id, m.dm_id, m.thread_root_id, m.author, m.content, ",
    crate::db::room_file_field!("media_id"),
    " AS media_id, ",
    crate::db::room_file_field!("media_filename"),
    " AS media_filename, m.media_removed, m.media_spoiler, m.created_at, (SELECT COUNT(*) FROM messages r WHERE r.thread_root_id = m.id AND ",
    crate::db::room_message_visible!("r"),
    " AND (r.expires_at IS NULL OR r.expires_at > (SELECT instant FROM message_clock))), m.media_kind, m.media_hoster, m.media_expires_at, COALESCE(m.media_size, (SELECT md.size FROM media md WHERE md.id = m.media_id)), m.media_mime, m.kind, m.call_answered_at, m.call_ended_at, m.call_outcome, m.reply_to, m.reply_mention, m.edited_at, CASE WHEN EXISTS(SELECT 1 FROM users fu WHERE fu.username = m.fwd_author AND fu.password_hash = '!purging') THEN NULL ELSE m.fwd_author END, m.fwd_created_at, m.fwd_source_id, m.fwd_origin, m.fwd_dropped, m.pinned_at / 1000, m.pin_message_id, (SELECT pm.created_at FROM messages pm WHERE pm.id = m.pin_message_id), m.media_sha256, m.call_kind, m.call_video, m.group_mentions, m.webhook_id, m.webhook_name, m.webhook_avatar, m.webhook_embeds, m.no_previews, m.media_alt, m.body, m.embeds_hidden, m.e2ee, m.expires_at, (SELECT ap.components FROM automation_posts ap WHERE ap.message_id = m.id), m.fwd_post_title"
);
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
                "m.channel_id = $1 AND m.thread_root_id IS NULL AND m.kind = 'user' AND m.expires_at IS NULL",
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
    let sql = format!("SELECT {COLS} FROM messages m WHERE m.id = $1 AND {LIVE_MESSAGE}");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(db)
        .await
}

/// Up to `limit` messages of `stream` on `span`'s side of `edge` that `floor` admits, oldest
/// first.
pub(crate) async fn slice(
    db: &Db,
    stream: Run<'_>,
    span: Span,
    edge: i64,
    floor: &HistoryFloor,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (cond, key) = stream.cond();
    let (bound, order) = match span {
        Span::Before => ("m.id < $2", "DESC"),
        Span::From => ("m.id >= $2", "ASC"),
        Span::After => ("m.id > $2", "ASC"),
    };
    let readable = HistoryFloor::sql("m.created_at", "m.author", 3);
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE {cond} AND {bound} AND {readable} AND {LIVE_MESSAGE} ORDER BY m.id {order} LIMIT $5"
    );
    let mut rows = floor
        .bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(key).bind(edge))
        .bind(limit)
        .fetch_all(db)
        .await?;
    if let Span::Before = span {
        rows.reverse();
    }
    Ok(rows)
}

/// A readable conversation with its thread replies.
#[derive(Clone, Copy)]
pub(crate) enum History<'a> {
    Channel { key: ChannelKey<'a>, notices: bool },
    Dm(DmKey<'a>),
}

/// Permanent messages, newest first. A reply requires a readable permanent root in the
/// same conversation, even when the viewer wrote the reply.
pub(crate) async fn history(
    db: &Db,
    _: &crate::api::access::switches::On<'_, rchat_settings::features::Bulk>,
    place: History<'_>,
    floor: &HistoryFloor,
    before: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (col, key, notices) = match place {
        History::Channel { key, notices } => ("channel_id", key.id(), notices),
        History::Dm(key) => ("dm_id", key.id(), true),
    };
    let filter = if notices {
        ""
    } else {
        " AND m.kind NOT IN ('join', 'leave')"
    };
    let readable = HistoryFloor::sql("m.created_at", "m.author", 3);
    let root = HistoryFloor::sql("r.created_at", "r.author", 3);
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE m.{col} = $1 AND m.id < $2
         AND m.expires_at IS NULL AND {readable} AND {LIVE_MESSAGE}{filter}
         AND (m.thread_root_id IS NULL OR EXISTS (
             SELECT 1 FROM messages r WHERE r.id = m.thread_root_id AND r.{col} = $1
             AND r.thread_root_id IS NULL AND r.kind IN ('user', 'poll')
             AND r.expires_at IS NULL AND {root}
             AND NOT EXISTS (SELECT 1 FROM users ru WHERE ru.username = r.author AND ru.password_hash = '!purging')))
         ORDER BY m.id DESC LIMIT $5"
    );
    floor
        .bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(key).bind(before))
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Pinned top-level messages of `place` that `floor` admits, newest pin first.
pub(crate) async fn pinned(
    db: &Db,
    place: Pinned<'_>,
    floor: &HistoryFloor,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (col, key) = match place {
        Pinned::Channel(key) => ("m.channel_id", key.id()),
        Pinned::Dm(key) => ("m.dm_id", key.id()),
    };
    let readable = HistoryFloor::sql("m.created_at", "m.author", 2);
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE {col} = $1 AND m.pinned_at IS NOT NULL AND m.thread_root_id IS NULL AND {readable} AND {LIVE_MESSAGE} ORDER BY m.pinned_at DESC, m.id DESC LIMIT $4"
    );
    floor
        .bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(key))
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Serializes changes to a resolved message. SQLite already holds a write transaction.
pub(crate) async fn lock(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    message: MessageKey<'_>,
) -> sqlx::Result<()> {
    if !crate::db::is_sqlite(db) {
        sqlx::query("SELECT id FROM messages WHERE id = $1 FOR NO KEY UPDATE")
            .bind(message)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(())
}

/// What an addition did while the message was locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reacted {
    Added,
    Already,
    Full,
}

/// A deleted message yields None. Decide whether a no-op was a retry or a full
/// message before another writer can remove the reaction.
pub(crate) async fn react(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    right: &ReactRight<'_>,
    emoji: &str,
    at: i64,
    max: i64,
) -> sqlx::Result<Option<Reacted>> {
    let message = right.target().message().key();
    let actor = &right.actor().username;
    lock(db, conn, message).await?;
    let added = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO reactions(message_id, username, emoji, created_at)
         SELECT m.id, $2, $3, $4 FROM messages m WHERE m.id = $1 AND {LIVE_MESSAGE}
         AND ((SELECT COUNT(DISTINCT r.emoji) FROM reactions r WHERE r.message_id = $1) < $5
         OR EXISTS(SELECT 1 FROM reactions r WHERE r.message_id = $1 AND r.emoji = $3))
         ON CONFLICT DO NOTHING"
    )))
    .bind(message)
    .bind(actor)
    .bind(emoji)
    .bind(at)
    .bind(max)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if added > 0 {
        return Ok(Some(Reacted::Added));
    }
    let existing: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT (SELECT COUNT(*) FROM reactions WHERE message_id = $1 AND username = $2 AND emoji = $3)
         FROM messages m WHERE m.id = $1 AND {LIVE_MESSAGE}"
    )))
    .bind(message)
    .bind(actor)
    .bind(emoji)
    .fetch_optional(conn)
    .await?;
    Ok(existing.map(|n| {
        if n == 0 {
            Reacted::Full
        } else {
            Reacted::Already
        }
    }))
}

/// Take back only the viewer's reaction. False when there was none.
pub(crate) async fn unreact(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    target: ReactionTarget<'_>,
    emoji: &str,
) -> sqlx::Result<bool> {
    let message = target.message().key();
    lock(db, conn, message).await?;
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM reactions WHERE message_id = $1 AND username = $2 AND emoji = $3
             AND EXISTS(SELECT 1 FROM messages m WHERE m.id = $1 AND {LIVE_MESSAGE})"
    )))
    .bind(message)
    .bind(&target.viewer().username)
    .bind(emoji)
    .execute(conn)
    .await?
    .rows_affected()
        > 0)
}

/// How many people reacted to the message with `emoji`.
pub(crate) async fn emoji_count(
    conn: &mut sqlx::AnyConnection,
    message: MessageKey<'_>,
    emoji: &str,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM reactions WHERE message_id = $1 AND emoji = $2")
        .bind(message)
        .bind(emoji)
        .fetch_one(&mut *conn)
        .await
}

/// What a pin did.
pub(crate) enum Pinning {
    Pinned,
    Already,
    Full,
}

/// Pins the message unless its channel or DM already holds `max` pins. Locks the place first
/// on Postgres, so the cap holds under concurrent pins.
pub(crate) async fn pin(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    right: &PinRight<'_>,
    by: &str,
    at: i64,
    max: i64,
) -> sqlx::Result<Pinning> {
    let message = right.message();
    let scope = message.scope();
    let (column, lock, key) = match (scope.channel_id(), scope.dm_id()) {
        (Some(key), _) => (
            "channel_id",
            "SELECT id FROM channels WHERE id = $1 FOR NO KEY UPDATE",
            key,
        ),
        (None, Some(key)) => (
            "dm_id",
            "SELECT id FROM dms WHERE id = $1 FOR NO KEY UPDATE",
            key,
        ),
        (None, None) => return Ok(Pinning::Full),
    };
    if !crate::db::is_sqlite(db) {
        sqlx::query(lock)
            .bind(key)
            .fetch_optional(&mut *conn)
            .await?;
    }
    let sql = format!(
        "UPDATE messages SET pinned_at = $2, pinned_by = $3 WHERE id = $1 AND pinned_at IS NULL AND (expires_at IS NULL OR expires_at > (SELECT instant FROM message_clock)) AND (SELECT COUNT(*) FROM messages p WHERE p.{column} = $4 AND p.pinned_at IS NOT NULL AND (p.expires_at IS NULL OR p.expires_at > (SELECT instant FROM message_clock))) < $5"
    );
    let pinned = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(message.key())
        .bind(at)
        .bind(by)
        .bind(key)
        .bind(max)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        > 0;
    if pinned {
        return Ok(Pinning::Pinned);
    }
    let already = sqlx::query("SELECT 1 FROM messages WHERE id = $1 AND pinned_at IS NOT NULL AND (expires_at IS NULL OR expires_at > (SELECT instant FROM message_clock))")
        .bind(message.key())
        .fetch_optional(&mut *conn)
        .await?
        .is_some();
    Ok(match already {
        true => Pinning::Already,
        false => Pinning::Full,
    })
}

/// Adds the pin notice for a pinned message unless it got one after `since`; its id when added.
pub(crate) async fn pin_notice(
    conn: &mut sqlx::AnyConnection,
    right: &PinRight<'_>,
    by: &str,
    at: i64,
    since: i64,
) -> sqlx::Result<Option<i64>> {
    let message = right.message();
    let scope = message.scope();
    sqlx::query_scalar(
        "INSERT INTO messages(channel_id, dm_id, author, content, kind, pin_message_id, created_at, expires_at) SELECT $1, $2, $3, '', 'pin', $4, $5, $7 WHERE NOT EXISTS(SELECT 1 FROM messages n WHERE n.pin_message_id = $4 AND n.kind = 'pin' AND n.created_at > $6) RETURNING id",
    )
    .bind(scope.channel_id())
    .bind(scope.dm_id())
    .bind(by)
    .bind(message.key())
    .bind(at)
    .bind(since)
    .bind(scope.expires_at())
    .fetch_optional(&mut *conn)
    .await
}

/// Unpins the message. `false` when it was not pinned.
pub(crate) async fn unpin(
    conn: &mut sqlx::AnyConnection,
    right: &UnpinRight<'_>,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "UPDATE messages SET pinned_at = NULL, pinned_by = NULL WHERE id = $1 AND pinned_at IS NOT NULL",
    )
    .bind(right.message().key())
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0)
}

/// Deletes the message.
pub(crate) async fn delete(
    conn: &mut sqlx::AnyConnection,
    right: DeleteRight<'_>,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(right.message().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Deletes message `id` when `delete`'s member wrote it in a channel of its server. False when
/// it is not there.
pub(crate) async fn delete_of(
    conn: &mut sqlx::AnyConnection,
    delete: &crate::api::access::grants::Acting<crate::api::access::grants::DeleteMessages>,
    id: i64,
) -> sqlx::Result<bool> {
    Ok(sqlx::query("DELETE FROM messages WHERE id = $1 AND author = $2 AND channel_id IN (SELECT id FROM channels WHERE server = $3)")
        .bind(id)
        .bind(delete.target())
        .bind(delete.server())
        .execute(&mut *conn)
        .await?
        .rows_affected()
        > 0)
}

/// The kind, removed-file flag and forward source of a message about to be edited.
pub(crate) async fn edit_facts(db: &Db, right: &EditRight<'_>) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT kind, media_removed, fwd_source_id FROM messages WHERE id = $1")
        .bind(right.message().key())
        .fetch_optional(db)
        .await
}

/// Hiding link previews takes the same right as removing a card. Restoring them takes the
/// author's right to edit the message.
pub(crate) enum PreviewChange<'a> {
    Hide(DeleteRight<'a>),
    Show(EditRight<'a>),
}

pub(crate) async fn change_previews(db: &Db, change: PreviewChange<'_>) -> sqlx::Result<bool> {
    let (message, hidden) = match &change {
        PreviewChange::Hide(right) => (right.message(), 1_i64),
        PreviewChange::Show(right) => (right.message(), 0_i64),
    };
    sqlx::query("UPDATE messages SET embeds_hidden = $1 WHERE id = $2 AND embeds_hidden <> $1")
        .bind(hidden)
        .bind(message.key())
        .execute(db)
        .await
        .map(|r| r.rows_affected() != 0)
}

pub(crate) async fn option_ids(
    conn: &mut sqlx::AnyConnection,
    right: &VoteRight<'_>,
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT id FROM poll_options WHERE message_id = $1 ORDER BY position, id")
        .bind(right.message().key())
        .fetch_all(conn)
        .await
}

/// The options and values `voter` chose in the poll, by value then option.
pub(crate) async fn ballot(
    conn: &mut sqlx::AnyConnection,
    voter: &BallotKey<'_>,
) -> sqlx::Result<Vec<(i64, i64)>> {
    sqlx::query_as(
        "SELECT option_id, value FROM poll_votes WHERE message_id = $1 AND voter = $2 ORDER BY value, option_id",
    )
    .bind(voter.message())
    .bind(voter.key())
    .fetch_all(&mut *conn)
    .await
}

/// Replaces `voter`'s votes in the poll with `choices` (option and value), stamped `at`.
pub(crate) async fn cast(
    conn: &mut sqlx::AnyConnection,
    voter: &BallotKey<'_>,
    choices: &[(i64, i64)],
    at: i64,
) -> sqlx::Result<()> {
    let message = voter.message();
    sqlx::query("DELETE FROM poll_votes WHERE message_id = $1 AND voter = $2")
        .bind(message)
        .bind(voter.key())
        .execute(&mut *conn)
        .await?;
    for (option, value) in choices {
        sqlx::query("INSERT INTO poll_votes(message_id, voter, option_id, value, created_at) VALUES($1, $2, $3, $4, $5)")
            .bind(message)
            .bind(voter.key())
            .bind(*option)
            .bind(*value)
            .bind(at)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Takes back `voter`'s votes in the poll. `false` when there were none.
pub(crate) async fn retract(
    conn: &mut sqlx::AnyConnection,
    voter: &BallotKey<'_>,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM poll_votes WHERE message_id = $1 AND voter = $2")
            .bind(voter.message())
            .bind(voter.key())
            .execute(&mut *conn)
            .await?
            .rows_affected()
            > 0,
    )
}

/// Lets a multiple-choice poll take one more choice, for the option just added.
pub(crate) async fn widen(
    conn: &mut sqlx::AnyConnection,
    right: &VoteRight<'_>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE polls SET max_choices = max_choices + 1 WHERE message_id = $1")
        .bind(right.message().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}
