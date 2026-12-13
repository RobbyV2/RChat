//! Guest sessions, shared by servers of this instance and P2P servers published here: the
//! private session a guest's first send makes, its renewal, the hashed client address, the
//! moderator pause of a session and of its address, and the limit on new sessions per address.

use std::sync::LazyLock;
use std::time::Duration;

use axum::http::HeaderMap;
use hmac::{Hmac, KeyInit, Mac};
use sqlx::Row;
use tokio::time::Instant;

use super::{ApiError, ProfanityTarget, budget, check_profanity};
use crate::db::{Db, pool_key, secret_key};
use crate::identity::random_id;
use crate::limits::bucket::{Keyed, Policy};

static NEW_SESSIONS: LazyLock<Keyed> = LazyLock::new(|| {
    Keyed::new(
        Policy::Window {
            limit: 20,
            window: Duration::from_secs(3600),
        },
        100_000,
    )
});

/// How long an unused guest session lasts, and how long a moderator pause of guest text lasts.
pub(crate) const SESSION_TTL: i64 = 30 * 86400;
pub(crate) const PAUSE: i64 = 600;

/// Where a guest writes: a server of this instance, or a P2P server published here (by its
/// publication id).
#[derive(Clone, Copy)]
pub(crate) enum GuestPlace<'a> {
    Server(&'a str),
    Room(&'a str),
}

impl GuestPlace<'_> {
    fn key(&self) -> &str {
        match self {
            Self::Server(name) => name,
            Self::Room(publication) => publication,
        }
    }

    /// The session table and the column that names the place in it.
    fn table(&self) -> (&'static str, &'static str) {
        match self {
            Self::Server(_) => ("guest_chat_sessions", "server"),
            Self::Room(_) => ("room_guest_sessions", "publication"),
        }
    }

    /// A new guest's public id in the place.
    fn author(&self) -> String {
        let id = &random_id()[..16];
        match self {
            Self::Server(_) => format!("@guest:{id}"),
            Self::Room(_) => id.to_string(),
        }
    }

    /// Checks guest text against the instance's filter. The filter never reads P2P content.
    pub(crate) async fn check_text(&self, db: &Db, content: &str) -> Result<(), ApiError> {
        match self {
            Self::Server(_) => check_profanity(db, ProfanityTarget::Messages, content).await,
            Self::Room(_) => Ok(()),
        }
    }

    fn sql(&self, query: &str) -> sqlx::AssertSqlSafe<String> {
        let (table, column) = self.table();
        sqlx::AssertSqlSafe(query.replace("{table}", table).replace("{place}", column))
    }
}

/// The client address of this request, keyed to the place and hashed.
pub(crate) async fn address(db: &Db, place: &GuestPlace<'_>) -> Result<String, ApiError> {
    let addr = budget::client()
        .map(budget::group)
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&crate::db::pepper(db).await?)
        .expect("HMAC accepts any key length");
    match place {
        GuestPlace::Server(_) => mac.update(b"guest chat address\0"),
        GuestPlace::Room(_) => mac.update(b"room guest address\0"),
    }
    mac.update(place.key().as_bytes());
    mac.update(&[0]);
    mac.update(addr.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// The refusal of a paused guest's send.
pub(crate) fn paused() -> ApiError {
    ApiError::locked_by(
        "Guest posting is paused by a moderator for up to 10 minutes",
        "pause",
        None,
    )
}

fn session_of(headers: &HeaderMap) -> Option<&str> {
    headers.get("x-guest-session").and_then(|v| v.to_str().ok())
}

/// Until when a moderator pause applies to this guest in the place: their session, or any
/// session from their address.
pub(crate) async fn paused_until(
    db: &Db,
    place: &GuestPlace<'_>,
    headers: &HeaderMap,
    at: i64,
) -> Result<Option<i64>, ApiError> {
    let row = sqlx::query(place.sql("SELECT MAX(blocked_until) FROM {table} WHERE {place} = $1 AND (address = $2 OR secret = $3) AND blocked_until > $4"))
        .bind(place.key())
        .bind(address(db, place).await?)
        .bind(session_of(headers).map(secret_key))
        .bind(at)
        .fetch_one(db)
        .await?;
    Ok(row.try_get(0)?)
}

/// The guest session a send uses: the one the request presents, renewed, or a new one, limited
/// per address. A session or address under a moderator pause is refused.
pub(crate) async fn acquire(
    db: &Db,
    tx: &mut sqlx::AnyConnection,
    place: &GuestPlace<'_>,
    headers: &HeaderMap,
    addr: &str,
    t: i64,
) -> Result<(String, String), ApiError> {
    let expired =
        || crate::api::access::refused_login(crate::api::access::Login::GuestSessionExpired);
    let (session, author) = match headers.get("x-guest-session") {
        Some(raw) => {
            let raw = raw.to_str().map_err(|_| expired())?;
            let row = sqlx::query(place.sql("UPDATE {table} SET last_used = $3 WHERE secret = $1 AND {place} = $2 AND last_used > $4 RETURNING author, blocked_until"))
                .bind(secret_key(raw))
                .bind(place.key())
                .bind(t)
                .bind(t - SESSION_TTL)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(expired)?;
            if row.try_get::<i64, _>(1)? > t {
                return Err(paused());
            }
            (raw.to_owned(), row.try_get::<String, _>(0)?)
        }
        None => {
            if !NEW_SESSIONS.take(&format!("{}:{addr}", pool_key(db)), 1.0, Instant::now()) {
                return Err(budget::slow_down());
            }
            let raw = random_id();
            let author = place.author();
            sqlx::query(place.sql("INSERT INTO {table}(secret, {place}, author, address, last_used) VALUES($1, $2, $3, $4, $5)"))
                .bind(secret_key(&raw))
                .bind(place.key())
                .bind(&author)
                .bind(addr)
                .bind(t)
                .execute(&mut *tx)
                .await?;
            (raw, author)
        }
    };
    if sqlx::query(place.sql(
        "SELECT 1 FROM {table} WHERE {place} = $1 AND address = $2 AND blocked_until > $3 LIMIT 1",
    ))
    .bind(place.key())
    .bind(addr)
    .bind(t)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(paused());
    }
    sqlx::query(place.sql("UPDATE {table} SET address = $2 WHERE secret = $1 AND address <> $2"))
        .bind(secret_key(&session))
        .bind(addr)
        .execute(&mut *tx)
        .await?;
    Ok((session, author))
}

/// Pauses the sessions of guest `author` in the place until `until`, and through them their
/// address. Gives how many sessions it paused.
pub(crate) async fn pause(
    tx: &mut sqlx::AnyConnection,
    place: &GuestPlace<'_>,
    author: &str,
    until: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        place.sql("UPDATE {table} SET blocked_until = $3 WHERE {place} = $1 AND author = $2"),
    )
    .bind(place.key())
    .bind(author)
    .bind(until)
    .execute(&mut *tx)
    .await?
    .rows_affected())
}
