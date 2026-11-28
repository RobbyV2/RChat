//! DM reads that leave out conversations with an account being deleted.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::db::Db;

const LIVE_DM: &str = "NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username IN (user_a, user_b) AND pu.password_hash = '!purging')";

/// Who takes part in DM `id`. With `live`, `None` once one of them is being deleted.
pub(crate) async fn pair(db: &Db, id: i64, live: bool) -> sqlx::Result<Option<Vec<String>>> {
    let sql = match live {
        true => format!("SELECT user_a, user_b FROM dms WHERE id = $1 AND {LIVE_DM}"),
        false => "SELECT user_a, user_b FROM dms WHERE id = $1".to_string(),
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?;
    match row {
        Some(r) => Ok(Some(vec![r.try_get(0)?, r.try_get(1)?])),
        None => Ok(None),
    }
}

/// The DMs among `ids` that `viewer` takes part in: the self DM first, then by latest message.
pub(crate) async fn of_viewer(db: &Db, viewer: &str, ids: &[i64]) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT id, user_a, user_b, last_message_id, CASE WHEN user_a = $1 THEN closed_a ELSE closed_b END FROM dms WHERE (user_a = $1 OR user_b = $1) AND id IN ({}) AND {LIVE_DM} ORDER BY CASE WHEN user_a = user_b THEN 0 ELSE 1 END, last_message_id DESC, id DESC",
        crate::api::placeholders(2, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer);
    for id in ids {
        query = query.bind(*id);
    }
    query.fetch_all(db).await
}
