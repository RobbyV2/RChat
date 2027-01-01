//! Account rows and banned names: each is written here with the look-alike keys of its name.

use sqlx::any::AnyRow;
use sqlx::{AnyConnection, Row};

use crate::api::placeholders;
use crate::db::Db;

/// The row of a new account. `username` is the lowercase name the account signs in with.
pub struct NewUser<'a> {
    pub username: &'a str,
    pub display_name: &'a str,
    pub password_hash: &'a str,
    pub password_kind: &'a str,
    pub avatar_kind: &'a str,
    pub avatar_color: Option<&'a str>,
    pub is_site_admin: bool,
    pub created_at: i64,
}

/// Why `insert_user` added no account.
#[derive(Debug)]
pub enum NotAdded {
    Refused(crate::api::names::Refusal),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for NotAdded {
    fn from(e: sqlx::Error) -> NotAdded {
        NotAdded::Db(e)
    }
}

/// A count of what one owner keeps, held until the transaction ends: only `hold_count` makes
/// one, and the queries that count toward a cap take it.
pub(crate) struct CountHeld(());

/// On Postgres, holds the `what` of `owner` (an account, or `""` for the whole site) until the
/// transaction ends, so the requests that count them and then add one run one after another
/// (SQLite has one writer).
pub(crate) async fn hold_count(
    conn: &mut AnyConnection,
    what: &'static str,
    owner: &str,
) -> sqlx::Result<CountHeld> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("kept {what}:{owner}"))
            .execute(&mut *conn)
            .await?;
    }
    Ok(CountHeld(()))
}

/// Holds the lock on new usernames until the transaction ends (on Postgres; SQLite has one
/// writer), so accounts are added one at a time. Whoever counts the accounts to decide what a
/// new one becomes takes it before counting.
pub async fn lock_new_usernames(conn: &mut AnyConnection) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind("new usernames")
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Adds an account in the caller's transaction. Every account creation goes through here. It
/// refuses a username or display name that holds a hidden character or passes for a taken or
/// banned username (`names::refusal`), and stores the look-alike keys of the username
/// (`names::username_keys`) that later names are checked against. On Postgres it holds the lock
/// on new usernames until the transaction ends, so two look-alikes can not be added at once; a
/// caller that also locks a server takes that lock first, as `register` does.
pub async fn insert_user(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    user: NewUser<'_>,
) -> Result<(), NotAdded> {
    lock_new_usernames(tx).await?;
    if let Some(refusal) = crate::api::names::refusal(tx, user.username, user.display_name).await? {
        return Err(NotAdded::Refused(refusal));
    }
    write_user(&mut **tx, user).await?;
    Ok(())
}

/// The one insert into `users`, with the keys of the username. A test
/// (`accounts_are_only_inserted_with_their_keys`) fails on any other.
async fn write_user<'e, E>(ex: E, user: NewUser<'_>) -> sqlx::Result<()>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    let NewUser {
        username,
        display_name,
        password_hash,
        password_kind,
        avatar_kind,
        avatar_color,
        is_site_admin,
        created_at,
    } = user;
    let (key, alt) = crate::api::names::username_keys(username, display_name);
    sqlx::query(
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, avatar_color, is_site_admin, created_at, username_key, username_key_alt, site_admin_at, site_admin_source) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(username)
    .bind(display_name)
    .bind(password_hash)
    .bind(password_kind)
    .bind(avatar_kind)
    .bind(avatar_color)
    .bind(i64::from(is_site_admin))
    .bind(created_at)
    .bind(key)
    .bind(alt)
    .bind(is_site_admin.then_some(created_at))
    .bind(is_site_admin.then_some("first"))
    .execute(ex)
    .await?;
    Ok(())
}

/// Accounts for tests, written the way every account is but without `insert_user`'s refusals, so
/// tests can hold accounts from before the look-alike rule.
#[cfg(test)]
impl<'a> NewUser<'a> {
    /// `username` shown as itself, with no password and an identicon, created at 0.
    pub(crate) fn plain(username: &'a str) -> Self {
        Self {
            username,
            display_name: username,
            password_hash: "",
            password_kind: "text",
            avatar_kind: "identicon",
            avatar_color: None,
            is_site_admin: false,
            created_at: 0,
        }
    }

    pub(crate) fn shown(self, display_name: &'a str) -> Self {
        Self {
            display_name,
            ..self
        }
    }

    pub(crate) fn hash(self, password_hash: &'a str) -> Self {
        Self {
            password_hash,
            ..self
        }
    }

    pub(crate) fn kind(self, password_kind: &'a str) -> Self {
        Self {
            password_kind,
            ..self
        }
    }

    pub(crate) fn color(self, color: &'a str) -> Self {
        Self {
            avatar_kind: "color",
            avatar_color: Some(color),
            ..self
        }
    }

    pub(crate) fn admin(self, is_site_admin: bool) -> Self {
        Self {
            is_site_admin,
            ..self
        }
    }

    pub(crate) fn at(self, created_at: i64) -> Self {
        Self { created_at, ..self }
    }

    pub(crate) async fn add<'e, E>(self, ex: E)
    where
        E: sqlx::Executor<'e, Database = sqlx::Any>,
    {
        write_user(ex, self).await.expect("user");
    }

    /// Adds the account with a recovery key, which the app sets through its own endpoint.
    pub(crate) async fn add_recoverable(self, db: &Db, key: Option<&str>, set_at: Option<i64>) {
        let username = self.username;
        self.add(db).await;
        sqlx::query("UPDATE users SET recovery_pub = $1, recovery_set_at = $2 WHERE username = $3")
            .bind(key)
            .bind(set_at)
            .bind(username)
            .execute(db)
            .await
            .expect("recovery key");
    }
}

/// Bans the name `key` with its look-alike keys (`names::username_keys`, also of the account's
/// display name), so new accounts can not pass for it either. `false` when it was banned before.
pub(crate) async fn ban_name(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
) -> sqlx::Result<bool> {
    let shown = crate::db::user_row(&mut **tx, key)
        .await?
        .map(|user| user.display_name);
    let (username_key, alt) =
        crate::api::names::username_keys(key, shown.as_deref().unwrap_or(key));
    sqlx::query(
        "INSERT INTO banned_usernames(username, username_key, username_key_alt) VALUES($1, $2, $3) ON CONFLICT(username) DO NOTHING",
    )
    .bind(key)
    .bind(username_key)
    .bind(alt)
    .execute(&mut **tx)
    .await
    .map(|done| done.rows_affected() > 0)
}

/// The accounts among `names` that are not being deleted.
pub(crate) async fn live_users(db: &Db, names: &[String]) -> sqlx::Result<Vec<String>> {
    let mut out = Vec::new();
    for chunk in names.chunks(500) {
        if chunk.is_empty() {
            continue;
        }
        let sql = format!(
            "SELECT username FROM users WHERE password_hash <> '!purging' AND username IN ({})",
            placeholders(1, chunk.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for n in chunk {
            query = query.bind(n);
        }
        for r in query.fetch_all(db).await? {
            out.push(r.try_get(0)?);
        }
    }
    Ok(out)
}

/// How many P2P backups and synced identities the instance holds for `account`.
pub(crate) async fn p2p_counts(
    conn: &mut sqlx::AnyConnection,
    account: &str,
) -> sqlx::Result<(i64, i64)> {
    let row = sqlx::query(
        "SELECT (SELECT COUNT(*) FROM p2p_backups WHERE username = $1), (SELECT COUNT(*) FROM p2p_identities WHERE username = $1)",
    )
    .bind(account)
    .fetch_one(&mut *conn)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

/// Up to `limit` sessions made before `born_after`, or made and last used before
/// `used_after`: the stored token and the account of each.
pub(crate) async fn stale_sessions(
    db: &Db,
    born_after: i64,
    used_after: i64,
    limit: i64,
) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT token, username FROM tokens WHERE created_at < $1 OR (last_used_at < $2 AND created_at < $2) LIMIT $3")
        .bind(born_after)
        .bind(used_after)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Ends the sessions with the stored tokens `tokens`. The number ended.
pub(crate) async fn end_sessions_by_token(db: &Db, tokens: &[String]) -> sqlx::Result<u64> {
    let sql = format!(
        "DELETE FROM tokens WHERE token IN ({})",
        (1..=tokens.len())
            .map(|i| format!("${i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for token in tokens {
        query = query.bind(token);
    }
    Ok(query.execute(db).await?.rows_affected())
}

/// 1 when an account exists, else 0.
pub(crate) async fn any_account(conn: &mut AnyConnection) -> sqlx::Result<i64> {
    sqlx::query("SELECT COUNT(*) FROM (SELECT 1 FROM users LIMIT 1) t")
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)
}

/// Admits a password change attempt of the session `key` on `day` at `t`, a few seconds after
/// the one before: the failures counted for the day, or `None` when it comes too soon.
pub(crate) async fn admit_change(
    db: &Db,
    key: &str,
    day: &str,
    t: i64,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(
        "INSERT INTO change_attempts(session, day, failures, last_at) VALUES($1, $2, 0, $3) ON CONFLICT(session) DO UPDATE SET failures = CASE WHEN change_attempts.day = excluded.day THEN change_attempts.failures ELSE 0 END, day = excluded.day, last_at = excluded.last_at WHERE change_attempts.day <> excluded.day OR excluded.last_at - change_attempts.last_at >= 3 RETURNING failures",
    )
    .bind(key)
    .bind(day)
    .bind(t)
    .fetch_optional(db)
    .await
}

pub(crate) async fn note_change_failure(db: &Db, key: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE change_attempts SET failures = failures + 1 WHERE session = $1")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}

/// Holds the row of `username` while it still has the password `hash` and is not suspended.
/// The number of rows held.
/// Stores `fresh`, another hash of the same password, in place of `was`: nothing when the
/// password changed meanwhile.
pub(crate) async fn rehash(db: &Db, username: &str, was: &str, fresh: &str) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE users SET password_hash = $1 WHERE username = $2 AND password_hash = $3",
    )
    .bind(fresh)
    .bind(username)
    .bind(was)
    .execute(db)
    .await?
    .rows_affected())
}

pub(crate) async fn hold_password(
    conn: &mut AnyConnection,
    username: &str,
    hash: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE users SET password_hash = password_hash WHERE username = $1 AND password_hash = $2 AND suspended_at IS NULL",
    )
    .bind(username)
    .bind(hash)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// A password change by the account that holds the session `token`.
pub(crate) struct PasswordChange<'a> {
    pub(crate) hash: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) username: &'a str,
    pub(crate) was_hash: &'a str,
    pub(crate) created_at: i64,
    pub(crate) token: &'a str,
}

/// Stores the new password while the account still has the one it proved, is not suspended
/// and holds the session. The number of rows changed.
pub(crate) async fn change_password(
    conn: &mut AnyConnection,
    change: &PasswordChange<'_>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE users SET password_hash = $1, password_kind = $2 WHERE username = $3 AND password_hash = $4 AND created_at = $5 AND suspended_at IS NULL AND EXISTS (SELECT 1 FROM tokens WHERE username = $3 AND token = $6)",
    )
    .bind(change.hash)
    .bind(change.kind)
    .bind(change.username)
    .bind(change.was_hash)
    .bind(change.created_at)
    .bind(change.token)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Ends the session of `username` with the stored token `token`: the SSO provider it came
/// through (empty for none), or `None` when there was no such session.
pub(crate) async fn end_session(
    conn: &mut AnyConnection,
    token: &str,
    username: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar::<_, String>("DELETE FROM tokens WHERE token = $1 AND username = $2 RETURNING COALESCE(sso_provider, '')")
        .bind(token)
        .bind(username)
        .fetch_optional(conn).await
}

pub(crate) async fn set_avatar_look(
    conn: &mut AnyConnection,
    username: &str,
    kind: &str,
    color: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET avatar_kind = $1, avatar_color = $2, profile_updated_at = $4 WHERE username = $3")
        .bind(kind)
        .bind(color)
        .bind(username)
        .bind(crate::db::now())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_banner(
    conn: &mut AnyConnection,
    username: &str,
    color: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET banner_color = $1 WHERE username = $2")
        .bind(color)
        .bind(username)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Stores the bio of `username`: its sealed record when there is one, else `plain`.
pub(crate) async fn set_bio(
    conn: &mut AnyConnection,
    username: &str,
    plain: Option<&str>,
    sealed: Option<Vec<u8>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET bio = $1, bio_sealed = $2 WHERE username = $3")
        .bind(plain)
        .bind(sealed)
        .bind(username)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_appear_offline(
    conn: &mut AnyConnection,
    username: &str,
    hidden: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE users SET appear_offline = $1, presence_seq = presence_seq + 1 WHERE username = $2",
    )
    .bind(i64::from(hidden))
    .bind(username)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Ends every session of `username` except the one with the stored token `keep`. The number
/// ended.
pub(crate) async fn end_other_sessions(
    conn: &mut AnyConnection,
    username: &str,
    keep: &str,
) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("DELETE FROM tokens WHERE username = $1 AND token <> $2")
            .bind(username)
            .bind(keep)
            .execute(&mut *conn)
            .await?
            .rows_affected(),
    )
}

/// Gives `username` the display name `name`, with the look-alike keys of both.
pub(crate) async fn update_display_name(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    name: &str,
) -> sqlx::Result<()> {
    let (key, alt) = crate::api::names::username_keys(username, name);
    sqlx::query(
            "UPDATE users SET display_name = $1, username_key = $2, username_key_alt = $3, profile_updated_at = $5 WHERE username = $4",
        )
        .bind(name)
        .bind(key)
        .bind(alt)
        .bind(username)
        .bind(crate::db::now())
        .execute(conn)
        .await?;
    Ok(())
}

/// Marks the password of `username` as a temporary one issued at `t`.
pub(crate) async fn mark_temp_password(
    conn: &mut AnyConnection,
    username: &str,
    issued_by: Option<&str>,
    expires_at: Option<i64>,
    t: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO temp_passwords(username, issued_at, expires_at, issued_by) VALUES($1, $2, $3, $4) ON CONFLICT(username) DO UPDATE SET issued_at = excluded.issued_at, expires_at = excluded.expires_at, issued_by = excluded.issued_by",
    )
    .bind(username)
    .bind(t)
    .bind(expires_at)
    .bind(issued_by)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Gives `username` the password `hash`, unless the account is being deleted. The number of
/// rows changed.
pub(crate) async fn reset_password(
    conn: &mut AnyConnection,
    username: &str,
    hash: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE users SET password_hash = $1, password_kind = 'text' WHERE username = $2 AND password_hash <> '!purging'",
    )
    .bind(hash)
    .bind(username)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Forgets that the password of `username` is a temporary one. Whether it was.
pub(crate) async fn clear_temp_password(
    conn: &mut AnyConnection,
    username: &str,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM temp_passwords WHERE username = $1")
            .bind(username)
            .execute(&mut *conn)
            .await?
            .rows_affected()
            > 0,
    )
}

/// Stores the recovery challenge `nonce` of `username` until `expires_at`.
pub(crate) async fn add_challenge(
    db: &Db,
    nonce: &str,
    username: &str,
    expires_at: i64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES($1, $2, $3)")
        .bind(nonce)
        .bind(username)
        .bind(expires_at)
        .execute(db)
        .await?;
    Ok(())
}

/// Uses up the recovery challenge `nonce` of `username` while it stands at `t`. The number of
/// rows removed.
pub(crate) async fn take_challenge<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Any>,
    nonce: &str,
    username: &str,
    t: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM recovery_challenges WHERE nonce = $1 AND username = $2 AND expires_at >= $3",
    )
    .bind(nonce)
    .bind(username)
    .bind(t)
    .execute(db)
    .await?
    .rows_affected())
}

/// Whether one of `keys` (up to three) is a stored key of an account other than `me`.
pub(crate) async fn another_holds<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Any>,
    keys: &[String],
    me: &str,
) -> sqlx::Result<bool> {
    let Some(first) = keys.first() else {
        return Ok(false);
    };
    let key = |at: usize| keys.get(at).unwrap_or(first);
    Ok(sqlx::query(crate::api::names::OTHER_USERNAME_SQL)
        .bind(first)
        .bind(key(1))
        .bind(key(2))
        .bind(me)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// The accounts whose stored keys match the three keys of a name someone signs in with.
pub(crate) async fn alike(db: &Db, keys: [String; 3]) -> sqlx::Result<Vec<AnyRow>> {
    let [a, b, c] = keys;
    sqlx::query(crate::api::names::SIGN_IN_SQL)
        .bind(a)
        .bind(b)
        .bind(c)
        .fetch_all(db)
        .await
}

/// What a new name is checked against.
#[derive(Clone, Copy)]
pub(crate) enum NameCheck {
    /// The names of other accounts.
    Taken,
    /// The banned names.
    Banned,
}

/// Whether one of the six look-alike `keys` of a name `username` asks for is held that way.
pub(crate) async fn name_held(
    conn: &mut AnyConnection,
    check: NameCheck,
    keys: &[String],
    username: &str,
) -> sqlx::Result<bool> {
    let sql = match check {
        NameCheck::Taken => crate::api::names::TAKEN_SQL,
        NameCheck::Banned => crate::api::names::BANNED_SQL,
    };
    Ok(keys
        .iter()
        .fold(sqlx::query(sql), |query, key| query.bind(key))
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?
        .is_some())
}

/// A password set with the recovery phrase.
pub(crate) struct Recovered<'a> {
    pub(crate) hash: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) username: &'a str,
    pub(crate) was_hash: &'a str,
    pub(crate) recovery_pub: Option<&'a str>,
}

/// Stores the new password while the account still has the password and recovery key it was
/// read with and is not suspended. The number of rows changed.
pub(crate) async fn recover_password(
    conn: &mut AnyConnection,
    change: &Recovered<'_>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE users SET password_hash = $1, password_kind = $2 WHERE username = $3 AND password_hash = $4 AND recovery_pub = $5 AND suspended_at IS NULL",
    )
    .bind(change.hash)
    .bind(change.kind)
    .bind(change.username)
    .bind(change.was_hash)
    .bind(change.recovery_pub)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Whether `username` holds a session with the stored token `token`.
pub(crate) async fn holds_session(
    conn: &mut AnyConnection,
    token: &str,
    username: &str,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT username FROM tokens WHERE token = $1 AND username = $2")
            .bind(token)
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?
            .is_some(),
    )
}

/// Stores the recovery key of `username`, set at `t`. The number of rows changed.
pub(crate) async fn set_recovery_key(
    conn: &mut AnyConnection,
    username: &str,
    key: &str,
    t: i64,
) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("UPDATE users SET recovery_pub = $1, recovery_set_at = $2 WHERE username = $3")
            .bind(key)
            .bind(t)
            .bind(username)
            .execute(&mut *conn)
            .await?
            .rows_affected(),
    )
}

/// Removes the recovery key of `username`: whatever the account's state, or only when a live
/// account has one. Whether a row changed.
pub(crate) async fn clear_recovery_key(
    conn: &mut AnyConnection,
    username: &str,
    live_only: bool,
) -> sqlx::Result<bool> {
    let sql = match live_only {
        false => "UPDATE users SET recovery_pub = NULL, recovery_set_at = NULL WHERE username = $1",
        true => {
            "UPDATE users SET recovery_pub = NULL, recovery_set_at = NULL WHERE username = $1 AND recovery_pub IS NOT NULL AND password_hash <> '!purging'"
        }
    };
    Ok(sqlx::query(sql)
        .bind(username)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        == 1)
}

/// How many directory entries manage `username`.
pub(crate) async fn directory_entries(
    conn: &mut AnyConnection,
    username: &str,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM scim_users WHERE username = $1")
        .bind(username)
        .fetch_one(&mut *conn)
        .await
}

/// The sign-in providers linked to `username`.
pub(crate) async fn linked_providers(
    conn: &mut AnyConnection,
    username: &str,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT provider FROM sso_links WHERE username = $1")
        .bind(username)
        .fetch_all(&mut *conn)
        .await
}

const OWN_DELETION: &str = "kind = 'user' AND key = $1 AND self_requested = 1";

/// Calls off the deletion the account `key` asked for. `false` when none was waiting.
pub(crate) async fn cancel_deletion(conn: &mut AnyConnection, key: &str) -> sqlx::Result<bool> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM pending_purges WHERE {OWN_DELETION}"
    )))
    .bind(key)
    .execute(&mut *conn)
    .await
    .map(|done| done.rows_affected() > 0)
}

/// Takes only the request the sweep saw, if its wait is over.
pub(crate) async fn take_due_deletion(
    conn: &mut AnyConnection,
    key: &str,
    asked: i64,
    cutoff: i64,
) -> sqlx::Result<bool> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM pending_purges WHERE {OWN_DELETION} AND created_at = $2 AND created_at <= $3"
    )))
    .bind(key)
    .bind(asked)
    .bind(cutoff)
    .execute(&mut *conn)
    .await
    .map(|done| done.rows_affected() == 1)
}

/// When the account `key` asked to be deleted.
pub(crate) async fn deletion_asked<'e, E>(ex: E, key: &str) -> sqlx::Result<Option<i64>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT created_at FROM pending_purges WHERE {OWN_DELETION}"
    )))
    .bind(key)
    .fetch_optional(ex)
    .await
}

/// Notes at `t` that `username` asked to be deleted, unless it already waits.
pub(crate) async fn ask_deletion(
    conn: &mut AnyConnection,
    username: &str,
    t: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO pending_purges(kind, key, created_at, claimed_at, self_requested) VALUES('user', $1, $2, 0, 1) ON CONFLICT(kind, key) DO NOTHING",
    )
    .bind(username)
    .bind(t)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Ends every session of `username`.
pub(crate) async fn end_all_sessions(conn: &mut AnyConnection, username: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM tokens WHERE username = $1")
        .bind(username)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// How many sessions `username` holds, and how many servers that are not being deleted it is
/// a member of.
pub(crate) async fn footprint(db: &Db, username: &str) -> sqlx::Result<(i64, i64)> {
    let sessions = sqlx::query("SELECT COUNT(*) FROM tokens WHERE username = $1")
        .bind(username)
        .fetch_one(db)
        .await?
        .try_get::<i64, _>(0)?;
    let servers = sqlx::query("SELECT COUNT(*) FROM members m JOIN servers s ON s.name = m.server WHERE m.username = $1 AND COALESCE(s.password_hash, '') <> '!purging'")
        .bind(username)
        .fetch_one(db)
        .await?
        .try_get::<i64, _>(0)?;
    Ok((sessions, servers))
}
