//! A proof for one membership. A general API token alone never completes this step.
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::{Extension, Json};
use rchat_automation::onboarding::{Gate, Missing};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{MyOnboarding, announce, config_of, member_in, mine, recompute, stored_gate};
use crate::api::trust::{self, TrustInfo, settings::PowSettings};
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::lock_server;
use crate::state::AppState;

/// What the instance allows the onboarding editor to request.
#[derive(Serialize, ToSchema)]
pub struct ProofOptions {
    /// The base cost of one general challenge.
    pub general: u64,
    /// The most work a member can be asked for.
    pub maximum: u64,
    /// Accounts at least this many days old are exempt. Zero turns this exemption off.
    pub exempt_account_days: u32,
    /// Whether accounts signed in with single sign-on are exempt.
    pub exempt_sso: bool,
}

pub(crate) async fn options(state: &AppState) -> Option<ProofOptions> {
    let policy = PowSettings::cached(&state.db, &state.limits).await;
    policy.core.enabled.then_some(ProofOptions {
        general: policy.core.work_general,
        maximum: policy.core.work_max,
        exempt_account_days: policy.exempt_account_days,
        exempt_sso: policy.exempt_sso,
    })
}

/// Body of `POST /servers/{name}/onboarding/pow`.
#[derive(Default, Deserialize, ToSchema)]
#[serde(default)]
pub struct DeviceProof {
    /// A general challenge requested with the minimum work from the checklist.
    pub challenge: String,
    /// The solution encoded as for the trust token endpoint.
    pub nonces: String,
}

/// Prove this device for one server
///
/// Redeems one general challenge for a pending membership. Only this server receives credit.
/// An empty object checks for a network or account exemption, returning the current checklist
/// when the caller still needs a solution. Members only. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/pow", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = DeviceProof,
    responses((status = 200, description = "Where the caller stands now", body = MyOnboarding),
              (status = 400, description = "Invalid, insufficient or already spent challenge", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not a member", body = ApiErrorBody),
              (status = 404, description = "No access to the server or onboarding", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn prove_device(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    headers: HeaderMap,
    info: Option<Extension<TrustInfo>>,
    Json(proof): Json<DeviceProof>,
) -> Result<Json<MyOnboarding>, ApiError> {
    let db = &state.db;
    let (access, config) = member_in(&state, &user, &name).await?;
    let server = access.name();
    let who = &user.username;
    let before = mine(db, &access, &config, who, state.clock.unix()).await?;
    let cost = before.missing.iter().find_map(|step| match step {
        Missing::Pow { work } => Some(*work),
        _ => None,
    });
    let exempt = matches!(info, Some(Extension(TrustInfo::Exempt)));
    let solved = if let Some(cost) = cost
        && !exempt
    {
        if proof.challenge.is_empty() && proof.nonces.is_empty() {
            return Ok(Json(before));
        }
        Some(trust::redeem(&state, &headers, &proof.challenge, &proof.nonces, cost).await?)
    } else {
        None
    };
    let policy = PowSettings::cached(db, &state.limits).await;
    let now = state.clock.unix();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let (current, _) = config_of(&mut tx, server)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    if cost.is_some()
        && current.requirements.pow_work > 0
        && policy.core.enabled
        && stored_gate(&mut tx, server, who).await? == Gate::Pending
    {
        let minimum = current
            .requirements
            .pow_work
            .clamp(policy.core.work_general, policy.core.work_max);
        if solved.as_ref().is_some_and(|s| s.level() < minimum) {
            return Err(ApiError::invalid(
                "The required work has changed",
                "challenge",
            ));
        }
        let applied = sqlx::query("UPDATE member_onboarding SET pow_at = $3, pow_work = $4, pow_r = $5 WHERE server = $1 AND username = $2 AND pow_at IS NULL")
            .bind(server).bind(who).bind(now)
            .bind(solved.as_ref().map_or(0, |s| s.level() as i64))
            .bind(solved.as_ref().map(|s| s.nonce())).execute(&mut *tx).await;
        if let Err(error) = applied {
            if error
                .as_database_error()
                .is_some_and(|d| d.is_unique_violation())
            {
                return Err(ApiError::invalid(
                    "That challenge was already used",
                    "challenge",
                ));
            }
            return Err(error.into());
        }
    }
    let moved = recompute(db, &mut tx, server, who, &current, now).await?;
    tx.commit().await?;
    announce(&state, &access, who, &moved).await?;
    Ok(Json(moved.state))
}
