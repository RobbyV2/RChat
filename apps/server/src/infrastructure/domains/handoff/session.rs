//! Handoff inherits a local authentication, including its age and evidence.
//! Never turn a provider, application or setup-only session into local access.
use rchat_access_policy::Switch;
use sqlx::{AnyConnection, Row};

use super::pairs::{Here, Pair};
use crate::api::{self, ApiError, access_profiles, sessions, two_factor::requirements};
use crate::db::{self, Db, User};
use crate::state::AppState;

pub(super) struct Source {
    pub(super) user: User,
    pub(super) amr: String,
    pub(super) auth_time: i64,
    pub(super) family: Option<String>,
    created: i64,
    ends: Option<i64>,
}

/// Re-read and hold the account and source session for both mint and exchange.
/// Bind the lookup to the stable account ID and the token's assigned domain.
/// Session expiry uses the same site and per-account cutoffs as REST.
pub(super) async fn source(
    conn: &mut AnyConnection,
    state: &AppState,
    pair: &Pair,
    uid: i64,
    stored: &str,
    now: i64,
) -> Result<Option<Source>, ApiError> {
    let sql = "SELECT u.*, t.created_at AS session_created_at, t.last_used_at AS session_used_at,
               t.amr, COALESCE(t.auth_time,t.created_at) AS auth_time,
               COALESCE((SELECT value FROM user_policy WHERE uid=u.uid AND key='session_max_age_secs'),
                        (SELECT value FROM profile_values WHERE profile_id=u.profile_id AND key='session_max_age_secs')) AS profile_session_age,
               COALESCE((SELECT value FROM user_policy WHERE uid=u.uid AND key='session_idle_secs'),
                        (SELECT value FROM profile_values WHERE profile_id=u.profile_id AND key='session_idle_secs')) AS profile_session_idle
        FROM tokens t JOIN users u ON t.username=u.username JOIN domain_sessions s ON s.token=t.token
        WHERE t.token=$1 AND u.uid=$2 AND s.domain_id=$3 AND u.suspended_at IS NULL
          AND u.password_hash NOT IN ('!purging','!sso') AND t.created_at<=$4
          AND t.sign_in_method IN ('password','backup_phrase','handoff')
          AND t.sso_provider IS NULL AND t.sso_sid IS NULL AND t.sso_two_factor IS NULL
          AND NOT EXISTS (SELECT 1 FROM temp_passwords WHERE username=u.username)
          AND NOT EXISTS (SELECT 1 FROM pending_purges WHERE kind='user' AND key=u.username)";
    let lock = if conn.backend_name() == "PostgreSQL" {
        " FOR UPDATE OF u,t"
    } else {
        ""
    };
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!("{sql}{lock}")))
        .bind(stored)
        .bind(uid)
        .bind(pair.from.id)
        .bind(now)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let created = row.try_get("session_created_at")?;
    let auth_time: i64 = row.try_get("auth_time")?;
    let ends = access_profiles::session_ends(&row, &state.limits)?;
    if auth_time > now || ends.is_some_and(|end| now >= end) {
        return Ok(None);
    }
    let family = sqlx::query_scalar("SELECT family FROM handoff_sessions WHERE token=$1")
        .bind(stored)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(Some(Source {
        user: User::from_row(&row)?,
        amr: row.try_get("amr")?,
        auth_time,
        family,
        created,
        ends,
    }))
}

impl Source {
    pub(super) fn live(&self, now: i64) -> bool {
        self.created <= now && self.auth_time <= now && self.ends.is_none_or(|end| now < end)
    }

    pub(super) async fn permitted(
        &self,
        conn: &mut AnyConnection,
        here: &Here,
        pair: &Pair,
        now: i64,
    ) -> Result<bool, ApiError> {
        let settings = api::site_admins::settings_on(conn).await?;
        let evidence = |method: &str| self.amr.split(',').any(|m| m == method);
        if !evidence("pwd") && !evidence("swk")
            || self.user.totp_at.is_some() && !(evidence("mfa") && evidence("otp"))
        {
            return Ok(false);
        }
        let username = &self.user.username;
        if evidence("pwd")
            && !access_profiles::enabled_in(
                conn,
                username,
                Switch::PasswordLogin,
                settings.password_login,
            )
            .await?
            || evidence("swk")
                && !access_profiles::enabled_in(
                    conn,
                    username,
                    Switch::BackupPhrase,
                    settings.backup_phrase,
                )
                .await?
        {
            return Ok(false);
        }
        if requirements::refusal(&requirements::evaluate(conn, &settings, &self.user, now).await?)
            .is_some()
        {
            return Ok(false);
        }
        match here.sign_in(conn, pair, username, evidence("pwd")).await {
            Ok(()) => Ok(true),
            Err(error) if error.failed() => Err(error),
            Err(_) => Ok(false),
        }
    }

    pub(super) async fn family(
        &self,
        conn: &mut AnyConnection,
        token: &str,
    ) -> sqlx::Result<String> {
        if let Some(family) = &self.family {
            return Ok(family.clone());
        }
        let family = crate::identity::random_id();
        attach(conn, token, &family).await?;
        Ok(family)
    }

    /// Use the ordinary first-party issuance path for the notice, address policy
    /// and target domain binding. No new authentication took place. Preserve
    /// created_at as well as auth_time so fresh-session reauth and max age
    /// cannot be reset by moving between two addresses.
    pub(super) async fn issue(
        &self,
        conn: &mut AnyConnection,
        family: &str,
        id: &str,
        label: &str,
        now: i64,
    ) -> Result<String, ApiError> {
        let token = api::auth::new_token();
        sessions::issue_with(
            conn,
            &token,
            id,
            &self.user.username,
            now,
            sessions::SignIn::Device {
                label,
                amr: &self.amr,
                provider: None,
                sid: None,
            },
        )
        .await?;
        let stored = db::secret_key(&token);
        sqlx::query(
            "UPDATE tokens SET sign_in_method='handoff',created_at=$1,auth_time=$2 WHERE token=$3",
        )
        .bind(self.created)
        .bind(self.auth_time)
        .bind(&stored)
        .execute(&mut *conn)
        .await?;
        attach(conn, &stored, family).await?;
        Ok(token)
    }
}

async fn attach(conn: &mut AnyConnection, token: &str, family: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO handoff_sessions(token,family) VALUES($1,$2)")
        .bind(token)
        .bind(family)
        .execute(conn)
        .await?;
    Ok(())
}

/// Logout invalidates only the presented session and its handoff descendants
/// and siblings. Keep the initiating token's provider for ordinary SSO logout.
pub(crate) async fn end_family(
    db: &Db,
    stored: &str,
    username: &str,
) -> sqlx::Result<Option<String>> {
    let mut tx = db::begin_write(db).await?;
    if tx.backend_name() == "PostgreSQL" {
        // A simultaneous mint or redemption holds the same account lock.
        sqlx::query("SELECT uid FROM users WHERE username=$1 FOR UPDATE")
            .bind(username)
            .execute(&mut *tx)
            .await?;
    }
    let family: Option<String> = sqlx::query_scalar(
        "SELECT h.family FROM handoff_sessions h JOIN tokens t ON t.token=h.token
        WHERE h.token=$1 AND t.username=$2",
    )
    .bind(stored)
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?;
    let provider = db::accounts::end_session(&mut tx, stored, username).await?;
    if provider.is_some()
        && let Some(family) = family
    {
        sqlx::query("DELETE FROM tokens WHERE username=$1 AND token IN (SELECT token FROM handoff_sessions WHERE family=$2)")
            .bind(username).bind(family).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(provider)
}
