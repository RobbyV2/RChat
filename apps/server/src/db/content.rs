//! The statements that read the plain value of a column that may be stored sealed, beside no
//! record: rows not sealed yet, read to seal or clean them, and the reports that name an
//! account. Every other read of those columns selects their record and opens it.

use sqlx::any::AnyRow;
use sqlx::{Any, Executor};

/// A page of 500 server file names of messages after `after`, by id, to clean them.
pub(crate) async fn message_file_names<'e, E: Executor<'e, Database = Any>>(
    ex: E,
    after: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT id, media_filename FROM messages WHERE id > $1 AND media_filename IS NOT NULL AND media_filename <> '' AND media_kind = 'server' ORDER BY id LIMIT 500")
        .bind(after)
        .fetch_all(ex)
        .await
}

/// The stored file `id` while its name is not sealed: name, size, inline data, chunk count,
/// thumbhash and size in pixels.
pub(crate) async fn unsealed_media<'e, E: Executor<'e, Database = Any>>(
    ex: E,
    id: &str,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT filename, size, data, (SELECT COUNT(*) FROM media_chunks c WHERE c.media_id = media.id) AS stored, thumbhash, width, height FROM media WHERE id = $1 AND seal_key IS NULL")
        .bind(id)
        .fetch_optional(ex)
        .await
}

/// The file `id` kept in object storage and not inline: name, size, key, plain object,
/// thumbhash and size in pixels.
pub(crate) async fn stored_object<'e, E: Executor<'e, Database = Any>>(
    ex: E,
    id: &str,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT filename, size, seal_key, plain_object, thumbhash, width, height FROM media WHERE id = $1 AND data IS NULL AND NOT EXISTS (SELECT 1 FROM media_chunks c WHERE c.media_id = media.id)")
        .bind(id)
        .fetch_optional(ex)
        .await
}

/// A page of the plain reports after `after` whose snapshot or answers contain `named`.
pub(crate) async fn reports_naming<'e, E: Executor<'e, Database = Any>>(
    ex: E,
    named: &str,
    after: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT id, snapshot, answers FROM reports WHERE id > $2 AND (snapshot LIKE $1 ESCAPE '\\' OR answers LIKE $1 ESCAPE '\\') ORDER BY id LIMIT $3")
        .bind(named)
        .bind(after)
        .bind(limit)
        .fetch_all(ex)
        .await
}
