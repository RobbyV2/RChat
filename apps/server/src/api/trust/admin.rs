//! The site admin's proof-of-work controls: the settings, ending every trust token, and the
//! last hour's counts. Every route answers the uniform 404 to anyone else.

use crate::api::PublicSettingsExt as _;
use crate::api::SettingsExt as _;
use std::collections::{BTreeMap, HashMap};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

use super::keys::{self, Turn};
use super::settings::{Cross, KEYS, PowSettings, Wrong};
use super::stats::{self, PowStats};
use crate::api::admin::SiteAdmin;
use crate::api::controls::{ConfigRecords, Control};
use crate::api::{ApiError, ApiErrorBody, Authed, PublicSettings, Settings};
use crate::state::AppState;
use crate::ws::WsEvent;

/// A trust key as the site admin sees it: never the key itself.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PowKey {
    /// The key's id, as trust strings name it.
    pub kid: String,
    /// When it was made, in Unix seconds.
    pub created_at: u64,
    /// Whether new tokens are sealed with it now.
    pub sealing: bool,
}

/// The values only the server config sets.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PowStart {
    /// The highest `pow_work_max` (`POW_MAX_WORK_CEILING`).
    pub ceiling: u64,
    /// Tries per second of a slow phone thread (`POW_SLOW_RATE`).
    pub slow_rate: u64,
    /// Days between trust keys (`POW_KEY_DAYS`).
    pub key_days: u32,
    /// Requests in flight that count as high load (`POW_LOAD_HIGH`).
    pub load_high: u32,
    /// Requests from this computer need no token (`POW_EXEMPT_LOOPBACK`).
    pub exempt_loopback: bool,
}

/// The proof-of-work settings.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PowAdmin {
    /// Every proof-of-work control by key, as the server config writes it.
    #[schema(value_type = BTreeMap<String, String>)]
    pub values: BTreeMap<&'static str, String>,
    /// The controls the server config pins: read-only here.
    pub pinned: Vec<&'static str>,
    /// The values only the server config sets.
    pub start: PowStart,
    /// The trust keys, oldest first.
    pub keys: Vec<PowKey>,
    /// The policy file (`POW_POLICY_FILE`), null when the built-in rule applies.
    pub policy_file: Option<String>,
    /// The names of the policy's rules, in order.
    pub policy_rules: Vec<String>,
}

async fn view(state: &AppState) -> Result<PowAdmin, ApiError> {
    let stored = crate::db::instance::settings_among(&state.db, &KEYS).await?;
    let records = ConfigRecords::load(&state.db).await?;
    let mut values = BTreeMap::new();
    let mut pinned = Vec::new();
    for key in KEYS {
        let control = Control::find(key).ok_or_else(|| ApiError::internal(key))?;
        let value = stored.get(key).map_or(control.default, String::as_str);
        values.insert(key, control.shown(value));
        if records.pins(control) {
            pinned.push(key);
        }
    }
    let limits = &state.limits;
    let policy = state.trust.policy();
    let keys = state
        .trust
        .keys(state)
        .await?
        .into_iter()
        .map(|key| PowKey {
            kid: key.kid,
            created_at: key.created_at,
            sealing: key.sealing,
        })
        .collect();
    Ok(PowAdmin {
        values,
        pinned,
        start: PowStart {
            ceiling: limits.pow_max_work_ceiling,
            slow_rate: limits.pow_slow_rate,
            key_days: limits.pow_key_days,
            load_high: limits.pow_load_high,
            exempt_loopback: limits.pow_exempt_loopback,
        },
        keys,
        policy_file: policy.path.clone(),
        policy_rules: policy.names(),
    })
}

/// Read the proof-of-work settings
///
/// Every proof-of-work control as the server config writes it, the values only the server
/// config sets, and the trust keys (their ids and ages, never the keys).
#[utoipa::path(get, path = "/api/v1/admin/pow", tag = "Admin", operation_id = "admin_pow", responses((status = 200, description = "The settings", body = PowAdmin), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_pow(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<PowAdmin>, ApiError> {
    SiteAdmin::of(user)?;
    Ok(Json(view(&state).await?))
}

/// Change proof-of-work settings
///
/// Any of the controls of `GET /api/v1/admin/pow`, each written as in the server config. Every
/// value is checked against its range and the work values against each other; the first that
/// doesn't fit is refused with its key. A control the server config pins is refused. Clients
/// hear of the public ones through `settings_changed`.
#[utoipa::path(patch, path = "/api/v1/admin/pow", tag = "Admin", operation_id = "admin_pow_patch", request_body(content = BTreeMap<String, String>, description = "Controls by key"), responses((status = 200, description = "The settings after the change", body = PowAdmin), (status = 400, description = "A value that doesn't fit, as `<key>: expected ...` (reason `invalid`, field the key), or `Set in the server config: <ENV>`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn patch_pow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(asked): Json<BTreeMap<String, String>>,
) -> Result<Json<PowAdmin>, ApiError> {
    user.principal.require(
        "admin_pow_patch",
        crate::api::oauth::scope_map::Use::Default,
    )?;
    let admin = SiteAdmin::of(user)?;
    let records = ConfigRecords::load(&state.db).await?;
    let mut changes: Vec<(&'static Control, String)> = Vec::new();
    for (key, raw) in &asked {
        let control = KEYS
            .iter()
            .find(|k| **k == key.as_str())
            .and_then(|k| Control::find(k))
            .ok_or_else(|| ApiError::invalid(format!("{key}: not a proof-of-work setting"), key))?;
        if records.pins(control) {
            return Err(ApiError::invalid(
                format!("Set in the server config: {}", control.env),
                control.key,
            ));
        }
        let stored = control
            .parse(raw)
            .map_err(|said| ApiError::invalid(format!("{key}: {said}"), control.key))?;
        changes.push((control, stored));
    }
    let mut merged: HashMap<String, String> = crate::db::instance::settings_among(&state.db, &KEYS)
        .await?
        .into_iter()
        .collect();
    for (control, stored) in &changes {
        merged.insert(control.key.to_string(), stored.clone());
    }
    PowSettings::read(
        &|key| merged.get(key).cloned(),
        &state.limits,
        Cross::Refuse,
    )
    .map_err(|Wrong { key, said }| ApiError::invalid(format!("{key}: {said}"), key))?;
    let mut tx = state.db.begin().await?;
    for (control, stored) in &changes {
        sqlx::query(
            "INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(control.key)
        .bind(stored)
        .execute(&mut *tx)
        .await?;
    }
    let keys: Vec<&str> = changes.iter().map(|(control, _)| control.key).collect();
    crate::api::instance_audit::record_in(
        &mut tx,
        &admin.user().username,
        "pow_policy",
        None,
        serde_json::json!({ "keys": keys }),
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    Settings::forget(&state.db);
    PowSettings::forget(&state.db);
    if changes.iter().any(|(control, _)| control.public) {
        let settings = PublicSettings::load(&state.db).await;
        state.hub.broadcast(WsEvent::SettingsChanged { settings });
    }
    Ok(Json(view(&state).await?))
}

/// End every trust token
///
/// Makes a new trust key that seals at once and drops every older one. Every copy refuses the
/// old tokens within a minute, and every app solves again on its next request.
#[utoipa::path(post, path = "/api/v1/admin/pow/rotate", tag = "Admin", operation_id = "admin_pow_rotate", responses((status = 204, description = "Every trust token ended"), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn rotate(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<StatusCode, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let now = u64::try_from(state.clock.unix()).unwrap_or(0);
    keys::load(&state.db, now)
        .await
        .map_err(ApiError::internal)?;
    keys::turn(&state.db, now, Turn::EndAll)
        .await
        .map_err(ApiError::internal)?;
    crate::api::instance_audit::record(
        &state.db,
        &admin.user().username,
        "pow_keys_rotated",
        None,
        serde_json::json!({}),
    )
    .await?;
    state.trust.reload_now();
    Ok(StatusCode::NO_CONTENT)
}

/// Read the last hour of proof of work
///
/// Challenges, tokens, refused solutions, waits and requests refused for want of a token, a
/// minute at a time. With a Redis the counts are every copy's; without one, this copy's
/// (`scope` `copy`).
#[utoipa::path(get, path = "/api/v1/admin/pow/stats", tag = "Admin", operation_id = "admin_pow_stats", responses((status = 200, description = "The last hour", body = PowStats), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn pow_stats(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<PowStats>, ApiError> {
    SiteAdmin::of(user)?;
    Ok(Json(stats::read(&state).await))
}

#[cfg(test)]
mod tests;
