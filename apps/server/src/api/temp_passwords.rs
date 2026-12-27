use serde::Serialize;
use utoipa::ToSchema;

use crate::api::access::not_found;
use crate::api::join_modes::random_text;
use crate::api::policy::TempChange;
use crate::api::{ApiError, instance_audit};
use crate::db::{Db, TempPassword};

/// How many characters a temporary password has: 20 of the 31 unambiguous symbols hold 99
/// bits.
pub const LENGTH: usize = 20;

/// A new temporary password from the system's random source, in groups of four characters
/// (`k7mq-x3ta-9fzc-w2hd-pn4e`). It is returned to whoever asked for it once and only its hash
/// is stored.
pub fn generate() -> String {
    let text = random_text(LENGTH);
    let groups: Vec<&str> = (0..LENGTH).step_by(4).map(|at| &text[at..at + 4]).collect();
    groups.join("-")
}

/// When a temporary password issued at `t` stops signing in, for a lifetime of `hours`; 0
/// hours is never.
pub fn expiry(hours: i64, t: i64) -> Option<i64> {
    (hours > 0).then(|| t + hours * 3600)
}

/// Marks the password of `username` as a temporary one issued at `t` by `issued_by` (`None`
/// for the command line), replacing an earlier mark.
pub(crate) async fn mark(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    issued_by: Option<&str>,
    expires_at: Option<i64>,
    t: i64,
) -> sqlx::Result<()> {
    crate::db::accounts::mark_temp_password(conn, username, issued_by, expires_at, t).await
}

/// Who issues a temporary password: an account, or the server's command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issuer<'a> {
    Account(&'a str),
    Cli,
}

impl Issuer<'_> {
    pub(crate) fn username(&self) -> Option<&str> {
        match self {
            Issuer::Account(name) => Some(name),
            Issuer::Cli => None,
        }
    }

    /// Notes `action` on the account `target` in the instance audit log.
    pub(crate) async fn record(
        &self,
        conn: &mut sqlx::AnyConnection,
        action: &str,
        target: &str,
        detail: serde_json::Value,
        t: i64,
    ) -> Result<(), ApiError> {
        match self {
            Issuer::Account(actor) => {
                instance_audit::record_in(conn, actor, action, Some(target), detail, t).await
            }
            Issuer::Cli => {
                Ok(instance_audit::record_cli(conn, action, Some(target), detail, t).await?)
            }
        }
    }
}

/// A temporary password as it is returned once to whoever issued it.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = IssuedPassword)]
pub struct Issued {
    /// The temporary password.
    #[schema(value_type = String)]
    pub temp_password: crate::secret::Handed,
    /// When it stops signing in (unix seconds); null for never.
    pub expires_at: Option<i64>,
}

/// Replaces the password of the account `username` with a new temporary one that lasts
/// `hours`, and ends every session of the account. The caller tells the sockets
/// (`TokensRevoked`). Answers the uniform 404 for an account that does not exist or is being
/// deleted.
pub(crate) async fn reset(
    db: &Db,
    username: &str,
    by: Issuer<'_>,
    hours: i64,
    t: i64,
) -> Result<Issued, ApiError> {
    let prepared = Prepared::new().await?;
    let mut tx = crate::db::begin_write(db).await?;
    match by {
        Issuer::Account(_) => super::site_admins::ordinary_target(&mut tx, username).await?,
        Issuer::Cli => super::two_factor::requirements::hold_site_admins(&mut tx).await?,
    }
    let issued = prepared.apply(&mut tx, username, by, hours, t).await?;
    tx.commit().await?;
    Ok(issued)
}

/// Do password work before taking the transaction and site-admin lock.
pub(crate) struct Prepared {
    password: crate::secret::Handed,
    hash: String,
}

impl Prepared {
    pub(crate) async fn new() -> Result<Self, ApiError> {
        let password = generate();
        let hash = super::auth::hash_password(&password).await?;
        Ok(Self {
            password: crate::secret::Handed::new(password),
            hash,
        })
    }

    pub(crate) async fn apply(
        self,
        conn: &mut sqlx::AnyConnection,
        username: &str,
        by: Issuer<'_>,
        hours: i64,
        t: i64,
    ) -> Result<Issued, ApiError> {
        if matches!(by, Issuer::Account(_)) {
            let settings = super::site_admins::settings_on(conn).await?;
            if !super::access_profiles::enabled_in(
                conn,
                username,
                rchat_access_policy::Switch::PasswordLogin,
                settings.password_login,
            )
            .await?
            {
                let denied = if settings.password_login {
                    ApiError::off_account(
                        axum::http::StatusCode::BAD_REQUEST,
                        super::admin_users::PASSWORDS_OFF,
                        &rchat_settings::items::AUTH_PASSWORD_LOGIN,
                    )
                } else {
                    ApiError::off_site(
                        axum::http::StatusCode::BAD_REQUEST,
                        super::admin_users::PASSWORDS_OFF,
                        &rchat_settings::items::AUTH_PASSWORD_LOGIN,
                    )
                };
                return Err(denied);
            }
        }
        let expires_at = expiry(hours, t);
        if crate::db::accounts::reset_password(conn, username, &self.hash).await? != 1 {
            return Err(not_found());
        }
        mark(conn, username, by.username(), expires_at, t).await?;
        super::auth::end_sessions(conn, username, None, t).await?;
        by.record(
            conn,
            "user.temp_password",
            username,
            serde_json::json!({ "expires_at": expires_at }),
            t,
        )
        .await?;
        Ok(Issued {
            temp_password: self.password,
            expires_at,
        })
    }
}

/// Takes the temporary mark off `username`, whose password is its own from here on. Says
/// whether there was one.
pub(crate) async fn clear(conn: &mut sqlx::AnyConnection, username: &str) -> sqlx::Result<bool> {
    crate::db::accounts::clear_temp_password(conn, username).await
}

/// The temporary password an account signed in with, in `GET /api/v1/me`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct TempView {
    /// When the temporary password stops signing in (unix seconds); null for never.
    pub expires_at: Option<i64>,
    /// What applies to this session right now: `required` (it can only change the password,
    /// read the account and sign out; also once the temporary password has expired) or
    /// `encouraged`.
    pub change: TempChange,
}

impl TempView {
    pub(crate) fn of(temp: TempPassword, restricted: bool) -> TempView {
        TempView {
            expires_at: temp.expires_at,
            change: match restricted {
                true => TempChange::Required,
                false => TempChange::Encouraged,
            },
        }
    }
}

#[cfg(test)]
mod tests;
