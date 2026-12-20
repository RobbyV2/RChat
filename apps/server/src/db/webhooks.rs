//! Webhooks of one server: the incoming ones that post into a channel, the outgoing ones that
//! receive its events, and the deliveries queued for them. Lists and new rows take the key of
//! their server or channel; the rest act on a webhook or message a keyed read named.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::access::keys::{ChannelKey, ServerKey};
use crate::api::placeholders;
use crate::db::{Db, LIVE_MESSAGE, is_sqlite};

/// The columns of an incoming webhook.
pub(crate) const HOOK_COLS: &str = "id, server, channel_id, name, avatar_kind, avatar_color, creator, creator_mentions, created_at, last_used_at, token_hash, kind";

use crate::crypt::secrets;

/// The columns of an outgoing webhook.
pub(crate) const OUT_COLS: &str =
    "id, name, url, events, creator, enabled, disabled_at, failures, created_at, disabled_reason";

/// The tables one source of deliveries keeps its webhooks and its queue in.
#[derive(Clone, Copy)]
pub(crate) struct Tables {
    deliveries: &'static str,
    hooks: &'static str,
    // The sealed secret's table and plain column (`crypt::secrets`).
    secret: (&'static str, &'static str),
}

impl Tables {
    pub(crate) fn hooks(self) -> &'static str {
        self.hooks
    }

    pub(crate) fn secret(self) -> (&'static str, &'static str) {
        self.secret
    }
}

pub(crate) const HOSTED: Tables = Tables {
    deliveries: "webhook_deliveries",
    hooks: "outgoing_webhooks",
    secret: (secrets::HOOK_TABLE, secrets::HOOK_COLUMN),
};

pub(crate) const PEER: Tables = Tables {
    deliveries: "p2p_out_deliveries",
    hooks: "p2p_out_hooks",
    secret: (secrets::OUT_HOOK_TABLE, secrets::OUT_HOOK_COLUMN),
};

/// The id, name and avatar of the webhooks among `ids` (at most 500) that still exist.
pub(crate) async fn shown(db: &Db, ids: &[i64]) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT id, name, avatar_kind, avatar_color FROM webhooks WHERE id IN ({})",
        placeholders(1, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(*id);
    }
    query.fetch_all(db).await
}

/// What the site, the server and the channel `channel` store for the incoming webhooks
/// switch: `None` when there is no such channel.
pub(crate) async fn incoming_switches(
    conn: &mut sqlx::AnyConnection,
    channel: i64,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT
      (SELECT value FROM settings WHERE key = 'incoming_webhooks'),
      (SELECT enabled FROM server_features WHERE server = c.server AND feature = 'incoming_webhooks'),
      (SELECT enabled FROM channel_features WHERE channel_id = c.id AND feature = 'incoming_webhooks')
      FROM channels c WHERE c.id = $1")
      .bind(channel).fetch_optional(conn).await
}

/// The incoming webhook `id`, on any server, for its token check.
pub(crate) async fn incoming(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!("SELECT {HOOK_COLS} FROM webhooks WHERE id = $1 AND kind='incoming'");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// The usernames and display names of the members of `server`.
pub(crate) async fn member_names(db: &Db, server: &str) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT u.username, u.display_name FROM members m JOIN users u ON u.username = m.username WHERE m.server = $1")
        .bind(server)
        .fetch_all(db)
        .await
}

/// The webhooks that post into the server's channels, oldest first.
pub(crate) async fn list(db: &Db, server: ServerKey<'_>) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT {HOOK_COLS} FROM webhooks WHERE server = $1 AND kind IN ('incoming','follow') ORDER BY id"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .fetch_all(db)
        .await
}

/// A new incoming webhook, and the caps it is stored within.
pub(crate) struct NewHook<'a> {
    pub(crate) name: &'a str,
    pub(crate) avatar_kind: &'a str,
    pub(crate) avatar_color: Option<&'a str>,
    pub(crate) token_hash: &'a str,
    pub(crate) creator: &'a str,
    pub(crate) creator_mentions: bool,
    pub(crate) at: i64,
    pub(crate) channel_max: i64,
    pub(crate) server_max: i64,
}

/// Stores the webhook for a channel of the server: its row, or `None` when the channel or the
/// server holds as many as it may.
pub(crate) async fn add(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    channel: ChannelKey<'_>,
    new: &NewHook<'_>,
) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!(
        "INSERT INTO webhooks(server, channel_id, name, avatar_kind, avatar_color, token_hash, creator, creator_mentions, created_at) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 WHERE (SELECT COUNT(*) FROM webhooks WHERE kind='incoming' AND channel_id = $2) < $10 AND (SELECT COUNT(*) FROM webhooks WHERE kind='incoming' AND server = $1) < $11 RETURNING {HOOK_COLS}"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(channel)
        .bind(new.name)
        .bind(new.avatar_kind)
        .bind(new.avatar_color)
        .bind(new.token_hash)
        .bind(new.creator)
        .bind(new.creator_mentions as i64)
        .bind(new.at)
        .bind(new.channel_max)
        .bind(new.server_max)
        .fetch_optional(&mut *conn)
        .await
}

/// The incoming webhooks of the channel.
pub(crate) async fn count_in(
    conn: &mut sqlx::AnyConnection,
    channel: ChannelKey<'_>,
) -> sqlx::Result<i64> {
    sqlx::query("SELECT COUNT(*) FROM webhooks WHERE kind='incoming' AND channel_id = $1")
        .bind(channel)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)
}

/// The webhook `id` of the server that posts into one of its channels.
pub(crate) async fn managed(
    db: &Db,
    server: ServerKey<'_>,
    id: i64,
) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!(
        "SELECT {HOOK_COLS} FROM webhooks WHERE id = $1 AND server = $2 AND kind IN ('incoming','follow')"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(server)
        .fetch_optional(db)
        .await
}

/// Who takes a webhook over with a change, and whether they may mention everyone.
#[derive(Clone, Copy)]
pub(crate) struct NewOwner<'a> {
    pub(crate) username: &'a str,
    pub(crate) mentions: bool,
}

/// A change to an incoming webhook.
pub(crate) struct HookEdit<'a> {
    pub(crate) name: &'a str,
    pub(crate) avatar_kind: &'a str,
    pub(crate) avatar_color: Option<&'a str>,
    pub(crate) channel: i64,
    pub(crate) channel_max: i64,
    /// The editor, who owns it from now on when `takes`.
    pub(crate) editor: NewOwner<'a>,
    pub(crate) takes: bool,
}

/// Writes the change to the webhook `id`, unless it moves to a channel that holds as many
/// webhooks as it may. The number of rows changed.
pub(crate) async fn update(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    edit: &HookEdit<'_>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE webhooks SET name = $1, avatar_kind = $2, avatar_color = $3, channel_id = $4, creator = CASE WHEN $7 <> 0 THEN $8 ELSE creator END, creator_mentions = CASE WHEN $7 <> 0 THEN $9 ELSE creator_mentions END WHERE id = $5 AND (channel_id = $4 OR (SELECT COUNT(*) FROM webhooks WHERE kind='incoming' AND channel_id = $4) < $6)")
        .bind(edit.name)
        .bind(edit.avatar_kind)
        .bind(edit.avatar_color)
        .bind(edit.channel)
        .bind(id)
        .bind(edit.channel_max)
        .bind(edit.takes as i64)
        .bind(edit.editor.username)
        .bind(edit.editor.mentions as i64)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Gives the webhook `id` a new token, and the `editor` as its owner when `takes`.
pub(crate) async fn set_token(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    token_hash: &str,
    editor: NewOwner<'_>,
    takes: bool,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE webhooks SET token_hash = $1, creator = CASE WHEN $3 <> 0 THEN $4 ELSE creator END, creator_mentions = CASE WHEN $3 <> 0 THEN $5 ELSE creator_mentions END WHERE id = $2")
        .bind(token_hash)
        .bind(id)
        .bind(takes as i64)
        .bind(editor.username)
        .bind(editor.mentions as i64)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn delete(conn: &mut sqlx::AnyConnection, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM webhooks WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Notes that the webhook `id` posted at `at`.
pub(crate) async fn touch(db: &Db, id: i64, at: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE webhooks SET last_used_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// The channel, thread, author and kind of the message `id` a webhook replies to, unless its
/// author is being deleted.
pub(crate) async fn quoted(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!(
        "SELECT m.channel_id, m.thread_root_id, m.author, m.kind FROM messages m WHERE m.id = $1 AND {}",
        LIVE_MESSAGE
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// The channel, thread and kind of the message `root` a webhook posts under, unless its author
/// is being deleted.
pub(crate) async fn thread_start(db: &Db, root: i64) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!(
        "SELECT m.channel_id, m.thread_root_id, m.kind FROM messages m WHERE m.id = $1 AND {}",
        LIVE_MESSAGE
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(root)
        .fetch_optional(db)
        .await
}

/// A message a webhook posted in its channel. Only `own_message` and `lock_own` make one.
pub(crate) struct OwnMessage(i64);

impl OwnMessage {
    pub(crate) fn id(&self) -> i64 {
        self.0
    }
}

/// The message `id` and its kind, when the webhook `hook` posted it in `channel`.
pub(crate) async fn own_message(
    db: &Db,
    hook: i64,
    channel: i64,
    id: i64,
) -> sqlx::Result<Option<(OwnMessage, String)>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT kind FROM messages m WHERE id = $1 AND webhook_id = $2 AND channel_id = $3 AND {LIVE_MESSAGE}"
    )))
        .bind(id)
        .bind(hook)
        .bind(channel)
        .fetch_optional(db)
        .await?
        .map(|r| Ok((OwnMessage(id), r.try_get(0)?)))
        .transpose()
}

/// Locks the message `id` the webhook `hook` posted in `channel`: its kind, file and whether
/// the file was removed.
pub(crate) async fn lock_own(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    hook: i64,
    channel: i64,
    id: i64,
) -> sqlx::Result<Option<(OwnMessage, AnyRow)>> {
    let read = format!(
        "SELECT kind, media_id, media_removed FROM messages m WHERE id = $1 AND channel_id = $2 AND webhook_id = $3 AND {LIVE_MESSAGE}"
    );
    let lock = if is_sqlite(db) { "" } else { " FOR UPDATE" };
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!("{read}{lock}")))
        .bind(id)
        .bind(channel)
        .bind(hook)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| (OwnMessage(id), r)))
}

/// The first message of the thread the message is in, if it is in one.
pub(crate) async fn thread_of(db: &Db, message: &OwnMessage) -> sqlx::Result<Option<i64>> {
    sqlx::query("SELECT thread_root_id FROM messages WHERE id = $1")
        .bind(message.0)
        .fetch_one(db)
        .await?
        .try_get(0)
}

pub(crate) async fn delete_own(db: &Db, message: OwnMessage) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(message.0)
        .execute(db)
        .await?;
    Ok(())
}

/// The outgoing webhooks of the server, oldest first.
pub(crate) async fn outgoing(db: &Db, server: ServerKey<'_>) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!("SELECT {OUT_COLS} FROM outgoing_webhooks WHERE server = $1 ORDER BY id");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .fetch_all(db)
        .await
}

/// A new outgoing webhook. `secret` is empty when its sealed record is stored instead.
pub(crate) struct NewOutgoing<'a> {
    pub(crate) name: &'a str,
    pub(crate) url: &'a str,
    pub(crate) events: &'a str,
    pub(crate) secret: &'a str,
    pub(crate) creator: &'a str,
    pub(crate) at: i64,
    pub(crate) max: i64,
}

/// Stores the outgoing webhook: its row, or `None` when the server holds `max` of them.
pub(crate) async fn add_outgoing(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    new: &NewOutgoing<'_>,
) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!(
        "INSERT INTO outgoing_webhooks(server, name, url, events, secret, creator, created_at) SELECT $1, $2, $3, $4, $5, $6, $7 WHERE (SELECT COUNT(*) FROM outgoing_webhooks WHERE server = $1) < $8 RETURNING {OUT_COLS}"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(new.name)
        .bind(new.url)
        .bind(new.events)
        .bind(new.secret)
        .bind(new.creator)
        .bind(new.at)
        .bind(new.max)
        .fetch_optional(&mut *conn)
        .await
}

/// Stores the sealed record of the secret of the outgoing webhook `id`.
pub(crate) async fn seal_secret(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    record: Vec<u8>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE outgoing_webhooks SET secret_sealed = $1 WHERE id = $2")
        .bind(record)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The outgoing webhook `id` of the server.
pub(crate) async fn managed_outgoing(
    db: &Db,
    server: ServerKey<'_>,
    id: i64,
) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!("SELECT {OUT_COLS} FROM outgoing_webhooks WHERE id = $1 AND server = $2");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(server)
        .fetch_optional(db)
        .await
}

/// What an edit of an outgoing webhook read before it decided.
pub(crate) struct Read<'a> {
    pub(crate) url: &'a str,
    pub(crate) events: &'a str,
    pub(crate) enabled: bool,
    pub(crate) owner: Option<&'a str>,
}

/// What an edit of an outgoing webhook writes.
pub(crate) struct Write<'a> {
    pub(crate) name: &'a str,
    pub(crate) url: &'a str,
    pub(crate) events: &'a str,
    pub(crate) enabled: bool,
    pub(crate) reset: bool,
    pub(crate) owner: Option<&'a str>,
}

/// Writes an edit unless another one changed the URL, events, switch or owner since `read`, so
/// a stale edit can never pair the old URL with a new owner's view. Whether it was written.
pub(crate) async fn write_outgoing(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    read: Read<'_>,
    write: Write<'_>,
) -> sqlx::Result<bool> {
    let Read {
        url: was_url,
        events: was_events,
        enabled: was_enabled,
        owner: was_owner,
    } = read;
    let Write {
        name,
        url,
        events,
        enabled,
        reset,
        owner,
    } = write;
    let done = sqlx::query("UPDATE outgoing_webhooks SET name = $1, url = $2, events = $3, enabled = $4, failures = CASE WHEN $5 <> 0 THEN 0 ELSE failures END, disabled_at = CASE WHEN $5 <> 0 THEN NULL ELSE disabled_at END, disabled_reason = CASE WHEN $5 <> 0 THEN NULL ELSE disabled_reason END, creator = CASE WHEN $7 <> 0 THEN $8 ELSE creator END WHERE id = $6 AND url = $9 AND events = $10 AND enabled = $11 AND COALESCE(creator, '') = $12")
        .bind(name)
        .bind(url)
        .bind(events)
        .bind(enabled as i64)
        .bind(reset as i64)
        .bind(id)
        .bind(owner.is_some() as i64)
        .bind(owner.unwrap_or_default())
        .bind(was_url)
        .bind(was_events)
        .bind(was_enabled as i64)
        .bind(was_owner.unwrap_or_default())
        .execute(&mut *conn)
        .await?
        .rows_affected();
    Ok(done == 1)
}

/// A new secret of an outgoing webhook: its sealed record, or the secret itself when no key
/// seals secrets.
pub(crate) enum NewSecret<'a> {
    Sealed(Vec<u8>),
    Plain(&'a str),
}

/// Who resets a secret, and the URL they read and the one they set.
pub(crate) struct SecretReset<'a> {
    pub(crate) takes: bool,
    pub(crate) by: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) url: &'a str,
    pub(crate) was_url: &'a str,
}

/// Stores the new secret of the outgoing webhook `id`, unless its owner or URL changed since
/// they were read. The number of rows changed.
pub(crate) async fn set_secret(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    secret: NewSecret<'_>,
    reset: &SecretReset<'_>,
) -> sqlx::Result<u64> {
    let sql = match secret {
        NewSecret::Sealed(_) => {
            "UPDATE outgoing_webhooks SET secret = '', secret_sealed = $1, creator = CASE WHEN $3 <> 0 THEN $4 ELSE creator END, url = $6 WHERE id = $2 AND COALESCE(creator, '') = $5 AND url = $7"
        }
        NewSecret::Plain(_) => {
            "UPDATE outgoing_webhooks SET secret = $1, secret_sealed = NULL, creator = CASE WHEN $3 <> 0 THEN $4 ELSE creator END, url = $6 WHERE id = $2 AND COALESCE(creator, '') = $5 AND url = $7"
        }
    };
    let wrote = sqlx::query(sql);
    let wrote = match secret {
        NewSecret::Sealed(record) => wrote.bind(record),
        NewSecret::Plain(secret) => wrote.bind(secret),
    };
    Ok(wrote
        .bind(id)
        .bind(reset.takes as i64)
        .bind(reset.by)
        .bind(reset.owner)
        .bind(reset.url)
        .bind(reset.was_url)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Deletes the outgoing webhook `id` and its deliveries.
pub(crate) async fn delete_outgoing(conn: &mut sqlx::AnyConnection, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM webhook_deliveries WHERE hook_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM outgoing_webhooks WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The last 50 deliveries of the webhook `hook`, newest first.
pub(crate) async fn delivery_log(db: &Db, tables: Tables, hook: i64) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT id, event, status, attempts, last_code, last_ms, last_error, created_at, next_at, finished_at FROM {} WHERE hook_id = $1 ORDER BY id DESC LIMIT 50",
        tables.deliveries
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(hook)
        .fetch_all(db)
        .await
}

/// Whether the message `id` exists and its author is not being deleted.
pub(crate) async fn message_exists(db: &Db, id: i64) -> sqlx::Result<bool> {
    let sql = format!(
        "SELECT 1 FROM messages m WHERE m.id = $1 AND {}",
        LIVE_MESSAGE
    );
    Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// A delivery to queue for an outgoing webhook.
pub(crate) struct NewDelivery<'a> {
    pub(crate) event: &'a str,
    pub(crate) payload: Option<&'a str>,
    pub(crate) status: &'a str,
    pub(crate) at: i64,
    pub(crate) error: Option<&'a str>,
    pub(crate) finished: Option<i64>,
    pub(crate) queue_max: i64,
}

/// Queues the delivery for the webhook `hook`: its id, or `None` when the queue is full.
pub(crate) async fn queue(
    conn: &mut sqlx::AnyConnection,
    hook: i64,
    new: &NewDelivery<'_>,
) -> sqlx::Result<Option<i64>> {
    sqlx::query("INSERT INTO webhook_deliveries(hook_id, event, payload, status, next_at, last_error, created_at, finished_at) SELECT $1, $2, $3, $4, $5, $6, $5, $7 WHERE (SELECT COUNT(*) FROM webhook_deliveries WHERE hook_id = $1 AND status = 'pending') < $8 RETURNING id")
        .bind(hook)
        .bind(new.event)
        .bind(new.payload)
        .bind(new.status)
        .bind(new.at)
        .bind(new.error)
        .bind(new.finished)
        .bind(new.queue_max)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// Stores the sealed record of the payload of the delivery `id`.
pub(crate) async fn seal_payload(
    conn: &mut sqlx::AnyConnection,
    tables: Tables,
    id: i64,
    record: Vec<u8>,
) -> sqlx::Result<()> {
    let Tables {
        deliveries,
        hooks: _,
        secret: _,
    } = tables;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {deliveries} SET payload_sealed = $1 WHERE id = $2"
    )))
    .bind(record)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Turns the outgoing webhook `hook` off for `reason`, unless it is off. The number of rows
/// changed.
pub(crate) async fn turn_off(db: &Db, hook: i64, at: i64, reason: &str) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE outgoing_webhooks SET enabled = 0, disabled_at = $2, disabled_reason = $3 WHERE id = $1 AND enabled <> 0")
        .bind(hook)
        .bind(at)
        .bind(reason)
        .execute(db)
        .await?
        .rows_affected())
}

/// The id, events and owner of the outgoing webhooks of `server` that are on.
pub(crate) async fn listening(db: &Db, server: &str) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT id, events, creator FROM outgoing_webhooks WHERE server = $1 AND enabled <> 0",
    )
    .bind(server)
    .fetch_all(db)
    .await
}

/// The pending delivery `id` with its webhook.
pub(crate) async fn pending(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT d.hook_id, d.payload, d.attempts, d.created_at, h.url, h.secret, h.enabled, h.server, h.creator, h.secret_sealed, d.payload_sealed FROM webhook_deliveries d JOIN outgoing_webhooks h ON h.id = d.hook_id WHERE d.id = $1 AND d.status = 'pending'")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Renames the event of the delivery `id`.
pub(crate) async fn set_event(db: &Db, id: i64, event: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE webhook_deliveries SET event = $1 WHERE id = $2")
        .bind(event)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// How the attempts at a delivery went so far.
pub(crate) struct Tried<'a> {
    pub(crate) attempts: i64,
    pub(crate) code: Option<i64>,
    pub(crate) ms: Option<i64>,
    pub(crate) error: Option<&'a str>,
}

/// How a delivery ended.
pub(crate) struct Ended<'a> {
    pub(crate) status: &'a str,
    pub(crate) tried: Tried<'a>,
    pub(crate) at: i64,
}

/// Leaves the delivery `id` pending until `next_at` after a failed attempt.
pub(crate) async fn retry_at(
    db: &Db,
    tables: Tables,
    id: i64,
    tried: &Tried<'_>,
    next_at: i64,
) -> sqlx::Result<()> {
    let sql = format!(
        "UPDATE {} SET attempts = $1, last_code = $2, last_ms = $3, last_error = $4, next_at = $5, claimed_at = 0 WHERE id = $6",
        tables.deliveries
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(tried.attempts)
        .bind(tried.code)
        .bind(tried.ms)
        .bind(tried.error)
        .bind(next_at)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// What a finished delivery does to its webhook's count of failures.
#[derive(Clone, Copy)]
pub(crate) enum Tally<'a> {
    /// A delivery arrived: the count starts over.
    Reset,
    /// A delivery failed for good: one more, and the webhook turns off for `reason` at
    /// `disable_after` of them.
    Failed { disable_after: i64, reason: &'a str },
    /// The count stays.
    Keep,
}

/// Ends the delivery `id` of the webhook `hook`, drops its payload, counts it and keeps the last
/// `kept` finished deliveries of the webhook. `true` when the count turned the webhook off.
pub(crate) async fn finish(
    db: &Db,
    tables: Tables,
    (id, hook): (i64, i64),
    ended: &Ended<'_>,
    tally: Tally<'_>,
    kept: i64,
) -> sqlx::Result<bool> {
    let Ended { status, tried, at } = ended;
    let Tables {
        deliveries,
        hooks,
        secret: _,
    } = tables;
    let run = |sql: String| sqlx::query(sqlx::AssertSqlSafe(sql));
    run(format!("UPDATE {deliveries} SET status = $1, attempts = $2, last_code = COALESCE($3, last_code), last_ms = COALESCE($4, last_ms), last_error = $5, payload = NULL, payload_sealed = NULL, finished_at = $6 WHERE id = $7"))
        .bind(*status)
        .bind(tried.attempts)
        .bind(tried.code)
        .bind(tried.ms)
        .bind(tried.error)
        .bind(*at)
        .bind(id)
        .execute(db)
        .await?;
    let mut turned_off = false;
    match tally {
        Tally::Reset => {
            run(format!("UPDATE {hooks} SET failures = 0 WHERE id = $1"))
                .bind(hook)
                .execute(db)
                .await?;
        }
        Tally::Failed {
            disable_after,
            reason,
        } => {
            let off = run(format!("UPDATE {hooks} SET failures = failures + 1, enabled = CASE WHEN failures + 1 >= $2 THEN 0 ELSE enabled END, disabled_at = CASE WHEN failures + 1 >= $2 AND enabled <> 0 THEN $3 ELSE disabled_at END, disabled_reason = CASE WHEN failures + 1 >= $2 AND enabled <> 0 THEN $4 ELSE disabled_reason END WHERE id = $1 RETURNING enabled"))
                .bind(hook)
                .bind(disable_after)
                .bind(*at)
                .bind(reason)
                .fetch_optional(db)
                .await?;
            turned_off = off.is_some_and(|r| r.try_get::<i64, _>(0).is_ok_and(|e| e == 0));
        }
        Tally::Keep => {}
    }
    run(format!("DELETE FROM {deliveries} WHERE hook_id = $1 AND status <> 'pending' AND id NOT IN (SELECT id FROM {deliveries} WHERE hook_id = $1 ORDER BY id DESC LIMIT $2)"))
        .bind(hook)
        .bind(kept)
        .execute(db)
        .await?;
    Ok(turned_off)
}

/// The destination must still be the enabled hook of this same server.
pub(crate) async fn enabled_owner(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    hook: i64,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT creator FROM outgoing_webhooks WHERE server=$1 AND id=$2 AND enabled=1 AND creator IS NOT NULL AND (' ' || events || ' ') LIKE '% automation.action %'")
        .bind(server).bind(hook).fetch_optional(conn).await
}

/// Persist the continuation with the queued row. Queue retention removes it by cascade.
pub(crate) async fn preserve_cause(
    conn: &mut sqlx::AnyConnection,
    delivery: i64,
    tag: &str,
    cause: &str,
    answers: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO webhook_causes(delivery_id, tag, cause, answers) VALUES($1, $2, $3, $4)",
    )
    .bind(delivery)
    .bind(tag)
    .bind(cause)
    .bind(answers)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn cause_tag(db: &Db, delivery: i64) -> sqlx::Result<Option<Vec<u8>>> {
    Ok(
        sqlx::query_scalar::<_, String>("SELECT tag FROM webhook_causes WHERE delivery_id=$1")
            .bind(delivery)
            .fetch_optional(db)
            .await?
            .and_then(|s| hex::decode(s).ok()),
    )
}

/// A delivery can come back before the sending task has received its HTTP response.
pub(crate) async fn returned_cause(
    db: &Db,
    server: &str,
    tag: &str,
) -> sqlx::Result<Option<(String, Option<String>)>> {
    sqlx::query_as("SELECT c.cause, c.answers FROM webhook_causes c JOIN webhook_deliveries d ON d.id=c.delivery_id JOIN outgoing_webhooks h ON h.id=d.hook_id WHERE c.tag=$1 AND h.server=$2 AND (d.claimed_at>0 OR d.attempts>0)")
        .bind(tag).bind(server).fetch_optional(db).await
}
