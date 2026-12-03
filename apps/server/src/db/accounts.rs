//! Account rows and banned names: each is written here with the look-alike keys of its name.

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
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, avatar_color, is_site_admin, created_at, username_key, username_key_alt) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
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
