//! Uploaded files: their rows, the chunks of the ones kept in the database, and what messages
//! show of them. Each statement acts on the file whose id it takes; removing a file from a
//! message takes the right to delete that message.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::access::DeleteRight;
use crate::api::placeholders;
use crate::crypt::media::{Facts, MediaKey};
use crate::db::Db;

// Both queries bind the billed account, current time and default TTL first.
// Time a server adds past the default TTL counts against that server. Keep
// separate sums so each charge uses its own index.
macro_rules! account_media {
    () => {
        "(SELECT COALESCE(SUM(size), 0) FROM media WHERE uploader = $1
            AND uploaded_at > $2 - $3 AND (ttl IS NULL OR ttl = 0 OR ttl >= $3 OR uploaded_at + ttl > $2))
        + (SELECT COALESCE(SUM(size), 0) FROM media WHERE charged_to = $1 AND (uploader IS NULL OR uploader <> $1)
            AND uploaded_at > $2 - $3 AND (ttl IS NULL OR ttl = 0 OR ttl >= $3 OR uploaded_at + ttl > $2))"
    };
}

// Preflight, reservations and conditional inserts must agree, including
// while a pin is still being published. Deleting the grant releases space.
macro_rules! account_reserved {
    () => {
        concat!(
            account_media!(),
            " + (SELECT COALESCE(SUM(padded_size), 0) FROM media_ipfs_pins
                 WHERE uid = (SELECT uid FROM users WHERE username = $1))"
        )
    };
}

/// Originals only, for callers that account for pinned ciphertext separately.
pub(crate) const ACCOUNT_USED: &str = concat!("SELECT CAST(", account_media!(), " AS BIGINT)");
/// All bytes currently charged to the account.
pub(crate) const ACCOUNT_RESERVED: &str =
    concat!("SELECT CAST(", account_reserved!(), " AS BIGINT)");
/// The files of a server's webhooks, counted for the same time (`idx_media_charged_server`).
pub(crate) const HOOKS_USED: &str = "SELECT CAST(COALESCE(SUM(size), 0) AS BIGINT) FROM media WHERE charged_server = $1 AND uploaded_at > $2 - $3 AND (ttl IS NULL OR ttl = 0 OR ttl >= $3 OR uploaded_at + ttl > $2)";
/// Check both the account and shared webhook budgets in the insert.
pub(crate) const STORE: &str = concat!(
    "INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at, charged_to, charged_server)
     SELECT $4, $5, $6, $7, NULL, $8, $2, $10, $11 WHERE $9 = 0 OR (",
    account_reserved!(),
    " + $7 <= $9 AND ($11 IS NULL OR (SELECT COALESCE(SUM(size), 0) FROM media
       WHERE charged_server = $11 AND uploaded_at > $2 - $3
       AND (ttl IS NULL OR ttl = 0 OR ttl >= $3 OR uploaded_at + ttl > $2)) + $7 <= $9))"
);

/// Whose stored bytes a budget counts.
#[derive(Clone, Copy)]
pub(crate) enum Counted {
    /// An account: its own uploads and those charged to it.
    Account,
    /// The webhooks of a server together.
    Hooks,
}

/// Count originals for at most `default_ttl` seconds and pins until released.
pub(crate) async fn used(
    db: &Db,
    counted: Counted,
    key: &str,
    at: i64,
    default_ttl: i64,
) -> sqlx::Result<i64> {
    let sql = match counted {
        Counted::Account => ACCOUNT_RESERVED,
        Counted::Hooks => HOOKS_USED,
    };
    sqlx::query(sql)
        .bind(key)
        .bind(at)
        .bind(default_ttl)
        .fetch_one(db)
        .await?
        .try_get(0)
}

pub(crate) async fn exists(db: &Db, id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("SELECT 1 FROM media WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// Holds the budget named `key` until the transaction ends (Postgres).
pub(crate) async fn lock_budget(conn: &mut sqlx::AnyConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// A new file and the budget it is stored within.
pub(crate) struct NewFile<'a> {
    pub(crate) id: &'a str,
    /// Empty when the name is sealed with the file.
    pub(crate) filename: &'a str,
    pub(crate) mime: &'a str,
    pub(crate) size: i64,
    pub(crate) uploader: &'a str,
    pub(crate) uploaded_at: i64,
    /// The bytes the charged account, and the webhooks of `charged_server`, may hold (0: no
    /// limit).
    pub(crate) budget: i64,
    pub(crate) charged_to: Option<String>,
    pub(crate) charged_server: Option<String>,
    pub(crate) account: &'a str,
    pub(crate) default_ttl: i64,
}

/// Stores the file's row unless it takes its account or its server's webhooks past the budget.
/// The number of rows added.
pub(crate) async fn add(conn: &mut sqlx::AnyConnection, file: &NewFile<'_>) -> sqlx::Result<u64> {
    Ok(sqlx::query(STORE)
        .bind(file.account)
        .bind(file.uploaded_at)
        .bind(file.default_ttl)
        .bind(file.id)
        .bind(file.filename)
        .bind(file.mime)
        .bind(file.size)
        .bind(file.uploader)
        .bind(file.budget)
        .bind(file.charged_to.clone())
        .bind(file.charged_server.clone())
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Stores what shows of an image while it loads.
pub(crate) async fn set_shape(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    thumbhash: &str,
    (width, height): (i64, i64),
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET thumbhash = $1, width = $2, height = $3 WHERE id = $4")
        .bind(thumbhash)
        .bind(width)
        .bind(height)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Stores the key a new file is sealed under and its sealed facts.
pub(crate) async fn set_sealed(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    key: &MediaKey,
    facts: &Facts,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET seal_key = $1, name_sealed = $2 WHERE id = $3")
        .bind(i64::from(key.id()))
        .bind(key.seal_facts(id, facts))
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn add_chunk(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    seq: i64,
    data: Vec<u8>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO media_chunks(media_id, seq, data) VALUES($1, $2, $3)")
        .bind(id)
        .bind(seq)
        .bind(data)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Marks the file as encrypted by its sender, which shows nothing of it while it loads.
pub(crate) async fn mark_e2ee(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE media SET e2ee = 1, thumbhash = NULL, width = NULL, height = NULL WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Takes the file a peer hosts off the message.
pub(crate) async fn drop_peer_file(
    conn: &mut sqlx::AnyConnection,
    right: &DeleteRight<'_>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE messages SET media_removed = 2, media_hoster = NULL, media_expires_at = NULL, media_size = NULL, media_mime = NULL, media_sha256 = NULL, media_alt = NULL WHERE id = $1")
        .bind(right.message().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Takes the stored file off the message. Whether the message is the one it was uploaded
/// with, not a forward of it.
pub(crate) async fn drop_file(
    conn: &mut sqlx::AnyConnection,
    right: &DeleteRight<'_>,
) -> sqlx::Result<bool> {
    let original = sqlx::query("SELECT 1 FROM messages WHERE id = $1 AND fwd_created_at IS NULL")
        .bind(right.message().key())
        .fetch_optional(&mut *conn)
        .await?
        .is_some();
    sqlx::query("UPDATE messages SET media_removed = 2, media_alt = NULL WHERE id = $1")
        .bind(right.message().key())
        .execute(&mut *conn)
        .await?;
    Ok(original)
}

/// Whether a message still shows the file.
pub(crate) async fn shown(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM messages WHERE media_id = $1 AND media_kind = 'server' AND media_removed = 0",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

pub(crate) async fn delete(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM media WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Lock before counting uses. An upload already bound to a disappearing
/// original can never become the source of an independent copy.
pub(crate) async fn lock_forward(
    conn: &mut sqlx::AnyConnection,
    sqlite: bool,
    id: &str,
) -> sqlx::Result<Option<Option<String>>> {
    let sql = if sqlite {
        "SELECT uploader FROM media WHERE id = $1 AND disappear_at IS NULL"
    } else {
        "SELECT uploader FROM media WHERE id = $1 AND disappear_at IS NULL FOR UPDATE"
    };
    sqlx::query_scalar(sql).bind(id).fetch_optional(conn).await
}

/// How many messages show the file, counted up to `max`, and how many of them `sender` wrote,
/// counted up to `per_sender`.
pub(crate) async fn carried(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    max: i64,
    sender: &str,
    per_sender: i64,
) -> sqlx::Result<(i64, i64)> {
    let row = sqlx::query("SELECT (SELECT COUNT(*) FROM (SELECT 1 FROM messages WHERE media_id = $1 AND media_kind = 'server' AND media_removed = 0 LIMIT $2) t), (SELECT COUNT(*) FROM (SELECT 1 FROM messages WHERE media_id = $1 AND media_kind = 'server' AND media_removed = 0 AND author = $3 LIMIT $4) s)")
        .bind(id)
        .bind(max)
        .bind(sender)
        .bind(per_sender)
        .fetch_one(&mut *conn)
        .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

/// Up to `limit` messages that show the file, oldest first.
pub(crate) async fn carriers(db: &Db, id: &str, limit: i64) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT m.id FROM messages m WHERE m.media_id = $1 AND m.media_kind = 'server' AND m.media_removed = 0 ORDER BY m.id LIMIT $2")
        .bind(id)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Who uploaded the file: `None` when there is no such file.
pub(crate) async fn uploader(db: &Db, id: &str) -> sqlx::Result<Option<Option<String>>> {
    sqlx::query("SELECT uploader FROM media WHERE id = $1 AND disappear_at IS NULL")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// The chunk `seq` of the file.
pub(crate) async fn chunk(db: &Db, id: &str, seq: i64) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT data FROM media_chunks WHERE media_id = $1 AND seq = $2")
        .bind(id)
        .bind(seq)
        .fetch_optional(db)
        .await
}

/// The file's name, type, size, whether its bytes sit in its row, its chunks, and its seal.
pub(crate) async fn facts(db: &Db, id: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(
        "SELECT filename, mime, size, CAST(CASE WHEN data IS NULL THEN 0 ELSE 1 END AS BIGINT), (SELECT COUNT(*) FROM media_chunks mc WHERE mc.media_id = media.id), seal_key, name_sealed, disappear_at FROM media WHERE id = $1 AND (disappear_at IS NULL OR disappear_at > (SELECT instant FROM message_clock))",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The bytes that sit in the file's row.
pub(crate) async fn inline(db: &Db, id: &str) -> sqlx::Result<Vec<u8>> {
    Ok(sqlx::query("SELECT data FROM media WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get::<Option<Vec<u8>>, _>(0))
        .transpose()?
        .flatten()
        .unwrap_or_default())
}

const EXPIRED: &str = "SELECT id FROM media WHERE disappear_at <= $1
         UNION ALL
         SELECT id FROM media WHERE ttl IS NULL AND uploaded_at <= $2
           AND (disappear_at IS NULL OR disappear_at > $1)
           AND NOT EXISTS (SELECT 1 FROM scheduled_messages s
               WHERE s.media_id = media.id AND s.status IN ('waiting', 'sending'))
         UNION ALL
         SELECT id FROM media WHERE ttl > 0 AND uploaded_at + ttl <= $1
           AND (disappear_at IS NULL OR disappear_at > $1)
           AND NOT EXISTS (SELECT 1 FROM scheduled_messages s
               WHERE s.media_id = media.id AND s.status IN ('waiting', 'sending'))";

pub(crate) async fn expired_count(
    conn: &mut sqlx::AnyConnection,
    at: i64,
    default_ttl: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM ({EXPIRED}) AS due"
    )))
    .bind(at)
    .bind(at.saturating_sub(default_ttl))
    .fetch_one(conn)
    .await
}

/// Up to `limit` files due for removal. A message deadline overrides a server's
/// unlimited upload retention. The disjoint arms use their respective time indexes.
pub(crate) async fn expired(
    conn: &mut sqlx::AnyConnection,
    at: i64,
    default_ttl: i64,
    limit: i64,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{EXPIRED} LIMIT $3")))
        .bind(at)
        .bind(at.saturating_sub(default_ttl))
        .bind(limit)
        .fetch_all(conn)
        .await
}

/// Removes the stored files `ids` and takes them off the messages that show them: the id,
/// channel, DM, server and DM members of each such message.
pub(crate) async fn expire(
    conn: &mut sqlx::AnyConnection,
    ids: &[String],
) -> sqlx::Result<Vec<AnyRow>> {
    let list = placeholders(1, ids.len());
    let bind_ids = |sql: String| {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for id in ids {
            query = query.bind(id.clone());
        }
        query
    };
    let rows = bind_ids(format!(
        "SELECT m.id, m.channel_id, m.dm_id, c.server, d.user_a, d.user_b FROM messages m LEFT JOIN channels c ON c.id = m.channel_id LEFT JOIN dms d ON d.id = m.dm_id WHERE m.media_id IN ({list}) AND m.media_removed = 0 AND m.media_kind != 'p2p'"
    ))
    .fetch_all(&mut *conn)
    .await?;
    bind_ids(format!(
        "UPDATE messages SET media_removed = 1, media_alt = NULL WHERE media_id IN ({list}) AND media_kind != 'p2p'"
    ))
    .execute(&mut *conn)
    .await?;
    bind_ids(format!("DELETE FROM media WHERE id IN ({list})"))
        .execute(&mut *conn)
        .await?;
    Ok(rows)
}

/// Marks the file as one whose plain object still sits in the bucket.
pub(crate) async fn mark_plain_object(
    conn: &mut sqlx::AnyConnection,
    id: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET plain_object = 1 WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The file's chunks, in order.
pub(crate) async fn chunks<'e, E>(ex: E, id: &str) -> sqlx::Result<Vec<Vec<u8>>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query_scalar("SELECT data FROM media_chunks WHERE media_id = $1 ORDER BY seq")
        .bind(id)
        .fetch_all(ex)
        .await
}

pub(crate) async fn clear_chunks(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM media_chunks WHERE media_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Marks a plain file sealed under `key`, with its facts in the sealed record. The number of
/// rows changed (0 when it was sealed already).
pub(crate) async fn mark_sealed(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    key: &MediaKey,
    facts: &Facts,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE media SET seal_key = $1, name_sealed = $2, filename = '', data = NULL, thumbhash = NULL, width = NULL, height = NULL WHERE id = $3 AND seal_key IS NULL")
        .bind(i64::from(key.id()))
        .bind(key.seal_facts(id, facts))
        .bind(id)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// Notes that the plain object of a sealed file is gone from the bucket.
pub(crate) async fn plain_object_gone(db: &Db, id: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE media SET plain_object = NULL WHERE id = $1 AND seal_key IS NOT NULL")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Up to `limit` files whose plain object still sits in the bucket, oldest mark first.
pub(crate) async fn plain_objects(db: &Db, limit: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT id FROM media WHERE plain_object IS NOT NULL ORDER BY plain_object, id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// The size, key, sealed facts and chunk count of a sealed file.
pub(crate) async fn sealed(db: &Db, id: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT size, seal_key, name_sealed, (SELECT COUNT(*) FROM media_chunks c WHERE c.media_id = media.id) FROM media WHERE id = $1 AND seal_key IS NOT NULL")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Moves a sealed file from the key `old` to `fresh`. The number of rows changed (0 when its
/// key changed meanwhile).
pub(crate) async fn rekey(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    fresh: &MediaKey,
    facts: &Facts,
    old: u32,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE media SET seal_key = $1, name_sealed = $2 WHERE id = $3 AND seal_key = $4",
    )
    .bind(i64::from(fresh.id()))
    .bind(fresh.seal_facts(id, facts))
    .bind(id)
    .bind(i64::from(old))
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

pub(crate) async fn set_chunk(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    seq: i64,
    data: &[u8],
) -> sqlx::Result<()> {
    sqlx::query("UPDATE media_chunks SET data = $1 WHERE media_id = $2 AND seq = $3")
        .bind(data)
        .bind(id)
        .bind(seq)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The key the file is sealed under: `None` when there is no such file.
pub(crate) async fn seal_key(db: &Db, id: &str) -> sqlx::Result<Option<Option<i64>>> {
    sqlx::query_scalar("SELECT seal_key FROM media WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// The type, size, key, sealed facts and chunk count of a sealed file.
pub(crate) async fn sealed_file(db: &Db, id: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT mime, size, seal_key, name_sealed, (SELECT COUNT(*) FROM media_chunks c WHERE c.media_id = media.id) FROM media WHERE id = $1 AND seal_key IS NOT NULL")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Stores a file sealed under the key `key_id` plain again, with its facts in its columns. The
/// number of rows changed (0 when its key changed meanwhile).
pub(crate) async fn mark_plain(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    facts: &Facts,
    key_id: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE media SET filename = $1, seal_key = NULL, name_sealed = NULL, plain_object = NULL, thumbhash = $4, width = $5, height = $6 WHERE id = $2 AND seal_key = $3")
        .bind(&facts.name)
        .bind(id)
        .bind(key_id)
        .bind(&facts.thumbhash)
        .bind(facts.width)
        .bind(facts.height)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}
