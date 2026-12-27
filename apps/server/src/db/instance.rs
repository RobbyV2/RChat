//! What the instance keeps for itself: its settings, its audit log, its brand images and its
//! announcements. Site administrators change them with the proof that they are one.

use std::collections::HashMap;

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::admin::SiteAdmin;
use crate::api::placeholders;
use crate::db::Db;

/// Every stored control, as the settings registry reads them.
pub(crate) async fn controls(db: &Db) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(sqlx::AssertSqlSafe(crate::api::controls::ROWS_SQL.as_str()))
        .fetch_all(db)
        .await
}

/// The record of each control the server configuration set at a start.
pub(crate) async fn config_records(
    conn: &mut sqlx::AnyConnection,
) -> sqlx::Result<HashMap<String, String>> {
    let mut rows = HashMap::new();
    for row in
        sqlx::query("SELECT key, value FROM settings WHERE key LIKE 'env:%' OR source='file'")
            .fetch_all(conn)
            .await?
    {
        rows.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
    }
    Ok(rows)
}

/// The stored value of the setting `key`.
pub(crate) async fn setting<'e, E>(ex: E, key: &str) -> sqlx::Result<Option<String>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(ex)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// Stores `value` for the setting `key`, which has a row.
pub(crate) async fn set_setting(
    conn: &mut sqlx::AnyConnection,
    key: &'static str,
    value: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
        .bind(value)
        .bind(key)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// The stored values of the settings among `keys`.
pub(crate) async fn settings_among<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Any>,
    keys: &[&'static str],
) -> sqlx::Result<HashMap<String, String>> {
    let mut stored = HashMap::new();
    let sql = format!(
        "SELECT key, value FROM settings WHERE key IN ({})",
        placeholders(1, keys.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for key in keys {
        query = query.bind(*key);
    }
    for row in query.fetch_all(db).await? {
        stored.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
    }
    Ok(stored)
}

/// An entry of the instance audit log, as it is stored.
pub(crate) struct AuditRow<'a> {
    pub(crate) at: i64,
    pub(crate) actor: Option<&'a str>,
    pub(crate) action: &'a str,
    pub(crate) target: Option<&'a str>,
    pub(crate) detail: &'a str,
}

pub(crate) async fn audit_add(
    conn: &mut sqlx::AnyConnection,
    entry: &AuditRow<'_>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO instance_audit(at, actor, action, target, detail) VALUES($1, $2, $3, $4, $5)",
    )
    .bind(entry.at)
    .bind(entry.actor)
    .bind(entry.action)
    .bind(entry.target)
    .bind(entry.detail)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The id, action and detail of the entries whose detail can name an account: server
/// creations, and changes of the setting `creators`.
pub(crate) async fn audit_naming(
    conn: &mut sqlx::AnyConnection,
    creators: &str,
    registrants: &str,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT id, action, detail FROM instance_audit WHERE action IN ('server.create', 'profile.join', 'profile.leave') OR (target IN ($1, $2) AND action IN ('settings.change', 'settings.config'))",
    )
    .bind(creators)
    .bind(registrants)
    .fetch_all(&mut *conn)
    .await
}

pub(crate) async fn audit_set_detail(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    detail: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE instance_audit SET detail = $1 WHERE id = $2")
        .bind(detail)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Takes the account `username` out of the entries it made or that are about it.
pub(crate) async fn audit_forget(
    conn: &mut sqlx::AnyConnection,
    username: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE instance_audit SET detail = '{}' WHERE target = $1 AND action = 'user.create'",
    )
    .bind(username)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE instance_audit SET actor = NULL WHERE actor = $1")
        .bind(username)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE instance_audit SET target = NULL WHERE target = $1 AND (action LIKE 'user.%'
            OR action IN ('server.add_member', 'staff.p2p_data', 'registration.code_use',
                'site_admin.grant', 'site_admin.revoke', 'profile.assign', 'profile.exception',
                'policy.exception', 'sso.groups_missing'))",
    )
    .bind(username)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Up to `limit` entries older than `before`, newest first.
pub(crate) async fn audit_page(
    db: &Db,
    _: &SiteAdmin,
    before: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT id, at, actor, action, target, detail FROM instance_audit WHERE id < $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(before)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// The time and detail of the last `limit` entries `actor` made with `action` on `target`
/// since `since`, newest first.
pub(crate) async fn audit_by<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Any>,
    actor: &str,
    (action, target): (&str, &str),
    since: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT at, detail FROM instance_audit WHERE actor = $1 AND action = $2 AND target = $3 AND at > $4 ORDER BY id DESC LIMIT $5",
    )
    .bind(actor)
    .bind(action)
    .bind(target)
    .bind(since)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// The detail of the last `limit` entries `actor` made with `action` since `since`, newest
/// first.
pub(crate) async fn audit_details(
    db: &Db,
    actor: &str,
    action: &str,
    since: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT detail FROM instance_audit WHERE actor = $1 AND action = $2 AND at > $3 ORDER BY id DESC LIMIT $4",
    )
    .bind(actor)
    .bind(action)
    .bind(since)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// The kind and version of each stored brand image.
pub(crate) async fn brand_versions(db: &Db) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT kind, etag FROM brand_assets")
        .fetch_all(db)
        .await
}

pub(crate) async fn put_brand(
    conn: &mut sqlx::AnyConnection,
    _: &SiteAdmin,
    kind: &str,
    bytes: Vec<u8>,
    etag: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO brand_assets(kind, bytes, etag, updated_at) VALUES($1, $2, $3, $4) ON CONFLICT(kind) DO UPDATE SET bytes = excluded.bytes, etag = excluded.etag, updated_at = excluded.updated_at",
    )
    .bind(kind)
    .bind(bytes)
    .bind(etag)
    .bind(at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Removes the brand image `kind`. The number of rows removed.
pub(crate) async fn delete_brand(
    conn: &mut sqlx::AnyConnection,
    _: &SiteAdmin,
    kind: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM brand_assets WHERE kind = $1")
        .bind(kind)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// The bytes and version of the brand image `kind`.
pub(crate) async fn brand(db: &Db, kind: &str) -> sqlx::Result<Option<(Vec<u8>, String)>> {
    sqlx::query("SELECT bytes, etag FROM brand_assets WHERE kind = $1")
        .bind(kind)
        .fetch_optional(db)
        .await?
        .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
        .transpose()
}

/// The announcements that have not ended at `at` and that `viewer` has not dismissed: the
/// message of each is blank until it starts.
pub(crate) async fn announcements_for(
    db: &Db,
    at: i64,
    viewer: Option<String>,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT a.id, CASE WHEN a.starts_at <= $1 THEN a.message ELSE '' END, a.starts_at, a.ends_at FROM announcements a WHERE a.ends_at > $1 AND NOT EXISTS (SELECT 1 FROM announcement_dismissals d WHERE d.announcement_id = a.id AND d.username = $2) ORDER BY a.starts_at, a.id")
        .bind(at).bind(viewer).fetch_all(db).await
}

/// Notes that `username` dismissed the announcement `id`, while it shows at `at`.
pub(crate) async fn dismiss_announcement(
    db: &Db,
    username: &str,
    id: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO announcement_dismissals(username, announcement_id) SELECT $1, id FROM announcements WHERE id = $2 AND starts_at <= $3 AND ends_at > $3 ON CONFLICT DO NOTHING")
        .bind(username).bind(id).bind(at).execute(db).await?;
    Ok(())
}

/// The announcements that have not ended at `at`.
pub(crate) async fn announcements(db: &Db, _: &SiteAdmin, at: i64) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT id, message, starts_at, ends_at FROM announcements WHERE ends_at > $1 ORDER BY starts_at, id")
        .bind(at).fetch_all(db).await
}

/// A new announcement.
pub(crate) struct NewAnnouncement<'a> {
    pub(crate) id: &'a str,
    pub(crate) message: &'a str,
    pub(crate) starts_at: i64,
    pub(crate) ends_at: i64,
}

/// Queues the announcement after dropping the ones that ended by `at`, one schedule at a time
/// across server copies. `false` when the queue is full.
pub(crate) async fn schedule_announcement(
    conn: &mut sqlx::AnyConnection,
    _: &SiteAdmin,
    new: &NewAnnouncement<'_>,
    at: i64,
) -> sqlx::Result<bool> {
    sqlx::query("UPDATE settings SET value = value WHERE key = 'instance_id'")
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM announcements WHERE ends_at <= $1")
        .bind(at)
        .execute(&mut *conn)
        .await?;
    let added = sqlx::query("INSERT INTO announcements(id,message,starts_at,ends_at) SELECT $1,$2,$3,$4 WHERE (SELECT COUNT(*) FROM announcements) < 64")
        .bind(new.id).bind(new.message).bind(new.starts_at).bind(new.ends_at).execute(&mut *conn).await?;
    Ok(added.rows_affected() > 0)
}

/// Removes the announcement `id`. The number of rows removed.
pub(crate) async fn remove_announcement(
    conn: &mut sqlx::AnyConnection,
    _: &SiteAdmin,
    id: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM announcements WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}
