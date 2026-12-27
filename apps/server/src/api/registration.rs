//! Registration codes are checked before asking for credentials. Only the conditional
//! update in the account transaction authorizes a sign-up.

pub(crate) mod admin;
pub mod cli;
mod shared;

use std::sync::Mutex;

use axum::Json;
use axum::extract::State;
use rchat_access_policy::catalog::Registration as Mode;
use rchat_access_policy::registration::{Attempt, Rejection, Submitted, Throttle};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::access::{invalid_registration_code, not_found};
use super::access_profiles::prepare_registration;
use super::auth::{Work, off_runtime};
use super::features::Registration;
use super::{ApiError, ApiErrorBody, Settings, SettingsExt as _, budget, instance_audit};
use crate::db::pepper;
use crate::infrastructure::domains;
use crate::secret::Secret;
use crate::state::AppState;

#[derive(Default)]
pub(crate) struct Attempts {
    local: Mutex<Option<Throttle>>,
    skip_shared_until: std::sync::atomic::AtomicI64,
}

pub(super) struct Submission {
    code: Submitted,
    peer: Option<shared::Peer>,
}

fn throttled<T>(state: &AppState, f: impl FnOnce(&mut Throttle) -> T) -> Result<T, ApiError> {
    let mut guard = state
        .registration
        .local
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(
            Throttle::with_limits(
                state.limits.code_tries_per_address_hour,
                state.limits.code_tries_per_network_hour,
            )
            .map_err(ApiError::internal)?,
        );
    }
    Ok(f(guard.as_mut().expect("initialized above")))
}

fn refused(why: Rejection) -> ApiError {
    match why {
        Rejection::Closed => not_found(),
        Rejection::CodeRequired => ApiError::spec(
            axum::http::StatusCode::BAD_REQUEST,
            "Sign-up needs a registration code",
        ),
        Rejection::Wait(seconds) => ApiError::registration_wait(seconds),
        Rejection::InvalidCode | Rejection::PasswordOff | Rejection::Retry => {
            invalid_registration_code()
        }
    }
}

fn mode(value: Registration) -> Mode {
    match value {
        Registration::Open => Mode::Open,
        Registration::Codes => Mode::Codes,
        Registration::Closed => Mode::Closed,
        Registration::Sso => Mode::Sso,
    }
}

/// What the person signing up may see about a registration code.
#[derive(Serialize, ToSchema)]
pub struct RegistrationPreview {
    /// True for a live code usable for password sign-up.
    ok: bool,
    /// Public access profile label when set.
    #[schema(required)]
    label: Option<String>,
    /// Display names of up to twenty servers the account will join.
    servers: Vec<String>,
    /// Expiry in Unix seconds, or null for no deadline.
    #[schema(required)]
    expires_at: Option<i64>,
}

/// A registration code to check without spending it.
#[derive(Deserialize, ToSchema)]
pub struct CheckRegistrationCode {
    /// The registration code for this instance.
    #[schema(value_type = String, format = Password, max_length = 200)]
    code: Secret,
}

async fn extras(conn: &mut AnyConnection, id: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT server FROM registration_code_servers WHERE code_id=$1 ORDER BY server",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

async fn lookup(
    state: &AppState,
    code: &Secret,
    registration: Registration,
) -> Result<Submission, ApiError> {
    let ip = budget::client().unwrap_or_else(|| [127, 0, 0, 1].into());
    let attempt = throttled(state, |throttle| {
        Attempt::start(
            throttle,
            mode(registration),
            Some(code.expose()),
            ip,
            state.clock.unix().max(0) as u64,
        )
    })?
    .map_err(refused)?
    .ok_or_else(invalid_registration_code)?;
    let pepper = pepper(&state.db).await?;
    let peer = shared::Peer::new(state, ip, &pepper)?;
    if let Some(peer) = &peer {
        let wait = peer.apply(state, "check").await;
        if wait > 0 {
            return Err(refused(Rejection::Wait(wait)));
        }
    }
    let code = off_runtime(Work::Server, move || attempt.derive(&pepper))
        .await?
        .map_err(ApiError::internal)?;
    Ok(Submission { code, peer })
}

pub(super) async fn failed(state: &AppState, submission: &Submission) -> ApiError {
    if let Some(peer) = &submission.peer {
        peer.apply(state, "fail").await;
    }
    match throttled(state, |t| {
        submission.code.fail(t, state.clock.unix().max(0) as u64)
    }) {
        Ok(()) => invalid_registration_code(),
        Err(e) => e,
    }
}

pub(super) async fn refund(state: &AppState, submission: &Submission) {
    // The spend is committed. An accounting error cannot undo a successful sign-up.
    let _ = throttled(state, |t| {
        submission
            .code
            .registered(t, state.clock.unix().max(0) as u64)
    });
    if let Some(peer) = &submission.peer {
        peer.apply(state, "refund").await;
    }
}

struct Preview {
    label: Option<String>,
    servers: Vec<String>,
    expires_at: Option<i64>,
}

/// A code holder can ask for a replacement. Keep profile editor fields private
/// to the issuer and attach the sign-up error to the form's code field.
async fn registration_terms(
    conn: &mut AnyConnection,
    profile: Option<i64>,
    defaults: &[String],
    extra: &[String],
) -> Result<(Option<String>, Vec<String>), ApiError> {
    prepare_registration(conn, profile, defaults, extra).await.map_err(|e| {
        if e.reason().is_some_and(|reason| reason.field.as_deref() == Some("profile_id")) {
            ApiError::invalid(
                "Accounts made with this code can't sign in with a password. Ask for another code.",
                "code",
            )
        } else {
            e
        }
    })
}

async fn preview(state: &AppState, code: &Submission) -> Result<Preview, ApiError> {
    let mut conn = state.db.acquire().await?;
    // Reading the cached mode before the expensive lookup is only a preflight.
    // Do not disclose code details after sign-up has been closed on another copy.
    let signup = domains::signup(&mut conn).await?;
    if !matches!(signup.mode, Registration::Open | Registration::Codes) {
        return Err(not_found());
    }
    let Some(row) = sqlx::query(
        "SELECT id,profile_id,expires_at,grants_site_admin FROM registration_codes WHERE lookup=$1
        AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2)
        AND (max_uses IS NULL OR uses < max_uses)
        AND (grants_site_admin=0 OR (grants_site_admin=1 AND source='console' AND max_uses=1))",
    )
    .bind(hex::encode(code.code.stored()))
    .bind(state.clock.unix())
    .fetch_optional(&mut *conn)
    .await?
    else {
        drop(conn);
        return Err(failed(state, code).await);
    };
    if row.try_get::<i64, _>("grants_site_admin")? != 0
        && super::site_admins::policy(&mut conn, state.limits.site_admins_min)
            .await?
            .1
    {
        drop(conn);
        return Err(failed(state, code).await);
    }
    let extra = extras(&mut conn, row.try_get("id")?).await?;
    let (label, servers) = registration_terms(
        &mut conn,
        row.try_get("profile_id")?,
        &signup.defaults,
        &extra,
    )
    .await?;
    Ok(Preview {
        label,
        servers,
        expires_at: row.try_get("expires_at")?,
    })
}

/// Check a registration code
///
/// Checks the submitted code without creating an account or reserving a use. Sign-up
/// checks the code and its current terms again. No account or session is required.
#[utoipa::path(post, path = "/api/v1/auth/registration/check", tag = "Auth", request_body = CheckRegistrationCode,
    responses(
        (status = 200, description = "Public details for the live code", body = RegistrationPreview),
        (status = 400, description = "The code cannot be used for registration", body = ApiErrorBody),
        (status = 404, description = "Registration by code is off", body = ApiErrorBody),
        (status = 429, description = "Too many code attempts", body = ApiErrorBody)
    ), security(()))]
pub(crate) async fn check_registration_code(
    State(state): State<AppState>,
    Json(input): Json<CheckRegistrationCode>,
) -> Result<Json<RegistrationPreview>, ApiError> {
    if !domains::password_allowed() {
        return Err(not_found());
    }
    let settings = domains::settings(Settings::cached(&state.db).await);
    let code = lookup(&state, &input.code, settings.registration).await?;
    let Preview {
        label,
        servers,
        expires_at,
    } = preview(&state, &code).await?;
    let mut names = Vec::new();
    if !servers.is_empty() {
        let marks = super::placeholders(1, servers.len().min(20));
        let sql = format!("SELECT name,display_name FROM servers WHERE name IN ({marks})");
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for key in servers.iter().take(20) {
            q = q.bind(key);
        }
        let rows = q.fetch_all(&state.db).await?;
        let mut display = std::collections::HashMap::new();
        for row in rows {
            display.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
        }
        names.extend(servers.into_iter().filter_map(|key| display.remove(&key)));
    }
    Ok(Json(RegistrationPreview {
        ok: true,
        label,
        servers: names,
        expires_at,
    }))
}

/// Validate before doing account-password work. The outcome cannot authorize a spend.
pub(super) async fn submitted(
    state: &AppState,
    settings: &Settings,
    code: Option<&Secret>,
) -> Result<Option<Submission>, ApiError> {
    let Some(raw) = code else {
        if settings.registration == Registration::Codes {
            return Err(refused(Rejection::CodeRequired));
        }
        return Ok(None);
    };
    let code = lookup(state, raw, settings.registration).await?;
    preview(state, &code).await?;
    Ok(Some(code))
}

pub(super) async fn current_mode(
    conn: &mut AnyConnection,
    has_code: bool,
) -> Result<domains::Signup, ApiError> {
    super::two_factor::requirements::hold_site_admins(conn).await?;
    super::access_profiles::lock_profiles(conn).await?;
    let settings = super::site_admins::settings_on(conn).await?;
    let signup = domains::signup(conn).await?;
    match signup.mode {
        // A code's own profile can enable password sign-in even when Default
        // disables it. The conditional spend re-reads that profile below.
        Registration::Open if has_code || settings.password_login => Ok(signup),
        Registration::Codes if has_code => Ok(signup),
        Registration::Codes => Err(refused(Rejection::CodeRequired)),
        _ => Err(not_found()),
    }
}

pub(super) struct Spent {
    id: i64,
    profile: Option<i64>,
    label: Option<String>,
    admin: bool,
    pub(super) servers: Vec<String>,
    pub(super) extra: Vec<String>,
}

pub(super) async fn spend(
    state: &AppState,
    conn: &mut AnyConnection,
    code: &Submission,
    defaults: &[String],
    at: i64,
) -> Result<Option<Spent>, ApiError> {
    let Some(row) = sqlx::query(
        "UPDATE registration_codes SET uses=uses+1,
         used_up_at=CASE WHEN max_uses IS NOT NULL AND uses+1>=max_uses THEN $2 ELSE NULL END
         WHERE lookup=$1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$2)
         AND (max_uses IS NULL OR uses<max_uses)
         AND (grants_site_admin=0 OR (grants_site_admin=1 AND source='console' AND max_uses=1))
         RETURNING id,profile_id,label,grants_site_admin",
    )
    .bind(hex::encode(code.code.stored()))
    .bind(at)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let id = row.try_get("id")?;
    let profile = row.try_get("profile_id")?;
    let extra = extras(conn, id).await?;
    let (_, servers) = registration_terms(conn, profile, defaults, &extra).await?;
    let admin = row.try_get::<i64, _>("grants_site_admin")? == 1;
    if admin
        && super::site_admins::policy(conn, state.limits.site_admins_min)
            .await?
            .1
    {
        return Ok(None);
    }
    Ok(Some(Spent {
        id,
        profile,
        label: row.try_get("label")?,
        admin,
        servers,
        extra,
    }))
}

impl Spent {
    pub(super) async fn record(
        &self,
        conn: &mut AnyConnection,
        user: &str,
        at: i64,
    ) -> Result<(), ApiError> {
        let uid: i64 = sqlx::query_scalar(
            "UPDATE users SET profile_id=$1,profile_source='code',registered_with=$2
             WHERE username=$3 RETURNING uid",
        )
        .bind(self.profile)
        .bind(self.id)
        .bind(user)
        .fetch_one(&mut *conn)
        .await?;
        if self.admin {
            sqlx::query("UPDATE users SET is_site_admin=1, site_admin_at=$1, site_admin_source='console' WHERE uid=$2")
                .bind(at).bind(uid).execute(&mut *conn).await?;
            instance_audit::record_cli(
                conn,
                "site_admin.grant",
                Some(user),
                serde_json::json!({"via":"console","uid":uid,"code":self.id}),
                at,
            )
            .await?;
        }
        sqlx::query(
            "INSERT INTO registration_uses(code_id,uid,username,created_at) VALUES($1,$2,$3,$4)",
        )
        .bind(self.id)
        .bind(uid)
        .bind(user)
        .bind(at)
        .execute(&mut *conn)
        .await?;
        // Signup stores memberships or queues their signed room joins in
        // this transaction. A later apply must preserve code-only extras.
        super::access_profiles::enqueue(conn, None, Some(uid), true, "code", at).await?;
        instance_audit::record_system(
            conn,
            "registration.code_use",
            Some(user),
            serde_json::json!({"via":"code","uid":uid,"code":self.id,"label":self.label}),
            at,
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
