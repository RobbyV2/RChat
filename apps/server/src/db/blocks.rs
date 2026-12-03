//! Blocks between accounts, by the usernames of who blocks and who is blocked.

use std::collections::HashSet;

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::placeholders;
use crate::db::Db;

pub(crate) async fn is_blocked(db: &Db, blocker: &str, blocked: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM blocks WHERE blocker = $1 AND blocked = $2")
            .bind(blocker)
            .bind(blocked)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
}

/// The users among `users` who blocked `actor`.
pub(crate) async fn blockers_among(
    db: &Db,
    actor: &str,
    users: &[String],
) -> sqlx::Result<HashSet<String>> {
    let mut out = HashSet::new();
    for chunk in users.chunks(100) {
        let sql = format!(
            "SELECT blocker FROM blocks WHERE blocked = $1 AND blocker IN ({})",
            placeholders(2, chunk.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(actor);
        for name in chunk {
            query = query.bind(name.as_str());
        }
        for r in query.fetch_all(db).await? {
            out.insert(r.try_get::<String, _>(0)?);
        }
    }
    Ok(out)
}

/// Drops the pings `blocked` left `blocker` unseen: the places they were in.
pub(crate) async fn drop_unseen_pings(
    db: &Db,
    blocker: &str,
    blocked: &str,
) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT DISTINCT scope FROM pings WHERE username = $1 AND actor = $2 AND seen = 0",
    )
    .bind(blocker)
    .bind(blocked)
    .fetch_all(db)
    .await?;
    let scopes = rows
        .iter()
        .map(|r| r.try_get::<String, _>(0))
        .collect::<sqlx::Result<Vec<_>>>()?;
    sqlx::query("DELETE FROM pings WHERE username = $1 AND actor = $2 AND seen = 0")
        .bind(blocker)
        .bind(blocked)
        .execute(db)
        .await?;
    Ok(scopes)
}

/// Stores the block unless `blocker` holds `max` of them. Whether it was added, and since when
/// it stands: `None` when it neither stood nor fit.
pub(crate) async fn add(
    conn: &mut sqlx::AnyConnection,
    blocker: &str,
    blocked: &str,
    at: i64,
    max: i64,
) -> sqlx::Result<(bool, Option<AnyRow>)> {
    let added = sqlx::query(
        "INSERT INTO blocks(blocker, blocked, created_at) SELECT $1, $2, $3 WHERE (SELECT COUNT(*) FROM blocks WHERE blocker = $1) < $4 ON CONFLICT(blocker, blocked) DO NOTHING",
    )
    .bind(blocker)
    .bind(blocked)
    .bind(at)
    .bind(max)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0;
    let stored = sqlx::query("SELECT created_at FROM blocks WHERE blocker = $1 AND blocked = $2")
        .bind(blocker)
        .bind(blocked)
        .fetch_optional(&mut *conn)
        .await?;
    Ok((added, stored))
}

/// Lifts the block. The number of rows removed.
pub(crate) async fn remove(db: &Db, blocker: &str, blocked: &str) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("DELETE FROM blocks WHERE blocker = $1 AND blocked = $2")
            .bind(blocker)
            .bind(blocked)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// Up to `take` accounts `viewer` blocks whose username or display name matches `pattern`,
/// newest first, before the cursor `before` (time, username) when given.
pub(crate) async fn page(
    db: &Db,
    viewer: &str,
    pattern: &str,
    before: Option<(i64, &str)>,
    take: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let base = "SELECT b.blocked, u.display_name, u.avatar_kind, u.avatar_color, b.created_at, u.avatar_image, u.reply_preference FROM blocks b JOIN users u ON u.username = b.blocked WHERE b.blocker = $1 AND u.password_hash <> '!purging' AND (lower(u.username) LIKE $2 ESCAPE '\\' OR lower(u.display_name) LIKE $2 ESCAPE '\\')";
    match before {
        Some((at, name)) => {
            let sql = format!(
                "{base} AND (b.created_at, b.blocked) < ($3, $4) ORDER BY b.created_at DESC, b.blocked DESC LIMIT $5"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(viewer)
                .bind(pattern)
                .bind(at)
                .bind(name)
                .bind(take)
                .fetch_all(db)
                .await
        }
        None => {
            let sql = format!("{base} ORDER BY b.created_at DESC, b.blocked DESC LIMIT $3");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(viewer)
                .bind(pattern)
                .bind(take)
                .fetch_all(db)
                .await
        }
    }
}

/// Up to `limit` usernames `blocker` blocks, newest first.
pub(crate) async fn names(db: &Db, blocker: &str, limit: i64) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT blocked FROM blocks WHERE blocker = $1 ORDER BY created_at DESC, blocked DESC LIMIT $2",
    )
    .bind(blocker)
    .bind(limit)
    .fetch_all(db)
    .await
}
