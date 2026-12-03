//! The uploads a server keeps longer than the instance default, and the choice that keeps
//! them: the kept space of a server and of the account charged for it, and the times of the
//! files posted in it.

use rchat_content::expiry::{DAY, MEDIA_TTL_SECS};
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::placeholders;
use crate::db::Db;

/// The originals (not forwards) of the live server files posted in the server `$2`.
const POSTED_IN: &str = "SELECT m.media_id FROM messages m JOIN channels c ON c.id = m.channel_id WHERE c.server = $2 AND m.media_kind = 'server' AND m.media_removed = 0 AND m.fwd_created_at IS NULL AND m.media_id IS NOT NULL";

/// On Postgres, holds the kept space of the account `owner` until the transaction ends.
pub(crate) async fn lock_owner(conn: &mut sqlx::AnyConnection, owner: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("media kept owner:{owner}"))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The stored upload expiry choice of `server`: no row when there is no such server.
pub(crate) async fn choice<'e, E>(ex: E, server: &str) -> sqlx::Result<Option<AnyRow>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT upload_expiry FROM servers WHERE name = $1")
        .bind(server)
        .fetch_optional(ex)
        .await
}

/// The server of the channel `id`.
pub(crate) async fn server_of(
    conn: &mut sqlx::AnyConnection,
    id: i64,
) -> sqlx::Result<Option<String>> {
    sqlx::query("SELECT server FROM channels WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// The size of the upload `media`.
pub(crate) async fn size_of(
    conn: &mut sqlx::AnyConnection,
    media: &str,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT size FROM media WHERE id = $1")
        .bind(media)
        .fetch_optional(&mut *conn)
        .await
}

/// Gives the files posted in `server` a time no longer than the instance default, charged to
/// no server.
pub(crate) async fn retime_short(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    ttl: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE media SET ttl = $1, kept_by = NULL WHERE id IN ({POSTED_IN})"
    )))
    .bind(ttl)
    .bind(server)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Gives the files `server` keeps the longer time `ttl`, after charging it for the files
/// posted in it that are kept longer with no charge. The id and size of the files posted in
/// it that it does not keep, newest first.
pub(crate) async fn retime_kept(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    ttl: Option<i64>,
) -> sqlx::Result<Vec<AnyRow>> {
    let posted = POSTED_IN.replace("$2", "$1");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE media SET kept_by = $1 WHERE kept_by IS NULL AND (ttl = 0 OR ttl > $2) AND id IN ({posted})"
    )))
    .bind(server)
    .bind(MEDIA_TTL_SECS)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE media SET ttl = $1 WHERE kept_by = $2")
        .bind(ttl)
        .bind(server)
        .execute(&mut *conn)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT id, size FROM media WHERE kept_by IS NULL AND id IN ({posted}) ORDER BY uploaded_at DESC, id DESC"
    )))
    .bind(server)
    .fetch_all(&mut *conn)
    .await
}

/// Keeps the files `ids` for `ttl`, charged to `server`.
pub(crate) async fn extend(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    ttl: Option<i64>,
    ids: &[String],
) -> sqlx::Result<()> {
    let sql = format!(
        "UPDATE media SET ttl = $1, kept_by = $2 WHERE id IN ({})",
        placeholders(3, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(ttl).bind(server);
    for id in ids {
        query = query.bind(id.clone());
    }
    query.execute(&mut *conn).await?;
    Ok(())
}

/// Leaves the files posted in `server` that it does not keep for the instance default.
pub(crate) async fn reset_unkept(conn: &mut sqlx::AnyConnection, server: &str) -> sqlx::Result<()> {
    let posted = POSTED_IN.replace("$2", "$1");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE media SET ttl = NULL WHERE kept_by IS NULL AND ttl IS NOT NULL AND id IN ({posted})"
    )))
    .bind(server)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Gives the messages that show a file posted in `server` (forwards included) the expiry time
/// of the file.
pub(crate) async fn retime_messages(
    conn: &mut sqlx::AnyConnection,
    server: &str,
) -> sqlx::Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE messages SET media_expires_at = (SELECT CASE WHEN md.ttl = 0 THEN NULL ELSE md.uploaded_at + COALESCE(md.ttl, $1) END FROM media md WHERE md.id = messages.media_id) WHERE media_kind = 'server' AND media_removed = 0 AND media_id IN ({POSTED_IN})"
    )))
    .bind(MEDIA_TTL_SECS)
    .bind(server)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The servers with an upload expiry choice of their own.
pub(crate) async fn with_choice(db: &Db) -> sqlx::Result<Vec<String>> {
    sqlx::query("SELECT name FROM servers WHERE upload_expiry IS NOT NULL")
        .fetch_all(db)
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}

/// Stores the upload expiry choice of `server` and the account charged for it.
pub(crate) async fn set_choice(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    choice: Option<i64>,
    charged: Option<String>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE servers SET upload_expiry = $1, upload_expiry_by = $2 WHERE name = $3")
        .bind(choice)
        .bind(charged)
        .bind(server)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// On Postgres, holds the kept space of `server` until the transaction ends, so the posts and
/// setting changes that count it run one after another (SQLite has one writer). Take it before
/// reading the server's choice.
pub(crate) async fn lock_kept(conn: &mut sqlx::AnyConnection, server: &str) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("media kept:{server}"))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Bytes of the files `server` keeps longer than the instance default (`media.kept_by`).
pub(crate) async fn kept_bytes(conn: &mut sqlx::AnyConnection, server: &str) -> sqlx::Result<i64> {
    sqlx::query("SELECT CAST(COALESCE(SUM(size), 0) AS BIGINT) FROM media WHERE kept_by = $1")
        .bind(server)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)
}

/// The account charged for the longer choice of `server` (`servers.upload_expiry_by`): whoever
/// set it, or lengthened it last. `None` when the server keeps nothing longer, or when that
/// account is gone and nobody has set the choice since.
pub(crate) async fn owner_of(
    conn: &mut sqlx::AnyConnection,
    server: &str,
) -> sqlx::Result<Option<String>> {
    let row = sqlx::query("SELECT upload_expiry_by FROM servers WHERE name = $1")
        .bind(server)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match row {
        Some(r) => r.try_get(0)?,
        None => None,
    })
}

/// Bytes of the files kept longer than the instance default by all servers whose choice `owner`
/// is charged for.
pub(crate) async fn owner_bytes(conn: &mut sqlx::AnyConnection, owner: &str) -> sqlx::Result<i64> {
    sqlx::query("SELECT CAST(COALESCE(SUM(size), 0) AS BIGINT) FROM media WHERE kept_by IN (SELECT name FROM servers WHERE upload_expiry_by = $1)")
        .bind(owner)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)
}

/// Files kept longer than the cap (`cap_days`, 0 for none) or until removed get the cap,
/// wherever they were posted, and their messages the matching time. A cap no longer than the
/// instance default leaves them charged to no server. Returns how many changed.
pub(crate) async fn clamp(conn: &mut sqlx::AnyConnection, cap_days: i64) -> sqlx::Result<u64> {
    if cap_days <= 0 {
        return Ok(0);
    }
    let cap = cap_days * DAY;
    sqlx::query("UPDATE messages SET media_expires_at = (SELECT md.uploaded_at + $1 FROM media md WHERE md.id = messages.media_id) WHERE media_kind = 'server' AND media_removed = 0 AND media_id IN (SELECT id FROM media WHERE ttl IS NOT NULL AND (ttl = 0 OR ttl > $1))")
        .bind(cap)
        .execute(&mut *conn)
        .await?;
    Ok(sqlx::query(
        "UPDATE media SET ttl = $1, kept_by = CASE WHEN $1 > $2 THEN kept_by ELSE NULL END WHERE ttl IS NOT NULL AND (ttl = 0 OR ttl > $1)",
    )
    .bind(cap)
    .bind(MEDIA_TTL_SECS)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// File `id` lost its original message: it goes like any other upload, counts against no
/// server, and the messages still carrying it (forwards) show that time. The database does the
/// same when an original is deleted (`messages_media_release`).
pub(crate) async fn release(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE messages SET media_expires_at = (SELECT uploaded_at + $2 FROM media WHERE id = $1) WHERE media_id = $1 AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = $1 AND ttl IS NOT NULL)")
        .bind(id)
        .bind(MEDIA_TTL_SECS)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE media SET ttl = NULL, kept_by = NULL WHERE id = $1 AND ttl IS NOT NULL")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}
