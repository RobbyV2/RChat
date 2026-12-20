//! Pictures the instance keeps in sizes of its own: the avatar and icon images of accounts
//! and servers, and the cached images of link previews.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::access::keys::ServerKey;
use crate::db::Db;

/// The files of one avatar image: the three stills, then the two animations, which a picture
/// may lack.
pub(crate) type Files = [Option<Vec<u8>>; 5];

/// A new avatar image.
pub(crate) struct NewAvatar<'a> {
    pub(crate) id: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) server: Option<&'a str>,
    pub(crate) mime: &'a str,
    pub(crate) at: i64,
    /// The key its files are sealed under, when they are.
    pub(crate) key: Option<i64>,
}

pub(crate) async fn add_avatar(
    conn: &mut sqlx::AnyConnection,
    new: &NewAvatar<'_>,
    files: Files,
) -> sqlx::Result<()> {
    let [s64, s128, s512, a128, a512] = files;
    sqlx::query("INSERT INTO avatar_images(id, owner, server, mime, s64, s128, s512, a128, a512, created_at, seal_key) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)")
        .bind(new.id)
        .bind(new.owner)
        .bind(new.server)
        .bind(new.mime)
        .bind(s64)
        .bind(s128)
        .bind(s512)
        .bind(a128)
        .bind(a512)
        .bind(new.at)
        .bind(new.key)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The type, the file in `column` and the key of the avatar image `id`.
pub(crate) async fn avatar_file(
    db: &Db,
    id: &str,
    column: &'static str,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT mime, {column}, seal_key FROM avatar_images WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The files and the key of the avatar image `id`.
pub(crate) async fn avatar_files(db: &Db, id: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT s64, s128, s512, a128, a512, seal_key FROM avatar_images WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Writes `files` over the avatar image `id` under `key`, while it is still stored under the
/// key `was`.
pub(crate) async fn rewrite_avatar(
    conn: &mut sqlx::AnyConnection,
    id: &str,
    files: Files,
    key: Option<i64>,
    was: Option<i64>,
) -> sqlx::Result<()> {
    let was_sql = match was {
        Some(_) => "seal_key = $8",
        None => "seal_key IS NULL AND $8 = 0",
    };
    let [s64, s128, s512, a128, a512] = files;
    sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE avatar_images SET s64 = $1, s128 = $2, s512 = $3, a128 = $4, a512 = $5, seal_key = $6 WHERE id = $7 AND {was_sql}")))
        .bind(s64)
        .bind(s128)
        .bind(s512)
        .bind(a128)
        .bind(a512)
        .bind(key)
        .bind(id)
        .bind(was.unwrap_or(0))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Up to `limit` plain avatar images of accounts, while the site stores content sealed.
pub(crate) async fn plain_account_avatars(db: &Db, limit: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT id FROM avatar_images WHERE server IS NULL AND seal_key IS NULL AND {} > 0 ORDER BY id LIMIT $1",
        crate::api::seal::SITE_SQL
    )))
    .bind(limit)
    .fetch_all(db)
    .await
}

pub(crate) async fn discard_avatar(conn: &mut sqlx::AnyConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM avatar_images WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Removes the avatar images made before `before` that no account, member profile or server
/// shows. The number removed.
pub(crate) async fn sweep_avatars(db: &Db, before: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM avatar_images WHERE created_at < $1 AND NOT EXISTS (SELECT 1 FROM users u WHERE u.avatar_image = avatar_images.id) AND NOT EXISTS (SELECT 1 FROM member_profiles p WHERE p.avatar_image = avatar_images.id) AND NOT EXISTS (SELECT 1 FROM servers s WHERE s.icon_image = avatar_images.id)")
        .bind(before)
        .execute(db)
        .await?
        .rows_affected())
}

/// The avatar image the account `username` shows.
pub(crate) async fn account_avatar(
    conn: &mut sqlx::AnyConnection,
    username: &str,
) -> sqlx::Result<Option<String>> {
    Ok(
        sqlx::query("SELECT avatar_image FROM users WHERE username = $1")
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?
            .flatten(),
    )
}

pub(crate) async fn set_account_avatar(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET avatar_image = $1, profile_updated_at = $3 WHERE username = $2")
        .bind(id)
        .bind(username)
        .bind(crate::db::now())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The icon image the server shows.
pub(crate) async fn server_icon(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<Option<String>> {
    Ok(
        sqlx::query("SELECT icon_image FROM servers WHERE name = $1")
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?
            .flatten(),
    )
}

pub(crate) async fn set_server_icon(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE servers SET icon_image = $1 WHERE name = $2")
        .bind(id)
        .bind(server)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The key and placeholder of the cached preview images among `keys` fetched after `since`.
pub(crate) async fn preview_placeholders(
    db: &Db,
    since: i64,
    keys: &[&String],
) -> sqlx::Result<Vec<AnyRow>> {
    let params = (2..keys.len() + 2)
        .map(|at| format!("${at}"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT key, placeholder FROM preview_images WHERE fetched_at > $1 AND placeholder IS NOT NULL AND key IN ({params})"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(since);
    for key in keys {
        query = query.bind(*key);
    }
    query.fetch_all(db).await
}

/// The type and size of the cached preview image `key`: one fetched after `fresh`, or a failed
/// fetch after `failed`.
pub(crate) async fn cached_preview(
    db: &Db,
    key: &str,
    fresh: i64,
    failed: i64,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(
        "SELECT mime, size FROM preview_images WHERE key = $1 AND ((mime <> '' AND fetched_at > $2) OR (mime = '' AND fetched_at > $3))",
    )
    .bind(key)
    .bind(fresh)
    .bind(failed)
    .fetch_optional(db)
    .await
}

/// The bytes of the cached preview image `key`.
pub(crate) async fn preview_bytes(db: &Db, key: &str) -> sqlx::Result<Option<Vec<u8>>> {
    sqlx::query("SELECT data FROM preview_images WHERE key = $1 AND mime <> ''")
        .bind(key)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// Caches the preview image `key`: its type and bytes, both empty for a failed fetch.
pub(crate) async fn cache_preview(
    db: &Db,
    key: &str,
    (mime, data): (&str, &[u8]),
    at: i64,
    placeholder: Option<String>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO preview_images(key, mime, data, size, fetched_at, placeholder) VALUES($1, $2, $3, $4, $5, $6) ON CONFLICT(key) DO UPDATE SET mime = excluded.mime, data = excluded.data, size = excluded.size, fetched_at = excluded.fetched_at, placeholder = excluded.placeholder",
    )
    .bind(key)
    .bind(mime)
    .bind(data.to_vec())
    .bind(data.len() as i64)
    .bind(at)
    .bind(placeholder)
    .execute(db)
    .await?;
    Ok(())
}

/// The bytes and the number of the cached preview images.
pub(crate) async fn preview_totals(db: &Db) -> sqlx::Result<(i64, i64)> {
    let r =
        sqlx::query("SELECT CAST(COALESCE(SUM(size), 0) AS BIGINT), COUNT(*) FROM preview_images")
            .fetch_one(db)
            .await?;
    Ok((r.try_get(0)?, r.try_get(1)?))
}

/// Drops the `n` cached preview images fetched longest ago. The number dropped.
pub(crate) async fn drop_oldest_previews(db: &Db, n: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM preview_images WHERE key IN (SELECT key FROM preview_images ORDER BY fetched_at, key LIMIT $1)")
        .bind(n)
        .execute(db)
        .await?
        .rows_affected())
}

/// The link preview `ord` of the message `message_id` with the image it shows and the
/// message it sits in, unless it was removed or hidden; GIFs only when `gifs`.
pub(crate) async fn preview_source(
    db: &Db,
    message_id: i64,
    ord: i64,
    gifs: bool,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(
        "SELECT me.url, e.image_url, m.content, m.channel_id, m.dm_id, m.author, m.body, e.media_kind FROM message_embeds me JOIN embeds e ON e.url = me.url JOIN messages m ON m.id = me.message_id WHERE me.message_id = $1 AND me.ord = $2 AND me.removed = 0 AND me.banner_removed = 0 AND m.embeds_hidden = 0 AND (CAST($3 AS BIGINT) != 0 OR COALESCE(e.media_kind, '') NOT IN ('gif','gif_video'))",
    )
    .bind(message_id)
    .bind(ord)
    .bind(i64::from(gifs))
    .fetch_optional(db)
    .await
}
