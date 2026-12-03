//! Moderation writes on one member, each made only with the decision to moderate them.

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
