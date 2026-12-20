//! Authenticator codes: setting them up, their recovery codes, and turning them off. Every change
//! holds the account's row from its first read to its commit, so two changes of one account never
//! interleave on any copy.

pub(crate) mod devices;
pub(crate) mod notices;
pub(crate) mod provider;
pub(crate) mod ready;
pub(crate) mod requirements;
pub(crate) mod sign_in;

use crate::api::SettingsExt as _;
use crate::api::reauth::SetupSession;
use axum::Json;
use axum::extract::State;
use rchat_identity::{codes, totp};
use rchat_settings::features::TwoFactor;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Any, Transaction};
use utoipa::ToSchema;
use zeroize::Zeroizing;

use crate::api::access::not_found;
use crate::api::access::switches::{On, Switches};
use crate::api::pending::{self, Kind};
use crate::api::rare::{self, Rare};
use crate::api::reauth::{AuthedSession, Purpose, ReAuth, ReAuthBody, Session, check_at};
use crate::api::{ApiError, ApiErrorBody, Settings, instance_audit, unauthorized};
use crate::crypt::secrets::Sealer;
use crate::crypt::secrets::account::{Slot, key_id};
use crate::db::{self, accounts, secret_key};
use crate::state::AppState;
use crate::ws::WsEvent;

const TOTP: rchat_identity::protections::Key = rchat_identity::protections::Key::Totp;

/// The identity feature level this build enforces. Later builds only raise it.
pub const IDENTITY_LEVEL: i64 = 1;

/// The `settings` row holding the level every copy reached once authenticator codes could be
/// turned on. It is never removed.
pub const READY_SETTING: &str = "identity_ready";

const ALREADY_ON: &str = "Authenticator codes are already on";
const ALREADY_OFF: &str = "Authenticator codes are off";
const NO_MATCH: &str = "That code didn't match";
const CHECK_CLOCK: &str = "That code didn't match. Check the time on your phone.";
pub(crate) const NOT_A_CODE: &str = "That is not a code";
const NOT_A_RECOVERY_CODE: &str = "That is not a recovery code";

/// The account's authenticator codes.
#[derive(Serialize, Debug, PartialEq, Eq, ToSchema)]
pub struct TwoFactorStatus {
    /// Managed accounts without local codes may rely on a provider that always verifies MFA.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub two_factor_by: Option<String>,
    /// Whether authenticator codes are on.
    pub on: bool,
    /// When they were turned on (unix seconds); null while off.
    pub since: Option<i64>,
    /// Recovery codes not used yet.
    pub recovery_codes_left: i64,
    /// Devices that skip the code now.
    pub remembered_devices: i64,
}

/// A confirmation of who is asking.
#[derive(Deserialize, ToSchema)]
pub struct TwoFactorReAuth {
    /// The account password or words, fresh confirmation from a linked provider, or a `phrase`
    /// proof (purpose `totp_on`, `totp_off` or `recovery_codes`, empty context).
    pub reauth: ReAuthBody,
}

/// A new authenticator waiting for its first code. The key and the link are shown once.
#[derive(Serialize, ToSchema)]
pub struct TotpEnrolment {
    /// The handle to confirm the set-up with, on this session.
    pub enrolment: String,
    /// The key in base32, in groups of four, to type into an authenticator app.
    pub key: String,
    /// The `otpauth://` link to show as a QR code.
    pub uri: String,
    /// When the set-up ends unconfirmed (unix seconds).
    pub expires_at: i64,
}

/// The first code from the new authenticator.
#[derive(Deserialize, ToSchema)]
pub struct TotpConfirm {
    /// The handle from `POST /api/v1/me/two_factor/totp`.
    pub enrolment: String,
    /// The 6-digit code the app shows now.
    pub code: String,
    /// Whether every other session signs out. Default true.
    pub sign_out_others: Option<bool>,
}

/// New recovery codes, shown once.
#[derive(Serialize, ToSchema)]
pub struct RecoveryCodes {
    /// Ten codes; each works once.
    pub recovery_codes: Vec<String>,
    /// The account's authenticator codes now.
    pub two_factor: TwoFactorStatus,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrolling {
    session: String,
    secret: String,
}

/// An account's row held for one change, with the session that asked.
struct Held<'a> {
    tx: Transaction<'a, Any>,
    uid: i64,
    totp_at: Option<i64>,
    username: String,
}

impl<'a> Held<'a> {
    async fn open(state: &'a AppState, session: &Session) -> Result<Held<'a>, ApiError> {
        let mut tx = state.db.begin().await?;
        let row: Option<(i64, Option<i64>)> = sqlx::query_as(
            "UPDATE users SET username = username WHERE username = $1 AND suspended_at IS NULL AND password_hash <> '!purging' RETURNING uid, totp_at",
        )
        .bind(&session.user.username)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((uid, totp_at)) = row else {
            return Err(unauthorized());
        };
        if !accounts::holds_session(&mut tx, &secret_key(&session.token), &session.user.username)
            .await?
        {
            return Err(unauthorized());
        }
        Ok(Held {
            tx,
            uid,
            totp_at,
            username: session.user.username.clone(),
        })
    }

    async fn status(&mut self, state: &AppState, t: i64) -> Result<TwoFactorStatus, ApiError> {
        let remembered_devices = devices::count(&mut self.tx, self.uid, t).await?;
        let left: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM recovery_codes WHERE uid = $1 AND used_at IS NULL",
        )
        .bind(self.uid)
        .fetch_one(&mut *self.tx)
        .await?;
        Ok(TwoFactorStatus {
            two_factor_by: if self.totp_at.is_none() {
                crate::sso::accounts::managed_factor(
                    &mut self.tx,
                    &state.sso.config,
                    &self.username,
                )
                .await?
            } else {
                None
            },
            on: self.totp_at.is_some(),
            since: self.totp_at,
            recovery_codes_left: left,
            remembered_devices,
        })
    }

    async fn new_codes(&mut self, pepper: &[u8], t: i64) -> Result<Vec<String>, ApiError> {
        sqlx::query("DELETE FROM recovery_codes WHERE uid = $1")
            .bind(self.uid)
            .execute(&mut *self.tx)
            .await?;
        let fresh = codes::new_recovery_codes();
        for code in &fresh {
            let clean = codes::clean_recovery(code).ok_or_else(|| ApiError::internal("code"))?;
            sqlx::query("INSERT INTO recovery_codes(uid, key, created_at) VALUES($1, $2, $3)")
                .bind(self.uid)
                .bind(codes::recovery_key(pepper, self.uid, &clean))
                .bind(t)
                .execute(&mut *self.tx)
                .await?;
        }
        Ok(fresh)
    }

    async fn audit(&mut self, action: &str, t: i64) -> Result<(), ApiError> {
        instance_audit::record_in(&mut self.tx, &self.username, action, None, json!({}), t).await
    }
}

pub(crate) fn changed(state: &AppState, username: &str, on: bool) {
    state.hub.broadcast(WsEvent::TwoFactorChanged {
        username: username.to_string(),
        on,
    });
}

/// The account's authenticator codes.
pub(crate) async fn status_at(
    state: &AppState,
    session: &Session,
    t: i64,
) -> Result<TwoFactorStatus, ApiError> {
    let mut held = Held::open(state, session).await?;
    let status = held.status(state, t).await?;
    held.tx.commit().await?;
    Ok(status)
}

/// Starts setting up an authenticator for `session`, once `reauth` confirms it.
pub(crate) async fn begin_at(
    state: &AppState,
    session: &Session,
    reauth: ReAuthBody,
    t: i64,
) -> Result<TotpEnrolment, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let switches = Switches::site(&settings);
    let _on: On<'_, TwoFactor> = switches.part::<TwoFactor>().ok_or_else(not_found)?;
    ready::require(state).await?;
    if session.user.totp_at.is_some() {
        return Err(ApiError::invalid(ALREADY_ON, "enrolment"));
    }
    rare::check(state, Rare::TwoFactor, Some(&session.user))?;
    check_at(
        state,
        session,
        ReAuth::try_from(reauth)?,
        Purpose::TotpOn,
        t,
    )
    .await?;
    rare::take(state, Rare::TwoFactor, Some(&session.user))?;
    let sealer = Sealer::of(&state.db)
        .await
        .map_err(|_| pending::missing_key())?;
    let mut held = Held::open(state, session).await?;
    if held.totp_at.is_some() {
        return Err(ApiError::invalid(ALREADY_ON, "enrolment"));
    }
    let secret = totp::Secret::generate();
    let host = state
        .instance
        .public_url
        .as_ref()
        .and_then(url::Url::host_str)
        .unwrap_or(&state.instance.name)
        .to_string();
    let issuer = totp::issuer_label(&state.instance.name, &host);
    let data = Zeroizing::new(
        serde_json::to_string(&Enrolling {
            session: secret_key(&session.token),
            secret: secret.base32(),
        })
        .map_err(ApiError::internal)?,
    );
    pending::end_all(&mut held.tx, Kind::TotpEnrol, held.uid).await?;
    let made = pending::put(
        &mut held.tx,
        &sealer,
        Kind::TotpEnrol,
        held.uid,
        &data,
        t,
        0,
    )
    .await?;
    held.tx.commit().await?;
    Ok(TotpEnrolment {
        enrolment: made.handle,
        key: totp::grouped_key(secret.bytes()),
        uri: totp::otpauth_uri(&issuer, &session.user.username, secret.bytes()),
        expires_at: made.expires_at,
    })
}

/// Confirms the authenticator `req.enrolment` of `session` with its first code.
pub(crate) async fn confirm_at(
    state: &AppState,
    session: &Session,
    req: TotpConfirm,
    t: i64,
) -> Result<RecoveryCodes, ApiError> {
    let TotpConfirm {
        enrolment,
        code,
        sign_out_others,
    } = req;
    let settings = Settings::cached(&state.db).await;
    let switches = Switches::site(&settings);
    let _on: On<'_, TwoFactor> = switches.part::<TwoFactor>().ok_or_else(not_found)?;
    ready::require(state).await?;
    if totp::clean_code(&code).is_none() {
        return Err(ApiError::invalid(NOT_A_CODE, "code"));
    }
    let sealer = Sealer::of(&state.db)
        .await
        .map_err(|_| pending::missing_key())?;
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let ring = db::ring(&state.db);
    let mut held = Held::open(state, session).await?;
    let taken = pending::take(
        &mut held.tx,
        &ring,
        Kind::TotpEnrol,
        held.uid,
        &enrolment,
        t,
    )
    .await?;
    let data: Enrolling = serde_json::from_str(&taken.data).map_err(|_| pending::expired())?;
    if held.totp_at.is_some() || data.session != secret_key(&session.token) {
        return Err(pending::expired());
    }
    let secret = totp::Secret::from_base32(&data.secret).ok_or_else(pending::expired)?;
    let step = match totp::verify(secret.bytes(), &code, t, -1, true) {
        totp::Verdict::Ok { step } => step,
        totp::Verdict::Malformed => return Err(ApiError::invalid(NOT_A_CODE, "code")),
        verdict @ (totp::Verdict::Wrong | totp::Verdict::Clock | totp::Verdict::Used) => {
            taken.keep(&mut held.tx).await?;
            held.tx.commit().await?;
            let text = match verdict {
                totp::Verdict::Clock => CHECK_CLOCK,
                _ => NO_MATCH,
            };
            return Err(ApiError::invalid(text, "code"));
        }
    };
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO account_factors(uid, kind, last_step, created_at, last_used_at) VALUES($1, 'totp', $2, $3, $3) RETURNING id",
    )
    .bind(held.uid)
    .bind(step)
    .bind(t)
    .fetch_one(&mut *held.tx)
    .await?;
    let record = Slot::Authenticator { uid: held.uid, id }
        .seal(&sealer, &data.secret)
        .map_err(|_| pending::missing_key())?;
    sqlx::query("UPDATE account_factors SET secret_sealed = $1 WHERE id = $2")
        .bind(record)
        .bind(id)
        .execute(&mut *held.tx)
        .await?;
    sqlx::query("UPDATE users SET totp_at = $1 WHERE uid = $2")
        .bind(t)
        .bind(held.uid)
        .execute(&mut *held.tx)
        .await?;
    held.totp_at = Some(t);
    let recovery_codes = held.new_codes(&pepper, t).await?;
    let others = match sign_out_others.unwrap_or(true) {
        true => {
            crate::api::auth::end_sessions(
                &mut held.tx,
                &held.username,
                Some(&secret_key(&session.token)),
                t,
            )
            .await?
        }
        false => 0,
    };
    held.audit("two_factor.on", t).await?;
    let told = notices::write(&mut held.tx, &held.username, notices::Security::CodesOn).await?;
    let two_factor = held.status(state, t).await?;
    let protections = requirements::changed(&mut held.tx, &settings, &held.username, t).await?;
    held.tx.commit().await?;
    told.send(state);
    if others > 0 {
        state.hub.broadcast(WsEvent::TokensRevoked {
            username: session.user.username.clone(),
        });
    }
    changed(state, &session.user.username, true);
    state.hub.broadcast(protections);
    Ok(RecoveryCodes {
        recovery_codes,
        two_factor,
    })
}

/// Clear every proof of the old authenticator under the account lock, including
/// enrolments and sign-ins that have yet to finish.
pub(crate) async fn clear_totp(conn: &mut sqlx::AnyConnection, uid: i64) -> sqlx::Result<()> {
    for sql in [
        "DELETE FROM account_factors WHERE uid = $1 AND kind = 'totp'",
        "DELETE FROM recovery_codes WHERE uid = $1",
        "DELETE FROM trusted_devices WHERE uid = $1",
        "DELETE FROM second_factor_failures WHERE uid = $1",
        "DELETE FROM auth_pending WHERE uid = $1 AND kind IN ('second_factor', 'totp_enrol')",
        "UPDATE users SET totp_at = NULL WHERE uid = $1",
    ] {
        sqlx::query(sql).bind(uid).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Turns authenticator codes off for `session`, once `reauth` confirms it.
pub(crate) async fn off_at(
    state: &AppState,
    session: &Session,
    reauth: ReAuthBody,
    t: i64,
) -> Result<TwoFactorStatus, ApiError> {
    if session.user.totp_at.is_none() {
        return Err(ApiError::invalid(ALREADY_OFF, "reauth"));
    }
    let settings = Settings::cached(&state.db).await;
    if requirements::requires(&settings, TOTP, &session.user) {
        return Err(requirements::required_here(TOTP));
    }
    check_at(
        state,
        session,
        ReAuth::try_from(reauth)?,
        Purpose::TotpOff,
        t,
    )
    .await?;
    let mut held = Held::open(state, session).await?;
    if held.totp_at.is_none() {
        return Err(ApiError::invalid(ALREADY_OFF, "reauth"));
    }
    clear_totp(&mut held.tx, held.uid).await?;
    held.totp_at = None;
    held.audit("two_factor.off", t).await?;
    let told = notices::write(&mut held.tx, &held.username, notices::Security::CodesOff).await?;
    let status = held.status(state, t).await?;
    let protections = requirements::changed(&mut held.tx, &settings, &held.username, t).await?;
    held.tx.commit().await?;
    told.send(state);
    changed(state, &session.user.username, false);
    state.hub.broadcast(protections);
    Ok(status)
}

/// Replaces the recovery codes of `session`'s account, once `reauth` confirms it.
pub(crate) async fn new_codes_at(
    state: &AppState,
    session: &Session,
    reauth: ReAuthBody,
    t: i64,
) -> Result<RecoveryCodes, ApiError> {
    if session.user.totp_at.is_none() {
        return Err(ApiError::invalid(ALREADY_OFF, "reauth"));
    }
    rare::check(state, Rare::TwoFactor, Some(&session.user))?;
    check_at(
        state,
        session,
        ReAuth::try_from(reauth)?,
        Purpose::NewRecoveryCodes,
        t,
    )
    .await?;
    rare::take(state, Rare::TwoFactor, Some(&session.user))?;
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let mut held = Held::open(state, session).await?;
    if held.totp_at.is_none() {
        return Err(ApiError::invalid(ALREADY_OFF, "reauth"));
    }
    let recovery_codes = held.new_codes(&pepper, t).await?;
    held.audit("recovery_codes.new", t).await?;
    let told = notices::write(
        &mut held.tx,
        &held.username,
        notices::Security::NewRecoveryCodes,
    )
    .await?;
    let two_factor = held.status(state, t).await?;
    held.tx.commit().await?;
    told.send(state);
    Ok(RecoveryCodes {
        recovery_codes,
        two_factor,
    })
}

/// The key of an authenticator, opened. A key this copy can't open is `unavailable`.
pub(crate) async fn authenticator_key(
    state: &AppState,
    conn: &mut sqlx::AnyConnection,
    uid: i64,
) -> Result<Option<(i64, i64, totp::Secret)>, ApiError> {
    let row: Option<(i64, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT id, last_step, secret_sealed FROM account_factors WHERE uid = $1 AND kind = 'totp' AND secret_sealed IS NOT NULL",
    )
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, last_step, record)) = row else {
        return Ok(None);
    };
    let ring = db::ring(&state.db);
    let plain = Slot::Authenticator { uid, id }
        .open(&ring, conn, record.clone())
        .await
        .map_err(|e| {
            tracing::warn!(
                "an authenticator sealed under the key {:?} does not open here: {e}",
                key_id(&record)
            );
            pending::missing_key()
        })?;
    let secret = totp::Secret::from_base32(&plain).ok_or_else(pending::missing_key)?;
    Ok(Some((id, last_step, secret)))
}

/// A code an account gives as a proof.
pub(crate) enum AccountCode {
    /// From the authenticator app.
    Totp(String),
    /// One of the recovery codes.
    Recovery(String),
}

/// What a code proved.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Checked {
    Accepted,
    /// A right authenticator code whose time step was already used.
    Used,
    Wrong,
}

/// Checks `code` for the account `uid` at `t` and uses it up when right. Text that is no code
/// at all is a 400 and uses nothing.
pub(crate) async fn check_code(
    state: &AppState,
    uid: i64,
    code: &AccountCode,
    t: i64,
) -> Result<Checked, ApiError> {
    let mut conn = state.db.acquire().await?;
    check_code_on(state, &mut conn, uid, code, t).await
}

/// `check_code` on `conn`, for a caller that holds the account's row.
pub(crate) async fn check_code_on(
    state: &AppState,
    conn: &mut sqlx::AnyConnection,
    uid: i64,
    code: &AccountCode,
    t: i64,
) -> Result<Checked, ApiError> {
    match code {
        AccountCode::Totp(input) => {
            if totp::clean_code(input).is_none() {
                return Err(ApiError::invalid(NOT_A_CODE, "code"));
            }
            let Some((id, last_step, secret)) = authenticator_key(state, conn, uid).await? else {
                return Ok(Checked::Wrong);
            };
            match totp::verify(secret.bytes(), input, t, last_step, false) {
                totp::Verdict::Ok { step } => {
                    let used = sqlx::query("UPDATE account_factors SET last_step = $1, last_used_at = $2 WHERE id = $3 AND last_step < $1")
                        .bind(step)
                        .bind(t)
                        .bind(id)
                        .execute(&mut *conn)
                        .await?
                        .rows_affected();
                    Ok(match used {
                        1 => Checked::Accepted,
                        _ => Checked::Used,
                    })
                }
                totp::Verdict::Used => Ok(Checked::Used),
                totp::Verdict::Wrong | totp::Verdict::Clock => Ok(Checked::Wrong),
                totp::Verdict::Malformed => Err(ApiError::invalid(NOT_A_CODE, "code")),
            }
        }
        AccountCode::Recovery(input) => {
            let Some(clean) = codes::clean_recovery(input) else {
                return Err(ApiError::invalid(NOT_A_RECOVERY_CODE, "recovery_code"));
            };
            let pepper = Zeroizing::new(db::pepper(&state.db).await?);
            let used = sqlx::query("UPDATE recovery_codes SET used_at = $1 WHERE uid = $2 AND key = $3 AND used_at IS NULL")
                .bind(t)
                .bind(uid)
                .bind(codes::recovery_key(&pepper, uid, &clean))
                .execute(&mut *conn)
                .await?
                .rows_affected();
            Ok(match used {
                1 => Checked::Accepted,
                _ => Checked::Wrong,
            })
        }
    }
}

/// Get your authenticator codes
///
/// Whether authenticator codes are on, since when, and how many recovery codes are left. Requires
/// a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/me/two_factor", operation_id = "two_factor_status", tag = "Account", responses((status = 200, description = "The account's authenticator codes", body = TwoFactorStatus), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "The token could not be checked (the database is unavailable). The session is not ended; retry later", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn status(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
) -> Result<Json<TwoFactorStatus>, ApiError> {
    status_at(&state, &session, state.clock.unix())
        .await
        .map(Json)
}

/// Start setting up an authenticator
///
/// Makes a new authenticator key for this account and returns it once, with its `otpauth://`
/// link, and a handle to confirm it with a code within 10 minutes. A newer start replaces an
/// unconfirmed one. Confirm with the account password or words, fresh confirmation from a linked
/// provider, or a `phrase` proof (purpose `totp_on`, empty context). Answers 404 while the
/// `two_factor` switch of `GET /api/v1/settings` is off, and 503 until every copy of the site
/// runs a release that asks for codes. Strict and general rate-limit buckets.
/// New set-ups and new recovery codes are rare requests of one kind: at most
/// `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account by
/// default. Successful requests count toward the limit. After the limit every try is refused.
#[utoipa::path(post, path = "/api/v1/me/two_factor/totp", operation_id = "two_factor_begin", tag = "Account", request_body = TwoFactorReAuth, responses((status = 200, description = "The new key, shown once", body = TotpEnrolment), (status = 400, description = "`Authenticator codes are already on`, or not exactly one way to confirm in `reauth`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or a wrong confirmation", body = ApiErrorBody), (status = 404, description = "`Not found`: the `two_factor` switch is off", body = ApiErrorBody), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind, or too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "`Not available while this site updates` (reason `unavailable`, control `identity_ready`), a missing key (control `ACCOUNT_SECRETS_KEY`), or the database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn begin(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
    Json(req): Json<TwoFactorReAuth>,
) -> Result<Json<TotpEnrolment>, ApiError> {
    begin_at(&state, &session, req.reauth, state.clock.unix())
        .await
        .map(Json)
}

/// Confirm a new authenticator
///
/// Turns authenticator codes on with the first code from the new authenticator, on the session
/// that started the set-up, and returns ten recovery codes once. Every other session signs out
/// unless `sign_out_others` is false. Five wrong codes end the set-up. Strict and general
/// rate-limit buckets.
#[utoipa::path(put, path = "/api/v1/me/two_factor/totp", operation_id = "two_factor_confirm", tag = "Account", request_body = TotpConfirm, responses((status = 200, description = "Authenticator codes are on; the recovery codes are shown once", body = RecoveryCodes), (status = 400, description = "`That code didn't match` (with `Check the time on your phone.` when the code belongs to a nearby time), `That is not a code`, or `Sign-in expired. Try again` (an unknown, used, ended or foreign set-up; reason field `pending`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the `two_factor` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "`Not available while this site updates`, a missing key (control `ACCOUNT_SECRETS_KEY`), or the database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn confirm(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
    Json(req): Json<TotpConfirm>,
) -> Result<Json<RecoveryCodes>, ApiError> {
    confirm_at(&state, &session, req, state.clock.unix())
        .await
        .map(Json)
}

/// Turn authenticator codes off
///
/// Removes the authenticator and the recovery codes. Confirm with the account password or words,
/// fresh confirmation from a linked provider, or a `phrase` proof (purpose `totp_off`, empty
/// context). Works while the `two_factor` switch is off. Strict and general rate-limit buckets.
#[utoipa::path(delete, path = "/api/v1/me/two_factor", operation_id = "two_factor_off", tag = "Account", request_body = TwoFactorReAuth, responses((status = 200, description = "Authenticator codes are off", body = TwoFactorStatus), (status = 400, description = "`Authenticator codes are off`, or not exactly one way to confirm in `reauth`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or a wrong confirmation", body = ApiErrorBody), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "The database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn off(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<TwoFactorReAuth>,
) -> Result<Json<TwoFactorStatus>, ApiError> {
    off_at(&state, &session, req.reauth, state.clock.unix())
        .await
        .map(Json)
}

/// Get new recovery codes
///
/// Replaces the account's recovery codes with ten new ones, shown once. Confirm with the account
/// password or words, fresh confirmation from a linked provider, or a `phrase` proof (purpose
/// `recovery_codes`, empty context). Strict and general rate-limit buckets.
/// New set-ups and new recovery codes are rare requests of one kind: at most
/// `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account by
/// default. Successful requests count toward the limit. After the limit every try is refused.
#[utoipa::path(post, path = "/api/v1/me/two_factor/recovery_codes", operation_id = "two_factor_recovery_codes", tag = "Account", request_body = TwoFactorReAuth, responses((status = 200, description = "The new recovery codes, shown once; the old ones stop working", body = RecoveryCodes), (status = 400, description = "`Authenticator codes are off`, or not exactly one way to confirm in `reauth`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or a wrong confirmation", body = ApiErrorBody), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind, or too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "The database is unavailable", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn recovery_codes(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<TwoFactorReAuth>,
) -> Result<Json<RecoveryCodes>, ApiError> {
    new_codes_at(&state, &session, req.reauth, state.clock.unix())
        .await
        .map(Json)
}

#[cfg(test)]
mod tests;
