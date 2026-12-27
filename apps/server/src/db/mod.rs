pub(crate) mod accounts;
pub mod backup;
pub(crate) mod blocks;
mod channel_index;
pub(crate) mod channels;
pub mod cli;
pub(crate) mod content;
pub(crate) mod dms;
pub(crate) mod follows;
pub(crate) mod friends;
mod indexes;
pub(crate) mod instance;
pub(crate) mod invites;
pub(crate) mod job_queue;
pub(crate) mod kept;
pub(crate) mod letters;
pub(crate) mod media;
pub(crate) mod members;
pub(crate) mod messages;
mod migrate;
pub(crate) mod offline;
pub use offline::sqlite_lock_path;
pub(crate) mod p2p_hooks;
pub(crate) mod pictures;
mod pool;
pub(crate) mod purge;
pub(crate) mod replica;
pub(crate) mod reports;
pub(crate) mod roles;
mod schema;
mod secrets;
pub(crate) mod session_records;
pub(crate) mod sessions;
pub(crate) mod status;
mod sweep;
pub(crate) mod touch;
mod transfer;
mod uids;
pub(crate) mod webhooks;

pub use accounts::{NewUser, NotAdded, insert_user, lock_new_usernames};
pub(crate) use accounts::{ban_name, live_users, p2p_counts};

use sqlx::any::AnyRow;
use sqlx::{AnyConnection, Row};

#[cfg(test)]
pub(crate) use channel_index::build_step;
pub(crate) use channel_index::requeue_rekeyed;
#[cfg(test)]
pub(crate) use channel_index::tests::without_channel_index;
pub(crate) use channel_index::{Tokenizer, has_long_span, term_bucket};
pub use channel_index::{build_channel_index, has_channel_index};
pub use indexes::{Built, build_online};
#[cfg(test)]
pub(crate) use migrate::ROLE_ORDER_INIT;
pub use migrate::{ConfigChange, ConfigStart, SCHEMA_VERSION, trigger_version};
pub(crate) use migrate::{PINNED, apply_controls};
pub use pool::has_fts;
#[cfg(test)]
pub(crate) use pool::session_lookups;
#[cfg(test)]
pub(crate) use pool::set_fts;
#[cfg(test)]
pub(crate) use pool::temp_db_path;
pub use pool::{
    ConnectionBudget, Db, DbOptions, LightCommits, close, connection_budget, default_pool,
    has_accounts, is_sqlite, open, open_with, opened_limits, reader, ring, sqlite_file,
    stored_schema_version, take_config_start, writer_connections,
};
pub(crate) use pool::{begin_write, config_file, count_session_lookup, pool_key, writer};
#[cfg(test)]
pub(crate) use pool::{
    keyed_ring, keyed_ring_with, open_keyed, open_started, test_ring, test_sources,
};
#[cfg(test)]
pub(crate) use secrets::forget_pepper;
pub use secrets::{pepper, secret_key};
#[cfg(test)]
pub(crate) use sweep::{KEPT_USERS_SQL, sweep_stale_at};
pub use sweep::{
    ONBOARDING_LEFT_KEEP, PINGS_KEPT, PURGE_BATCH, SERVER_PASSWORD_KEEP, Swept, TIMEOUT_KEEP,
    purge_messages, sweep_stale,
};
pub(crate) use sweep::{delete_batched, expire_messages};
pub use touch::{
    GRANT_TOUCH_SECS, GRANT_TOUCHES_MAX, TOKEN_TOUCHES_MAX, flush_grant_touches,
    flush_token_touches, forget, queue_grant_touches, queue_token_touch, touch_interaction,
};
#[cfg(test)]
pub(crate) use touch::{grant_touch_queued, token_touch_queued};

/// Placeholder for `server_passwords.hash`: extra passwords are checked through `lookup`
/// only, so no second verifier is kept.
pub const NO_EXTRA_HASH: &str = "!lookup";

pub use rchat_wire::{AvatarKind, ChannelKind, MediaKind, ReplyPreference};

pub(crate) fn avatar_kind(s: &str) -> sqlx::Result<AvatarKind> {
    AvatarKind::from_text(s)
        .ok_or_else(|| sqlx::Error::Decode(format!("invalid avatar_kind: {s}").into()))
}

/// The choice in a row that selected `reply_preference`.
pub(crate) fn reply_preference(row: &AnyRow) -> sqlx::Result<Option<ReplyPreference>> {
    Ok(ReplyPreference::stored(
        row.try_get::<Option<String>, _>("reply_preference")?
            .as_deref(),
    ))
}

pub(crate) fn channel_kind(s: &str) -> sqlx::Result<ChannelKind> {
    ChannelKind::from_text(s)
        .ok_or_else(|| sqlx::Error::Decode(format!("invalid channel kind: {s}").into()))
}

/// Decodes the stored kind pair. Forums use the text kind in the legacy `kind` column so an
/// upgraded SQLite database keeps its original CHECK constraint.
#[allow(dead_code)]
pub(crate) fn channel_kind_columns(kind: &str, subkind: Option<&str>) -> sqlx::Result<ChannelKind> {
    if subkind == Some("forum") {
        return Ok(ChannelKind::Forum);
    }
    channel_kind(kind)
}

pub(crate) fn media_kind(s: &str) -> sqlx::Result<MediaKind> {
    MediaKind::from_text(s)
        .ok_or_else(|| sqlx::Error::Decode(format!("invalid media kind: {s}").into()))
}

#[derive(Clone)]
pub struct User {
    /// The account's number: given by the database, never changed and never reused. 0 for a
    /// stand-in that is no account.
    pub uid: i64,
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    pub password_kind: String,
    pub avatar_kind: AvatarKind,
    pub avatar_color: Option<String>,
    /// The id of the uploaded profile picture, when the account has one.
    pub avatar_image: Option<String>,
    pub banner_color: Option<String>,
    pub bio: Option<String>,
    /// The description stored sealed (`copies::BIOS`), in place of `bio`. Read with
    /// `copies::bio_of`.
    pub bio_sealed: Option<Vec<u8>>,
    /// The hidden site admin flag. Read with `staff`; tests set it directly.
    #[cfg(test)]
    pub is_site_admin: bool,
    #[cfg(not(test))]
    is_site_admin: bool,
    pub appear_offline: bool,
    pub created_at: i64,
    pub recovery_pub: Option<String>,
    pub recovery_set_at: Option<i64>,
    pub suspended_at: Option<i64>,
    /// When authenticator codes were turned on; `None` while they are off.
    pub totp_at: Option<i64>,
    /// Present only when a session lookup proves that the sign-in provider supplied MFA.
    pub(crate) sso_two_factor: Option<rchat_identity::signin::SsoMode>,
    /// Local code evidence for an SSO sign-in, including provider sessions with no code.
    /// Absent for password, recovery, and device-move sessions and for plain account reads.
    pub(crate) sso_local_otp: Option<bool>,
    /// Authority for this request. Grant requests can only reduce the account's powers.
    pub principal: crate::api::Principal,
    /// How the account asks to be answered; `None` without a preference.
    pub reply_preference: Option<ReplyPreference>,
    /// The temporary password the account still signs in with. Read with a session
    /// (`api::token_row`) and by `temp_password`; an account read any other way has `None`.
    pub temp: Option<TempPassword>,
}

impl User {
    /// The account's instance powers: `Some` only for the site admin.
    pub fn staff(&self) -> Option<Staff<'_>> {
        (self.is_site_admin && self.principal.staff_allowed()).then_some(Staff { user: self })
    }

    /// An account-like stand-in that is no account (a webhook's poster): `password_hash` marks
    /// it, and it holds no instance powers.
    pub fn stand_in(
        username: String,
        display_name: String,
        password_hash: &str,
        avatar_kind: AvatarKind,
        avatar_color: Option<String>,
    ) -> User {
        User {
            uid: 0,
            username,
            display_name,
            password_hash: password_hash.to_string(),
            password_kind: String::new(),
            avatar_kind,
            avatar_color,
            avatar_image: None,
            banner_color: None,
            bio: None,
            bio_sealed: None,
            is_site_admin: false,
            appear_offline: true,
            created_at: 0,
            recovery_pub: None,
            recovery_set_at: None,
            suspended_at: None,
            totp_at: None,
            sso_two_factor: None,
            sso_local_otp: None,
            principal: crate::api::Principal::Session,
            reply_preference: None,
            temp: None,
        }
    }

    /// The account as a plain member, without instance powers.
    pub fn plain(&self) -> User {
        User {
            is_site_admin: false,
            ..self.clone()
        }
    }
}

/// The site admin's instance powers. Only `User::staff` makes one.
#[derive(Clone, Copy)]
pub struct Staff<'a> {
    user: &'a User,
}

impl<'a> Staff<'a> {
    pub fn user(&self) -> &'a User {
        self.user
    }
}

/// The mark of an account whose password was issued for it and not yet replaced by its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TempPassword {
    pub issued_at: i64,
    /// When it stops signing in (unix seconds); `None` for never.
    pub expires_at: Option<i64>,
}

impl TempPassword {
    /// Whether it has expired at `t`: it does not sign in from then on.
    pub fn expired(&self, t: i64) -> bool {
        self.expires_at.is_some_and(|at| at <= t)
    }

    /// The mark in a row that selected `temp_passwords.issued_at AS temp_issued_at` and
    /// `temp_passwords.expires_at AS temp_expires_at`; `None` without those columns or without
    /// a mark.
    fn from_row(row: &AnyRow) -> Option<TempPassword> {
        let issued_at = row.try_get::<Option<i64>, _>("temp_issued_at").ok()??;
        Some(TempPassword {
            issued_at,
            expires_at: row
                .try_get::<Option<i64>, _>("temp_expires_at")
                .ok()
                .flatten(),
        })
    }
}

/// The temporary password mark of `username`, if its password is a temporary one.
pub async fn temp_password<'e, E>(ex: E, username: &str) -> sqlx::Result<Option<TempPassword>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT issued_at, expires_at FROM temp_passwords WHERE username = $1")
        .bind(username)
        .fetch_optional(ex)
        .await?
        .map(|row| {
            Ok(TempPassword {
                issued_at: row.try_get(0)?,
                expires_at: row.try_get(1)?,
            })
        })
        .transpose()
}

impl User {
    pub fn from_row(row: &AnyRow) -> sqlx::Result<User> {
        Ok(User {
            uid: row.try_get("uid")?,
            username: row.try_get("username")?,
            display_name: row.try_get("display_name")?,
            password_hash: row.try_get("password_hash")?,
            password_kind: row.try_get("password_kind")?,
            avatar_kind: crate::db::avatar_kind(&row.try_get::<String, _>("avatar_kind")?)?,
            avatar_color: row.try_get("avatar_color")?,
            avatar_image: row.try_get("avatar_image")?,
            banner_color: row.try_get("banner_color")?,
            bio: row.try_get("bio")?,
            bio_sealed: match row.try_get("bio_sealed") {
                Err(sqlx::Error::ColumnNotFound(_)) => None,
                read => read?,
            },
            is_site_admin: row.try_get::<i64, _>("is_site_admin")? != 0,
            appear_offline: row.try_get::<i64, _>("appear_offline")? != 0,
            created_at: row.try_get("created_at")?,
            recovery_pub: row.try_get("recovery_pub")?,
            recovery_set_at: row.try_get("recovery_set_at")?,
            suspended_at: row.try_get("suspended_at")?,
            totp_at: row.try_get("totp_at")?,
            principal: crate::api::Principal::Session,
            sso_local_otp: match row.try_get::<Option<String>, _>("sso_amr") {
                Err(sqlx::Error::ColumnNotFound(_)) => None,
                value => value?.map(|amr| amr.split(',').any(|method| method == "otp")),
            },
            sso_two_factor: match row
                .try_get::<Option<String>, _>("sso_two_factor")
                .ok()
                .flatten()
                .as_deref()
            {
                Some("amr") => Some(rchat_identity::signin::SsoMode::Amr),
                Some("provider") => Some(rchat_identity::signin::SsoMode::Provider),
                _ => None,
            },
            reply_preference: match crate::db::reply_preference(row) {
                Err(sqlx::Error::ColumnNotFound(_)) => None,
                read => read?,
            },
            temp: TempPassword::from_row(row),
        })
    }
}

pub const NO_PASSWORD_HASH: &str = "!sso";

pub const PURGING_HASH: &str = "!purging";

/// The key of the built-in server that a fresh database starts with.
pub const BUILTIN_SERVER: &str = "rchat";

/// The `settings` row that says whether the built-in server is `kept` or `removed`.
pub const BUILTIN_STATE: &str = "builtin_server";

pub const NO_PERMANENT_HASH: &str = "!none";

// All aliases here are compile-time SQL fragments. Test the empty rule
// table first so ordinary hosted conversations require no room lookup.
macro_rules! room_member_visible {
    ($alias:literal) => {
        concat!(
            "(NOT EXISTS(SELECT 1 FROM room_hidden WHERE kind='host') OR NOT EXISTS(
            SELECT 1 FROM room_hidden hx JOIN fed_rooms hr ON hr.room=hx.room
            WHERE hx.kind='host' AND hr.server=",
            $alias,
            ".server AND
              (EXISTS(SELECT 1 FROM fed_room_identities hi WHERE hi.room=hr.room
                AND hi.member=",
            $alias,
            ".username AND hi.door=hx.target)
               OR substr(",
            $alias,
            ".username,length(",
            $alias,
            ".username)-length(hx.target))='@'||hx.target)))"
        )
    };
}
pub(crate) use room_member_visible;

macro_rules! room_message_visible {
    ($alias:literal) => {
        concat!(
            "(NOT EXISTS(SELECT 1 FROM room_hidden) OR (
         NOT EXISTS(SELECT 1 FROM fed_room_log hl JOIN room_hidden hx ON hx.room=hl.room
           WHERE hl.message IN (",
            $alias,
            ".id,",
            $alias,
            ".thread_root_id,",
            $alias,
            ".fwd_source_id,",
            $alias,
            ".pin_message_id)
           AND ((hx.kind='event' AND hx.target=hl.event) OR
                (hx.kind='host' AND EXISTS(SELECT 1 FROM fed_room_identities hi
                 WHERE hi.room=hl.room AND hi.ik=hl.author AND hi.door=hx.target))))
         AND NOT EXISTS(SELECT 1 FROM channels hc JOIN fed_rooms hr ON hr.server=hc.server
          JOIN room_hidden hx ON hx.room=hr.room AND hx.kind='host'
          WHERE hc.id=",
            $alias,
            ".channel_id AND substr(",
            $alias,
            ".author,length(",
            $alias,
            ".author)-length(hx.target))='@'||hx.target)))"
        )
    };
}
pub(crate) use room_message_visible;

/// File takedowns preserve the text of a message. Apply the same mask to
/// filenames in quotes, inbox entries and other hosted message projections.
macro_rules! room_file_field {
    ($column:literal) => {
        concat!(
            "CASE WHEN EXISTS(SELECT 1 FROM room_hidden WHERE kind='file')
         AND EXISTS(SELECT 1 FROM fed_room_files hf JOIN room_hidden hx ON hx.room=hf.room
          AND hx.kind='file' AND hx.target=hf.sha256
          WHERE hf.message=m.id OR hf.media=m.media_id) THEN NULL ELSE m.",
            $column,
            " END"
        )
    };
}
pub(crate) use room_file_field;

/// A message visible between sweeps, including on a lagging read replica.
pub const LIVE_MESSAGE: &str = concat!(
    "(m.expires_at IS NULL OR m.expires_at > (SELECT instant FROM message_clock)) AND NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username = m.author AND pu.password_hash = '!purging') AND ",
    room_message_visible!("m")
);

pub async fn get_user<'e, E>(ex: E, username: &str) -> sqlx::Result<Option<User>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT * FROM users WHERE username = $1 AND password_hash <> '!purging'")
        .bind(username.to_lowercase())
        .fetch_optional(ex)
        .await?
        .as_ref()
        .map(User::from_row)
        .transpose()
}

pub async fn user_row<'e, E>(ex: E, username: &str) -> sqlx::Result<Option<User>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    sqlx::query("SELECT * FROM users WHERE username = $1")
        .bind(username.to_lowercase())
        .fetch_optional(ex)
        .await?
        .as_ref()
        .map(User::from_row)
        .transpose()
}

pub async fn setting_on<'e, E>(ex: E, key: &str) -> sqlx::Result<bool>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    let row = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(ex)
        .await?;
    Ok(match row {
        Some(row) => row.try_get::<String, _>(0)? == "1",
        None => true,
    })
}

/// Locks the row of `server` until the transaction ends (on Postgres; SQLite has one writer).
/// A transaction that locks a server row takes this lock before it writes anything else, so
/// joins, leaves and system messages of one server queue instead of deadlocking.
pub async fn lock_server(conn: &mut AnyConnection, server: &str) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT 1 FROM servers WHERE name = $1 FOR NO KEY UPDATE")
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Moves `servers.member_count` by `delta`, in the transaction that added or removed that many
/// member rows of `server`, after its `lock_server`.
pub async fn shift_member_count(
    conn: &mut AnyConnection,
    server: &str,
    delta: i64,
) -> sqlx::Result<()> {
    if delta != 0 {
        sqlx::query("UPDATE servers SET member_count = member_count + $1 WHERE name = $2")
            .bind(delta)
            .bind(server)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Sets `servers.member_count` from the member rows, counting under the server lock, for changes
/// that span servers without their locks (hiding an account) and for the sweep.
pub async fn recount_members(db: &Db, server: &str) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    sqlx::query("UPDATE servers SET member_count = (SELECT COUNT(*) FROM members m WHERE m.server = $1) WHERE name = $1")
        .bind(server)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// The machine's time in Unix seconds, for code that has no `AppState` (its `clock` is the one
/// tests set).
pub fn now() -> i64 {
    crate::clock::Clock::system().unix()
}

/// The database's time in Unix seconds, which every copy of the instance shares whatever its
/// own clock says.
pub async fn db_now(conn: &mut AnyConnection) -> sqlx::Result<i64> {
    let sql = match conn.backend_name() {
        "PostgreSQL" => "SELECT CAST(extract(epoch from now()) AS BIGINT)",
        _ => "SELECT CAST(unixepoch() AS INTEGER)",
    };
    sqlx::query(sql).fetch_one(conn).await?.try_get(0)
}

#[cfg(test)]
mod tests;
