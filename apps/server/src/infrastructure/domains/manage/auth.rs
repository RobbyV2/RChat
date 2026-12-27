//! Confirmation precedes the writer. Recheck credentials and hold the actual
//! session under the same locks as startup config and site-admin changes.

use axum::{Json, extract::rejection::JsonRejection};
use serde::Serialize;
use sqlx::Row;

use super::super::{Address, store};
use crate::api::{
    ApiError,
    access::not_found,
    access_profiles,
    admin::SiteAdmin,
    admin_users::protections::check_admin,
    oauth::principal,
    reauth::{self, Purpose, ReAuth, ReAuthBody, Session},
    two_factor::requirements::hold_site_admins,
};
use crate::{db, state::AppState};

pub(in crate::infrastructure::domains) async fn input<T>(
    state: &AppState,
    session: &Session,
    body: Result<Json<T>, JsonRejection>,
) -> Result<T, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    if principal::kind(&session.token).is_some() {
        return Err(not_found());
    }
    check_admin(&mut *state.db.acquire().await?, session).await?;
    body.map(|Json(value)| value)
        .map_err(|_| ApiError::invalid("Invalid domain request", "body"))
}

pub(in crate::infrastructure::domains) struct Approval {
    session: Session,
    at: i64,
}

impl Approval {
    pub(in crate::infrastructure::domains) async fn confirm(
        state: &AppState,
        session: Session,
        proof: ReAuthBody,
        target: impl Serialize,
    ) -> Result<Self, ApiError> {
        let target = serde_json::to_string(&target).map_err(ApiError::internal)?;
        let at = state.clock.unix();
        reauth::check_at(
            state,
            &session,
            ReAuth::try_from(proof)?,
            Purpose::Domains { target },
            at,
        )
        .await?;
        Ok(Self { session, at })
    }

    pub(in crate::infrastructure::domains) fn actor(&self) -> &str {
        &self.session.user.username
    }

    pub(in crate::infrastructure::domains) async fn writer(
        &self,
        state: &AppState,
    ) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
        let mut tx = db::begin_write(&state.db).await?;
        hold_site_admins(&mut tx).await?;
        store::lock_config(&mut tx).await?;
        let user = &self.session.user;
        if db::sessions::hold_account(
            &mut tx,
            self.actor(),
            &user.password_hash,
            user.recovery_pub.as_deref(),
        )
        .await?
            != 1
        {
            return Err(not_found());
        }
        check_admin(&mut tx, &self.session).await?;
        let stored = db::secret_key(&self.session.token);
        let (born_after, used_after) = state.limits.session_cutoffs(state.clock.unix());
        let live = db::sessions::Live {
            account: self.actor(),
            token: &stored,
            born_after,
            used_after,
        };
        db::sessions::notice(&mut tx, &live, true)
            .await?
            .ok_or_else(not_found)?;
        // Re-evaluate account-specific age and idle limits under the session
        // lock. The administrator may have been signing in on another copy.
        use crate::infrastructure::domains::caps::{SESSION_COLUMNS, SESSION_JOINS, SESSION_LIVE};
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT u.totp_at, t.created_at AS session_created_at,t.last_used_at AS session_used_at, {SESSION_COLUMNS},
                COALESCE((SELECT value FROM user_policy WHERE uid=u.uid AND key='session_max_age_secs'),
                         (SELECT value FROM profile_values WHERE profile_id=u.profile_id AND key='session_max_age_secs')) AS profile_session_age,
                COALESCE((SELECT value FROM user_policy WHERE uid=u.uid AND key='session_idle_secs'),
                         (SELECT value FROM profile_values WHERE profile_id=u.profile_id AND key='session_idle_secs')) AS profile_session_idle
             FROM tokens t JOIN users u ON u.username=t.username {SESSION_JOINS}
             WHERE {SESSION_LIVE} AND t.token=$1 AND u.uid=$2")))
            .bind(&stored).bind(user.uid).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
        let now = state.clock.unix();
        if row.try_get::<Option<i64>, _>("totp_at")? != user.totp_at
            || row.try_get::<i64, _>("session_created_at")? != self.session.created_at
            || access_profiles::session_ends(&row, &state.limits)?.is_some_and(|end| now >= end)
            || !(0..reauth::NONCE_TTL_SECS).contains(&now.saturating_sub(self.at))
        {
            return Err(not_found());
        }
        store::compatible(&state.instance).map_err(|e| ApiError::invalid(e.to_string(), "host"))?;
        let primary = state
            .instance
            .public_url
            .as_ref()
            .and_then(Address::from_url)
            .ok_or_else(not_found)?;
        sqlx::query("SELECT id FROM site_domains WHERE is_primary=1 AND state='active' AND host=$1 AND port=$2")
            .bind(primary.host).bind(i64::from(primary.port)).fetch_optional(&mut *tx).await?
            .ok_or_else(|| ApiError::unavailable("The site's primary address has changed",None))?;
        Ok(tx)
    }
}
