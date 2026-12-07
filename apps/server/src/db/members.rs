//! Moderation writes on one member, each made only with the decision to moderate them.

pub(crate) mod profiles;

use rchat_automation::undo;

use crate::api::access::grants::{Acting, BanMembers, Lifted, TimeoutMembers};
use crate::automations::marks;
use crate::db::Db;

/// Bans the member until `expires_at` (`None`: until lifted), replacing a ban they hold.
pub(crate) async fn ban(
    conn: &mut sqlx::AnyConnection,
    ban: &Acting<BanMembers>,
    by: &str,
    at: i64,
    expires_at: Option<i64>,
    reason: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO server_bans(server, username, banned_by, created_at, expires_at, reason) VALUES($1, $2, $3, $4, $5, $6) ON CONFLICT(server, username) DO UPDATE SET banned_by = excluded.banned_by, created_at = excluded.created_at, expires_at = excluded.expires_at, reason = excluded.reason",
    )
    .bind(ban.server())
    .bind(ban.target())
    .bind(by)
    .bind(at)
    .bind(expires_at)
    .bind(reason)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Times the member out until `until`, replacing a timeout they hold.
pub(crate) async fn time_out(
    conn: &mut sqlx::AnyConnection,
    timeout: &Acting<TimeoutMembers>,
    by: &str,
    until: i64,
    reason: Option<&str>,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO member_timeouts(server, username, until, reason, set_by, created_at) VALUES($1, $2, $3, $4, $5, $6) ON CONFLICT(server, username) DO UPDATE SET until = excluded.until, reason = excluded.reason, set_by = excluded.set_by, created_at = excluded.created_at",
    )
    .bind(timeout.server())
    .bind(timeout.target())
    .bind(until)
    .bind(reason)
    .bind(by)
    .bind(at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Ends the member's timeout; the end and reason it had, if any.
pub(crate) async fn lift_timeout(
    conn: &mut sqlx::AnyConnection,
    untimeout: &Acting<TimeoutMembers>,
) -> sqlx::Result<Option<(i64, Option<String>)>> {
    sqlx::query_as(
        "DELETE FROM member_timeouts WHERE server = $1 AND username = $2 RETURNING until, reason",
    )
    .bind(untimeout.server())
    .bind(untimeout.target())
    .fetch_optional(&mut *conn)
    .await
}

/// Lifts the ban, unless someone else has set it since the decision, and ends the undo that
/// owned it. `false` when nothing was lifted.
pub(crate) async fn unban(conn: &mut sqlx::AnyConnection, lifted: &Lifted) -> sqlx::Result<bool> {
    marks::touch(
        &mut *conn,
        &undo::ban_key(lifted.server(), lifted.target()),
        None,
    )
    .await?;
    Ok(sqlx::query(
        "DELETE FROM server_bans WHERE server = $1 AND username = $2 AND COALESCE(banned_by, '') = $3",
    )
    .bind(lifted.server())
    .bind(lifted.target())
    .bind(lifted.banner())
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0)
}

/// Adds `username` to the default server `server` at signup, unless the server is being
/// deleted or bans them. The number of rows added.
pub(crate) async fn add_default(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
    t: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "INSERT INTO members(server, username, is_admin, joined_at) SELECT s.name, $2, 0, $3 FROM servers s WHERE s.name = $1 AND COALESCE(s.password_hash, '') <> '!purging' AND NOT EXISTS(SELECT 1 FROM server_bans b WHERE b.server = s.name AND b.username = $2 AND (b.expires_at IS NULL OR b.expires_at > $3))",
    )
    .bind(server)
    .bind(username)
    .bind(t)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Whether `username` is an admin of `server`, the permissions granted to them directly and
/// when they joined.
pub(crate) async fn facts(
    db: &Db,
    server: &str,
    username: &str,
) -> sqlx::Result<Option<sqlx::any::AnyRow>> {
    sqlx::query(
        "SELECT is_admin, perms, joined_at FROM members WHERE server = $1 AND username = $2",
    )
    .bind(server)
    .bind(username)
    .fetch_optional(db)
    .await
}

/// A ban that stands at `$3`.
pub(crate) const LIVE_BAN_SQL: &str = "SELECT 1 FROM server_bans WHERE server = $1 AND username = $2 AND (expires_at IS NULL OR expires_at > $3)";

/// Whether `username` is banned from `server` at `at`.
pub(crate) async fn banned<'e, E>(
    ex: E,
    server: &str,
    username: &str,
    at: i64,
) -> sqlx::Result<bool>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    Ok(sqlx::query(LIVE_BAN_SQL)
        .bind(server)
        .bind(username)
        .bind(at)
        .fetch_optional(ex)
        .await?
        .is_some())
}

/// Up to `limit` bans that ended at or before `t`, soonest first: the server and the member
/// of each.
pub(crate) async fn expired_bans(
    db: &Db,
    t: i64,
    limit: i64,
) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT server, username FROM server_bans WHERE expires_at IS NOT NULL AND expires_at <= $1 ORDER BY expires_at LIMIT $2")
        .bind(t)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Lifts the ban of `username` from `server` when it ended at or before `t`, with a
/// `member.unban` audit entry whose details are `details`. Whether it was lifted.
pub(crate) async fn lift_expired_ban(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
    t: i64,
    details: &str,
) -> sqlx::Result<bool> {
    let gone = sqlx::query("DELETE FROM server_bans WHERE server = $1 AND username = $2 AND expires_at IS NOT NULL AND expires_at <= $3")
        .bind(server)
        .bind(username)
        .bind(t)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    if gone > 0 {
        sqlx::query("INSERT INTO audit_log(server, actor, staff, action, target_kind, target_id, target_name, target_staff, details, created_at) VALUES($1, NULL, 0, 'member.unban', 'user', NULL, $2, 0, $3, $4)")
            .bind(server)
            .bind(username)
            .bind(details)
            .bind(t)
            .execute(&mut *conn)
            .await?;
    }
    Ok(gone > 0)
}

/// The timeouts of the members among `usernames` of `server` that run past `t`: the member,
/// the end and the reason of each.
pub(crate) async fn running_timeouts(
    db: &Db,
    server: &str,
    usernames: &[String],
    t: i64,
) -> sqlx::Result<Vec<sqlx::any::AnyRow>> {
    let sql = format!(
        "SELECT username, until, reason FROM member_timeouts WHERE server = $1 AND until > $2 AND username IN ({})",
        crate::api::placeholders(3, usernames.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server).bind(t);
    for name in usernames {
        query = query.bind(name);
    }
    query.fetch_all(db).await
}

/// The end and reason of the timeout of `username` in `server` that runs past `t`.
pub(crate) async fn timeout_of(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
    t: i64,
) -> sqlx::Result<Option<sqlx::any::AnyRow>> {
    sqlx::query(
        "SELECT until, reason FROM member_timeouts WHERE server = $1 AND username = $2 AND until > $3",
    )
    .bind(server)
    .bind(username)
    .bind(t)
    .fetch_optional(&mut *conn)
    .await
}

/// Holds the membership row of `username` in `server` until the transaction ends (Postgres).
pub(crate) async fn lock_member(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT 1 FROM members WHERE server = $1 AND username = $2 FOR UPDATE")
            .bind(server)
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The server and member of each timeout that ended in `(since, until]`.
pub(crate) async fn timeouts_ended(
    db: &Db,
    since: i64,
    until: i64,
) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT server, username FROM member_timeouts WHERE until > $1 AND until <= $2")
        .bind(since)
        .bind(until)
        .fetch_all(db)
        .await
}

/// Whether a timeout of `username` in `server` runs past `t`.
pub(crate) async fn timed_out(db: &Db, server: &str, username: &str, t: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM member_timeouts WHERE server = $1 AND username = $2 AND until > $3",
    )
    .bind(server)
    .bind(username)
    .bind(t)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// The end of the timeout of `username` in `server` that runs past `t`.
pub(crate) async fn timeout_end(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
    t: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "SELECT until FROM member_timeouts WHERE server = $1 AND username = $2 AND until > $3",
    )
    .bind(server)
    .bind(username)
    .bind(t)
    .fetch_optional(&mut *conn)
    .await
}
