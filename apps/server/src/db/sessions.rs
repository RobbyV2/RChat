//! The sessions of one account: each statement names the account, and the ones a session may
//! run name the session's own stored token and the cutoffs a live session is newer than.

use sqlx::AnyConnection;
use sqlx::any::AnyRow;

/// The session a request came with.
pub(crate) struct Live<'a> {
    pub(crate) account: &'a str,
    /// Its token as stored.
    pub(crate) token: &'a str,
    pub(crate) born_after: i64,
    pub(crate) used_after: i64,
}

/// Holds the row of `account` while it still has the password `hash` and the recovery key
/// `recovery_pub` and is not suspended. The number of rows held.
pub(crate) async fn hold_account(
    conn: &mut AnyConnection,
    account: &str,
    hash: &str,
    recovery_pub: Option<&str>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE users SET username = username WHERE username = $1 AND password_hash = $2 AND (recovery_pub = $3 OR (recovery_pub IS NULL AND CAST($3 AS TEXT) IS NULL)) AND suspended_at IS NULL")
        .bind(account).bind(hash).bind(recovery_pub)
        .execute(&mut *conn).await?.rows_affected())
}

/// The sign-in notice of the session while it is live and its account is neither suspended nor
/// being deleted; `lock` holds the session's row until the transaction ends (Postgres).
pub(crate) async fn notice(
    conn: &mut AnyConnection,
    session: &Live<'_>,
    lock: bool,
) -> sqlx::Result<Option<AnyRow>> {
    let sql = "SELECT t.notice_id, t.notice_client, t.notice_at, (SELECT n.sso_provider FROM tokens n WHERE n.username=t.username AND n.session_id=t.notice_id AND n.sso_two_factor IS NOT NULL) AS notice_provider FROM tokens t JOIN users u ON u.username = t.username WHERE t.username = $1 AND t.token = $2 AND t.created_at >= $3 AND (t.created_at >= $4 OR t.last_used_at >= $4) AND u.suspended_at IS NULL AND u.password_hash <> '!purging'";
    let lock = if lock && conn.backend_name() == "PostgreSQL" {
        " FOR UPDATE OF t"
    } else {
        ""
    };
    sqlx::query(sqlx::AssertSqlSafe(format!("{sql}{lock}")))
        .bind(session.account)
        .bind(session.token)
        .bind(session.born_after)
        .bind(session.used_after)
        .fetch_optional(&mut *conn)
        .await
}

/// Whether the live session `id` of the account is the session itself (1) or another (0):
/// `None` when the account has no such live session.
pub(crate) async fn is_own(
    conn: &mut AnyConnection,
    session: &Live<'_>,
    id: &str,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT CASE WHEN token = $1 THEN CAST(1 AS BIGINT) ELSE CAST(0 AS BIGINT) END FROM tokens WHERE username = $2 AND session_id = $3 AND created_at >= $4 AND (created_at >= $5 OR last_used_at >= $5)")
        .bind(session.token).bind(session.account).bind(id).bind(session.born_after).bind(session.used_after).fetch_optional(conn).await
}

/// Whether a session of `account` has no handle yet.
pub(crate) async fn any_without_handle(
    conn: &mut AnyConnection,
    account: &str,
) -> sqlx::Result<bool> {
    let missing: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(1 AS BIGINT) FROM tokens WHERE username = $1 AND session_id IS NULL LIMIT 1",
    )
    .bind(account)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(missing.is_some())
}

/// The stored policy for the addresses of sessions.
pub(crate) async fn address_policy(conn: &mut AnyConnection) -> sqlx::Result<String> {
    sqlx::query_scalar("SELECT value FROM settings WHERE key = 'session_addresses'")
        .fetch_one(&mut *conn)
        .await
}

/// Up to 51 live sessions of the account, the session itself first, then by last activity:
/// the ones after the cursor `after` (activity, session id) when given.
pub(crate) async fn listed(
    conn: &mut AnyConnection,
    session: &Live<'_>,
    after: Option<(i64, &str)>,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT * FROM (SELECT session_id, client_label, sign_in_method, sso_provider, sso_two_factor, amr, created_at, first_address, first_network, last_address, last_network, CASE WHEN token = $2 THEN CAST(1 AS BIGINT) ELSE CAST(0 AS BIGINT) END AS current_row, CASE WHEN last_used_at > created_at THEN last_used_at ELSE created_at END AS activity FROM tokens WHERE username = $1 AND created_at >= $3 AND (created_at >= $4 OR last_used_at >= $4) AND session_id IS NOT NULL) s WHERE CAST($5 AS BIGINT) = 0 OR (current_row = 0 AND (activity < $6 OR (activity = $6 AND session_id > $7))) ORDER BY current_row DESC, activity DESC, session_id LIMIT 51")
        .bind(session.account).bind(session.token).bind(session.born_after).bind(session.used_after)
        .bind(i64::from(after.is_some())).bind(after.map_or(0, |c| c.0)).bind(after.map_or("", |c| c.1)).fetch_all(&mut *conn).await
}

/// Clears the sign-in notice `id` of the session. The number of rows changed.
pub(crate) async fn dismiss_notice(
    conn: &mut AnyConnection,
    session: &Live<'_>,
    id: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE tokens SET notice_id=NULL, notice_client=NULL, notice_at=NULL WHERE token=$1 AND username=$2 AND notice_id=$3")
        .bind(session.token).bind(session.account).bind(id).execute(&mut *conn).await?.rows_affected())
}

/// Ends the session `id` of `account`. The number of rows removed.
pub(crate) async fn end(conn: &mut AnyConnection, account: &str, id: &str) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("DELETE FROM tokens WHERE username = $1 AND session_id = $2")
            .bind(account)
            .bind(id)
            .execute(&mut *conn)
            .await?
            .rows_affected(),
    )
}
