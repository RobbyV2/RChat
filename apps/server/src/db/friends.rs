//! Friends, friend requests, the pings about them and privacy choices: rows between accounts,
//! read and written by username for the account that acts or is asked about.

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::access::joining::Joined;
use crate::api::access::switches::On;
use crate::api::friends::OUTGOING_MAX;
use crate::db::Db;
use rchat_settings::features::FriendRequests;

/// The stored privacy choices of `user`.
pub(crate) async fn privacy(db: &Db, user: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(
        "SELECT dms, friend_requests, profile, profile_remote FROM privacy WHERE username = $1",
    )
    .bind(user)
    .fetch_optional(db)
    .await
}

pub(crate) async fn set_privacy(
    db: &Db,
    user: &str,
    dms: &str,
    friend_requests: &str,
    profile: Option<&str>,
    profile_remote: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO privacy(username, dms, friend_requests, profile, profile_remote) VALUES($1, $2, $3, $4, $5) ON CONFLICT(username) DO UPDATE SET dms = excluded.dms, friend_requests = excluded.friend_requests, profile = excluded.profile, profile_remote = excluded.profile_remote",
    )
    .bind(user)
    .bind(dms)
    .bind(friend_requests)
    .bind(profile)
    .bind(profile_remote)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn are_friends(db: &Db, a: &str, b: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM friends WHERE username = $1 AND friend = $2")
            .bind(a)
            .bind(b)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
}

/// Whether `sender` has a friend request to `recipient` waiting.
pub(crate) async fn requested(db: &Db, sender: &str, recipient: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM friend_requests WHERE sender = $1 AND recipient = $2")
            .bind(sender)
            .bind(recipient)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
}

/// The friend requests waiting for `user` and the ones `user` sent, from and to accounts that
/// are not being deleted.
pub(crate) async fn request_counts(db: &Db, user: &str) -> sqlx::Result<(i64, i64)> {
    let incoming = sqlx::query("SELECT COUNT(*) FROM friend_requests r JOIN users u ON u.username = r.sender WHERE r.recipient = $1 AND u.password_hash <> '!purging'")
        .bind(user)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let outgoing = sqlx::query("SELECT COUNT(*) FROM friend_requests r JOIN users u ON u.username = r.recipient WHERE r.sender = $1 AND u.password_hash <> '!purging'")
        .bind(user)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    Ok((incoming, outgoing))
}

/// Whether `user` appears offline: also when there is no such account.
pub(crate) async fn appears_offline(db: &Db, user: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT appear_offline FROM users WHERE username = $1")
            .bind(user)
            .fetch_optional(db)
            .await?
            .map(|r| r.try_get::<i64, _>(0))
            .transpose()?
            .is_none_or(|v| v != 0),
    )
}

/// Up to `limit` friends of `user` with no block between them.
pub(crate) async fn unblocked_friends(
    db: &Db,
    user: &str,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT f.friend FROM friends f WHERE f.username = $1 AND NOT EXISTS(SELECT 1 FROM blocks b WHERE (b.blocker = f.username AND b.blocked = f.friend) OR (b.blocker = f.friend AND b.blocked = f.username)) LIMIT $2",
    )
    .bind(user)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// How many friend pings `user` has not seen, and the newest of them.
pub(crate) async fn unseen(db: &Db, user: &str) -> sqlx::Result<(i64, i64)> {
    let r = sqlx::query(
        "SELECT COUNT(*), COALESCE(MAX(id), 0) FROM friend_pings WHERE username = $1 AND seen = 0",
    )
    .bind(user)
    .fetch_one(db)
    .await?;
    Ok((r.try_get(0)?, r.try_get(1)?))
}

/// Stores a friend ping for `recipient` and keeps the newest `kept` unseen and `kept` seen
/// ones: its id.
pub(crate) async fn add_ping(
    db: &Db,
    recipient: &str,
    kind: &str,
    actor: &str,
    at: i64,
    kept: i64,
) -> sqlx::Result<i64> {
    let id: i64 = sqlx::query(
        "INSERT INTO friend_pings(username, kind, actor, created_at) VALUES($1, $2, $3, $4) RETURNING id",
    )
    .bind(recipient)
    .bind(kind)
    .bind(actor)
    .bind(at)
    .fetch_one(db)
    .await?
    .try_get(0)?;
    sqlx::query(
        "DELETE FROM friend_pings WHERE username = $1 AND seen = 0 AND id <= (SELECT id FROM friend_pings WHERE username = $1 AND seen = 0 ORDER BY id DESC LIMIT 1 OFFSET $2)",
    )
    .bind(recipient)
    .bind(kept)
    .execute(db)
    .await?;
    sqlx::query(
        "DELETE FROM friend_pings WHERE username = $1 AND seen <> 0 AND id <= (SELECT id FROM friend_pings WHERE username = $1 AND seen <> 0 ORDER BY id DESC LIMIT 1 OFFSET $2)",
    )
    .bind(recipient)
    .bind(kept)
    .execute(db)
    .await?;
    Ok(id)
}

/// Drops the unseen pings `actor` left `recipient`, of `kind` when one is named (not ``), and
/// the seen ones too when `seen_too`. The number of unseen ones dropped.
pub(crate) async fn drop_pings(
    db: &Db,
    recipient: &str,
    actor: &str,
    kind: &str,
    seen_too: bool,
) -> sqlx::Result<u64> {
    let gone = sqlx::query(
        "DELETE FROM friend_pings WHERE username = $1 AND actor = $2 AND seen = 0 AND ($3 = '' OR kind = $3)",
    )
    .bind(recipient)
    .bind(actor)
    .bind(kind)
    .execute(db)
    .await?
    .rows_affected();
    if seen_too {
        sqlx::query(
            "DELETE FROM friend_pings WHERE username = $1 AND actor = $2 AND seen <> 0 AND ($3 = '' OR kind = $3)",
        )
        .bind(recipient)
        .bind(actor)
        .bind(kind)
        .execute(db)
        .await?;
    }
    Ok(gone)
}

/// Marks the pings of `user` up to `until` seen and drops the seen ones made before `keep`.
/// The number marked.
pub(crate) async fn mark_seen(db: &Db, user: &str, until: i64, keep: i64) -> sqlx::Result<u64> {
    let changed = sqlx::query(
        "UPDATE friend_pings SET seen = 1 WHERE username = $1 AND seen = 0 AND id <= $2",
    )
    .bind(user)
    .bind(until)
    .execute(db)
    .await?
    .rows_affected();
    sqlx::query("DELETE FROM friend_pings WHERE username = $1 AND seen = 1 AND created_at < $2")
        .bind(user)
        .bind(keep)
        .execute(db)
        .await?;
    Ok(changed)
}

/// Locks the account row of `user` until the transaction ends (Postgres).
pub(crate) async fn lock_user(conn: &mut sqlx::AnyConnection, user: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT username FROM users WHERE username = $1 FOR NO KEY UPDATE")
        .bind(user)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(())
}

/// Whether either of `a` and `b` blocks the other.
pub(crate) async fn either_blocked(
    conn: &mut sqlx::AnyConnection,
    a: &str,
    b: &str,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM blocks WHERE (blocker = $1 AND blocked = $2) OR (blocker = $2 AND blocked = $1) LIMIT 1",
    )
    .bind(a)
    .bind(b)
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// Removes the friend request of `sender` to `recipient`. The number of rows removed.
pub(crate) async fn drop_request<'e, E>(ex: E, sender: &str, recipient: &str) -> sqlx::Result<u64>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    Ok(
        sqlx::query("DELETE FROM friend_requests WHERE sender = $1 AND recipient = $2")
            .bind(sender)
            .bind(recipient)
            .execute(ex)
            .await?
            .rows_affected(),
    )
}

pub(crate) async fn friend_count(conn: &mut sqlx::AnyConnection, user: &str) -> sqlx::Result<i64> {
    sqlx::query("SELECT COUNT(*) FROM friends WHERE username = $1")
        .bind(user)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)
}

/// Lists `friend` as a friend of `user` since `at`.
pub(crate) async fn add_friend(
    conn: &mut sqlx::AnyConnection,
    user: &str,
    friend: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO friends(username, friend, created_at) VALUES($1, $2, $3) ON CONFLICT(username, friend) DO NOTHING",
    )
    .bind(user)
    .bind(friend)
    .bind(at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Ends the friendship of `a` and `b`. The number of rows removed.
pub(crate) async fn unfriend<'e, E>(ex: E, a: &str, b: &str) -> sqlx::Result<u64>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    Ok(sqlx::query(
        "DELETE FROM friends WHERE (username = $1 AND friend = $2) OR (username = $2 AND friend = $1)",
    )
    .bind(a)
    .bind(b)
    .execute(ex)
    .await?
    .rows_affected())
}

/// Removes the friend requests between `a` and `b`, either way. The number of rows removed.
pub(crate) async fn drop_requests_between(
    conn: &mut sqlx::AnyConnection,
    a: &str,
    b: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM friend_requests WHERE (sender = $1 AND recipient = $2) OR (sender = $2 AND recipient = $1)",
    )
    .bind(a)
    .bind(b)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Who an account being deleted is tied to.
#[derive(Clone, Copy)]
pub(crate) enum Tied {
    Friends,
    RequestsSent,
    RequestsReceived,
    /// The accounts that hold an unseen friend ping from it.
    Pinged,
}

/// Up to `cap` usernames tied to `user` that way.
pub(crate) async fn tied_to(
    conn: &mut sqlx::AnyConnection,
    user: &str,
    tied: Tied,
    cap: i64,
) -> sqlx::Result<Vec<String>> {
    let sql = match tied {
        Tied::Friends => "SELECT friend FROM friends WHERE username = $1 LIMIT $2",
        Tied::RequestsSent => "SELECT recipient FROM friend_requests WHERE sender = $1 LIMIT $2",
        Tied::RequestsReceived => {
            "SELECT sender FROM friend_requests WHERE recipient = $1 LIMIT $2"
        }
        Tied::Pinged => {
            "SELECT DISTINCT username FROM friend_pings WHERE actor = $1 AND seen = 0 LIMIT $2"
        }
    };
    sqlx::query(sql)
        .bind(user)
        .bind(cap)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect()
}

/// Up to `take` friends of `viewer` whose username or display name matches `pattern`, by
/// display name, after the cursor `after` (lowercase display name, username) when given.
pub(crate) async fn page(
    db: &Db,
    viewer: &str,
    pattern: &str,
    after: Option<(&str, &str)>,
    take: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let base = "SELECT f.friend, u.display_name, u.avatar_kind, u.avatar_color, f.created_at, u.appear_offline, lower(u.display_name), u.avatar_image, u.reply_preference FROM friends f JOIN users u ON u.username = f.friend WHERE f.username = $1 AND u.password_hash <> '!purging' AND (lower(u.username) LIKE $2 ESCAPE '\\' OR lower(u.display_name) LIKE $2 ESCAPE '\\')";
    let order = "ORDER BY lower(u.display_name), f.friend";
    match after {
        Some((name, username)) => {
            let sql =
                format!("{base} AND (lower(u.display_name), f.friend) > ($3, $4) {order} LIMIT $5");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(viewer)
                .bind(pattern)
                .bind(name)
                .bind(username)
                .bind(take)
                .fetch_all(db)
                .await
        }
        None => {
            let sql = format!("{base} {order} LIMIT $3");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(viewer)
                .bind(pattern)
                .bind(take)
                .fetch_all(db)
                .await
        }
    }
}

/// Up to `take` friend requests to `user` (`incoming`) or from them, newest first, before the
/// cursor `before` (time, the other username) when given.
pub(crate) async fn requests(
    db: &Db,
    user: &str,
    incoming: bool,
    before: Option<(i64, &str)>,
    take: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let (me, other) = match incoming {
        true => ("r.recipient", "r.sender"),
        false => ("r.sender", "r.recipient"),
    };
    let base = format!(
        "SELECT {other}, u.display_name, u.avatar_kind, u.avatar_color, r.created_at, u.avatar_image, u.reply_preference FROM friend_requests r JOIN users u ON u.username = {other} WHERE {me} = $1 AND u.password_hash <> '!purging'"
    );
    let order = format!("ORDER BY r.created_at DESC, {other} DESC");
    match before {
        Some((at, name)) => {
            let sql = format!("{base} AND (r.created_at, {other}) < ($2, $3) {order} LIMIT $4");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(user)
                .bind(at)
                .bind(name)
                .bind(take)
                .fetch_all(db)
                .await
        }
        None => {
            let sql = format!("{base} {order} LIMIT $2");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(user)
                .bind(take)
                .fetch_all(db)
                .await
        }
    }
}

/// Adds `sender`'s friend request to `recipient` unless a cap, a block, the recipient's
/// privacy or an earlier request or friendship stops it. A recipient who takes requests from
/// people in their servers counts only servers both are in past the gate (`settings`).
/// `false` when it was not added.
pub(crate) async fn add_request(
    _on: &On<'_, FriendRequests>,
    conn: &mut sqlx::AnyConnection,
    settings: &crate::api::Settings,
    (sender, recipient): (&str, &str),
    at: i64,
    incoming_max: i64,
) -> sqlx::Result<bool> {
    let waiting = Joined::waiting_sql(settings);
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO friend_requests(sender, recipient, created_at) SELECT $1, $2, $3 WHERE (SELECT COUNT(*) FROM friend_requests WHERE sender = $1) < $4 AND (SELECT COUNT(*) FROM friend_requests WHERE recipient = $2) < $5 AND NOT EXISTS(SELECT 1 FROM friend_requests WHERE sender = $2 AND recipient = $1) AND NOT EXISTS(SELECT 1 FROM friends WHERE username = $1 AND friend = $2) AND NOT EXISTS(SELECT 1 FROM blocks WHERE (blocker = $1 AND blocked = $2) OR (blocker = $2 AND blocked = $1)) AND (COALESCE((SELECT friend_requests FROM privacy WHERE username = $2), 'everyone') = 'everyone' OR (COALESCE((SELECT friend_requests FROM privacy WHERE username = $2), 'everyone') = 'servers' AND EXISTS(SELECT 1 FROM members x JOIN members y ON y.server = x.server WHERE x.username = $1 AND y.username = $2 AND x.gate NOT IN {waiting} AND y.gate NOT IN {waiting}))) ON CONFLICT(sender, recipient) DO NOTHING",
    )))
    .bind(sender)
    .bind(recipient)
    .bind(at)
    .bind(OUTGOING_MAX)
    .bind(incoming_max)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0)
}

/// The accounts among `others` that are friends of `viewer`.
pub(crate) async fn among(
    db: &Db,
    viewer: &str,
    others: &[&str],
) -> sqlx::Result<std::collections::HashSet<String>> {
    let mut friends = std::collections::HashSet::with_capacity(others.len());
    if !others.is_empty() {
        let sql = format!(
            "SELECT friend FROM friends WHERE username = $1 AND friend IN ({})",
            crate::api::placeholders(2, others.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer);
        for name in others {
            query = query.bind(*name);
        }
        for r in query.fetch_all(db).await? {
            friends.insert(r.try_get(0)?);
        }
    }
    Ok(friends)
}

/// The friend requests `user` has waiting with others.
pub(crate) async fn sent_count(db: &Db, user: &str) -> sqlx::Result<i64> {
    sqlx::query("SELECT COUNT(*) FROM friend_requests WHERE sender = $1")
        .bind(user)
        .fetch_one(db)
        .await?
        .try_get(0)
}
