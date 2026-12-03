//! DM reads that leave out conversations with an account being deleted.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::dms::{DmOrder, DmSort};
use crate::api::placeholders;
use crate::db::{Db, is_sqlite};

const LIVE_DM: &str = "NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username IN (user_a, user_b) AND pu.password_hash = '!purging')";

/// Up to ten open conversations of the reader, matched by their partner's account or display name.
pub(crate) async fn link_matches(
    db: &Db,
    viewer: &str,
    pattern: &str,
) -> sqlx::Result<Vec<(i64, String, String)>> {
    let sql = format!(
        "SELECT d.id, u.username, u.display_name FROM dms d JOIN users u ON u.username = CASE WHEN d.user_a = $1 THEN d.user_b ELSE d.user_a END \
         WHERE ((d.user_a = $1 AND d.closed_a = 0) OR (d.user_b = $1 AND d.closed_b = 0)) AND {LIVE_DM} \
         AND NOT EXISTS(SELECT 1 FROM blocks b WHERE b.blocker = $1 AND b.blocked = u.username) \
         AND (lower(u.username) LIKE lower($2) ESCAPE '\\' OR lower(u.display_name) LIKE lower($2) ESCAPE '\\') \
         ORDER BY d.last_message_id DESC, d.id DESC LIMIT 10"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(viewer)
        .bind(pattern)
        .fetch_all(db)
        .await
}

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

fn dm_half(col: &str, order: DmOrder, keyset: bool, sqlite: bool, limit: usize) -> String {
    let DmOrder { sort, friends } = order;
    let (partner, closed) = match col {
        "user_a" => ("user_b", "closed_a"),
        _ => ("user_a", "closed_b"),
    };
    let collate = match sqlite {
        true => "",
        false => " COLLATE \"C\"",
    };
    let name = format!("lower(COALESCE(u.display_name, d.{partner}){collate})");
    let who = format!("d.{partner}{collate}");
    let (columns, join, by, bound) = match sort {
        DmSort::Recent => (
            String::new(),
            String::new(),
            "d.last_message_id DESC, d.id DESC".to_string(),
            " AND (d.last_message_id, d.id) < ($2, $3)".to_string(),
        ),
        DmSort::Oldest => (
            String::new(),
            String::new(),
            "d.last_message_id, d.id".to_string(),
            " AND (d.last_message_id, d.id) > ($2, $3)".to_string(),
        ),
        DmSort::Name => (
            format!(", {name} AS name_key, d.{partner} AS partner"),
            format!(" LEFT JOIN users u ON u.username = d.{partner}"),
            format!("{name}, {who}"),
            format!(" AND ({name}, {who}) > ($2, $3)"),
        ),
    };
    let bound = match keyset {
        true => bound.as_str(),
        false => "",
    };
    let friends = match friends {
        true => format!(
            " AND EXISTS(SELECT 1 FROM friends f WHERE f.username = $1 AND f.friend = d.{partner})"
        ),
        false => String::new(),
    };
    format!(
        "SELECT * FROM (SELECT d.id, d.user_a, d.user_b, d.last_message_id{columns} FROM dms d{join} WHERE d.{col} = $1 AND d.user_a <> d.user_b AND d.{closed} = 0{bound} AND NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username = d.{partner} AND pu.password_hash = '!purging'){friends} ORDER BY {by} LIMIT ${limit}) h_{col}"
    )
}

pub(crate) fn dm_union(order: DmOrder, keyset: bool, sqlite: bool) -> String {
    let (limit, offset) = match keyset {
        true => (4, 5),
        false => (2, 3),
    };
    let collate = match sqlite {
        true => "",
        false => " COLLATE \"C\"",
    };
    let (columns, by) = match order.sort {
        DmSort::Recent => ("", "last_message_id DESC, id DESC".to_string()),
        DmSort::Oldest => ("", "last_message_id, id".to_string()),
        DmSort::Name => (
            ", name_key, partner",
            format!("name_key{collate}, partner{collate}"),
        ),
    };
    format!(
        "SELECT id, user_a, user_b, last_message_id{columns} FROM ({} UNION ALL {}) x ORDER BY {by} LIMIT ${limit} OFFSET ${offset}",
        dm_half("user_a", order, keyset, sqlite, limit),
        dm_half("user_b", order, keyset, sqlite, limit),
    )
}

/// The new account `key`'s DM with itself, in the transaction that adds the account.
pub(crate) async fn open_own(tx: &mut sqlx::AnyConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO dms(user_a, user_b) VALUES($1, $2)")
        .bind(key)
        .bind(key)
        .execute(tx)
        .await?;
    Ok(())
}

/// Closes or reopens the DM `id` for `username`, who takes part in it. Whether it changed.
pub(crate) async fn set_closed(
    db: &Db,
    id: i64,
    username: &str,
    closed: bool,
) -> sqlx::Result<bool> {
    let mut changed = false;
    for (col, side) in [("closed_a", "user_a"), ("closed_b", "user_b")] {
        let sql =
            format!("UPDATE dms SET {col} = $1 WHERE id = $2 AND {side} = $3 AND {col} <> $1");
        changed |= sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(i64::from(closed))
            .bind(id)
            .bind(username)
            .execute(db)
            .await?
            .rows_affected()
            > 0;
    }
    Ok(changed)
}

/// When each of the messages `ids` was sent.
pub(crate) async fn sent_at(db: &Db, ids: &[i64]) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT id, created_at FROM messages WHERE id IN ({})",
        placeholders(1, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(*id);
    }
    query.fetch_all(db).await
}

/// Where a page of the DM list continues: after a latest message and DM id, or after a name
/// key and partner.
pub(crate) enum After<'a> {
    Activity(i64, i64),
    Name(&'a str, &'a str),
}

/// Up to `take` open DMs of `viewer` with others, in `order`, after `after`.
pub(crate) async fn page_after(
    db: &Db,
    viewer: &str,
    order: DmOrder,
    after: After<'_>,
    take: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let sql = sqlx::AssertSqlSafe(dm_union(order, true, is_sqlite(db)));
    let query = match after {
        After::Activity(latest, id) => sqlx::query(sql).bind(viewer).bind(latest).bind(id),
        After::Name(name, partner) => sqlx::query(sql).bind(viewer).bind(name).bind(partner),
    };
    query.bind(take).bind(0i64).fetch_all(db).await
}

/// The open DM of `viewer` with themselves.
pub(crate) async fn own(db: &Db, viewer: &str) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT id, user_a, user_b, last_message_id FROM dms WHERE user_a = $1 AND user_b = $1 AND closed_a = 0")
        .bind(viewer)
        .fetch_all(db)
        .await
}

/// Up to `take` open DMs of `viewer` with others, in `order`, after the first `skip`.
pub(crate) async fn page(
    db: &Db,
    viewer: &str,
    order: DmOrder,
    take: i64,
    skip: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let sql = dm_union(order, false, is_sqlite(db));
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(viewer)
        .bind(take)
        .bind(skip)
        .fetch_all(db)
        .await
}

/// The id and latest message of the DM between `a` and `b`, in name order.
pub(crate) async fn between(db: &Db, a: &str, b: &str) -> sqlx::Result<Option<(i64, i64)>> {
    Ok(
        match sqlx::query("SELECT id, last_message_id FROM dms WHERE user_a = $1 AND user_b = $2")
            .bind(a)
            .bind(b)
            .fetch_optional(db)
            .await?
        {
            Some(r) => Some((r.try_get(0)?, r.try_get(1)?)),
            None => None,
        },
    )
}

/// Opens the DM between `a` and `b`, in name order: its id.
pub(crate) async fn open(db: &Db, a: &str, b: &str) -> sqlx::Result<i64> {
    sqlx::query("INSERT INTO dms(user_a, user_b) VALUES($1, $2) RETURNING id")
        .bind(a)
        .bind(b)
        .fetch_one(db)
        .await?
        .try_get(0)
}

/// The id of the DM between `a` and `b`, in name order.
pub(crate) async fn id_between(db: &Db, a: &str, b: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query("SELECT id FROM dms WHERE user_a = $1 AND user_b = $2")
        .bind(a)
        .bind(b)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}
