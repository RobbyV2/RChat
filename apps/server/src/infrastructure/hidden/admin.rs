use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use utoipa::ToSchema;

use super::{Approved, Instant, LIFE, Mirror, Network, Pending, cards, primary};
use crate::api::{
    self, ApiError, ApiErrorBody,
    access::not_found,
    admin::SiteAdmin,
    admin_users::protections::check_admin,
    instance_audit,
    oauth::principal,
    reauth::{AuthedSession, Session},
    two_factor::requirements::hold_site_admins,
};
use crate::{db, identity, infrastructure::domains, state::AppState};

/// An explicitly configured hidden address, never its private proxy address.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HiddenMirror {
    /// tor or i2p.
    network: String,
    /// Exact HTTP origin served by the operator's tunnel.
    origin: String,
    /// Unix seconds. A restart also clears a proof.
    verified_until: Option<i64>,
}

/// Checking status never opens a connection to a hidden network.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HiddenStatus {
    /// Only the fixed origins configured for this copy.
    mirrors: Vec<HiddenMirror>,
}

/// Approval of one configured origin and its inclusion on the live card.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HiddenApproval {
    /// Copy this origin exactly from the hidden mirror inventory.
    origin: String,
    /// Must be true. Publication links the hidden and public addresses.
    publish: bool,
}

fn unavailable() -> ApiError {
    ApiError::unavailable("Cannot check this mirror right now.", None)
}

fn rejected() -> ApiError {
    ApiError::unavailable_at(
        StatusCode::BAD_GATEWAY,
        "The mirror did not answer this site's card challenge.",
    )
}

impl Mirror {
    fn status(&self, state: &AppState) -> HiddenMirror {
        HiddenMirror {
            network: self.network.name().to_owned(),
            origin: self.origin.clone(),
            verified_until: self.until(state),
        }
    }

    async fn dial(&self, nonce: String) -> std::io::Result<Vec<u8>> {
        if cfg!(test) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        match self.network {
            Network::Tor => super::tor::challenge(self.endpoint, &self.host, &nonce).await,
            Network::I2p => super::i2p::challenge(self.endpoint, &self.host, &nonce).await,
        }
    }
}

async fn authorize(
    state: &AppState,
    session: &Session,
    headers: &HeaderMap,
    write: bool,
) -> Result<(), ApiError> {
    SiteAdmin::of(session.user.clone())?;
    if principal::kind(&session.token).is_some() {
        return Err(not_found());
    }
    let primary_id = domains::primary_request(headers, write).ok_or_else(not_found)?;
    check_admin(&mut *state.db.acquire().await?, session).await?;
    if api::session_domain(state, &db::secret_key(&session.token)).await? != Some(primary_id) {
        return Err(not_found());
    }
    Ok(())
}

/// List this copy's configured Tor and I2P mirrors
///
/// Requires a direct site administrator session on the HTTPS primary.
/// The list contains no credentials or local proxy endpoints.
#[utoipa::path(get, path = "/api/v1/admin/networks/hidden", tag = "Admin",
    responses(
        (status = 200, description = "Configured mirror origins", body = HiddenStatus),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 404, description = "Not available to this session or origin", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 503, description = "Session status unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn admin_hidden_mirrors(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    headers: HeaderMap,
) -> Result<Json<HiddenStatus>, ApiError> {
    authorize(&state, &session, &headers, false).await?;
    Ok(Json(HiddenStatus {
        mirrors: state
            .hidden
            .mirrors
            .iter()
            .map(|m| m.status(&state))
            .collect(),
    }))
}

// A dropped request, timeout or failure consumes the pending capability and
// cannot leave a route enabled. The caller holds the single verification slot.
struct Attempt<'a> {
    mirror: &'a Mirror,
    committed: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.mirror.pending.lock() {
            *pending = None;
        }
        if !self.committed
            && let Ok(mut approved) = self.mirror.approved.lock()
        {
            *approved = None;
        }
    }
}

fn random() -> String {
    format!("{}{}", identity::random_id(), identity::random_id())
}

pub(super) async fn verify<F>(
    state: &AppState,
    session: &Session,
    mirror: &Mirror,
    send: impl FnOnce(String) -> F,
) -> Result<HiddenMirror, ApiError>
where
    F: Future<Output = std::io::Result<Vec<u8>>>,
{
    let origin = primary(state).ok_or_else(|| ApiError::unavailable(
        "Use a single server with a public HTTPS primary, signed address cards and no pinned client endpoints.", None
    ))?;
    let _slot = state.hidden.checking.try_lock().map_err(|_| {
        ApiError::conflict(StatusCode::CONFLICT, "A mirror check is already running.")
    })?;
    let mut attempt = Attempt {
        mirror,
        committed: false,
    };
    *mirror.approved.lock().map_err(|_| unavailable())? = None;
    let nonce = random();
    let proof = random();
    let wait = mirror.network.deadline();
    *mirror.pending.lock().map_err(|_| unavailable())? = Some(Pending {
        nonce: nonce.clone(),
        proof: proof.clone(),
        deadline: Instant::now() + wait,
    });
    let reply = timeout(wait, send(nonce))
        .await
        .map_err(|_| rejected())?
        .map_err(|_| rejected())?;
    if mirror.pending.lock().map_err(|_| unavailable())?.is_some() {
        return Err(rejected());
    }
    let bytes = reply.strip_prefix(proof.as_bytes()).ok_or_else(rejected)?;
    cards::check_mirror(state, bytes).await?;

    // The circuit lookup can take 90 seconds. Never keep a writer open
    // across it, and recheck a still-live direct administrator session.
    let (user, created_at) = api::session_for_token(state, &session.token)
        .await?
        .ok_or_else(not_found)?;
    if user.uid != session.user.uid || created_at != session.created_at {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    hold_site_admins(&mut tx).await?;
    check_admin(&mut tx, session).await?;
    let now = state.clock.unix();
    instance_audit::record_in(
        &mut tx,
        &session.user.username,
        "net.mirror.verify",
        None,
        serde_json::json!({"network":mirror.network.name(), "origin":mirror.origin}),
        now,
    )
    .await?;
    tx.commit().await?;
    *mirror.approved.lock().map_err(|_| unavailable())? = Some(Approved {
        primary: origin,
        instance: state.instance.id.clone(),
        kid: state.instance.keys.active().kid.clone(),
        at: now,
        deadline: Instant::now() + std::time::Duration::from_secs(LIFE as u64),
    });
    cards::refresh_live(state).await?;
    let status = mirror.status(state);
    if status.verified_until.is_none() {
        return Err(unavailable());
    }
    attempt.committed = true;
    Ok(status)
}

/// Verify and publish one anonymous read-only mirror
///
/// Requires a matching browser Origin on the HTTPS primary, a live administrator
/// session and explicit publication consent. Checks only the configured origin's
/// live card via its dedicated local transport. No redirects or public fallback.
/// Success links both addresses publicly for at most 24 hours.
#[utoipa::path(post, path = "/api/v1/admin/networks/hidden/verify", tag = "Admin",
    request_body = HiddenApproval, responses(
        (status = 200, description = "Verified mirror published on the live card", body = HiddenMirror),
        (status = 400, description = "Invalid origin or missing consent", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Account protections required", body = ApiErrorBody),
        (status = 404, description = "Not available to this session or origin", body = ApiErrorBody),
        (status = 409, description = "A check is in progress", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 502, description = "Transport or proof failed", body = ApiErrorBody),
        (status = 503, description = "This copy cannot publish a verified mirror", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn admin_verify_hidden(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    headers: HeaderMap,
    body: Result<Json<HiddenApproval>, JsonRejection>,
) -> Result<Json<HiddenMirror>, ApiError> {
    authorize(&state, &session, &headers, true).await?;
    let Json(approval) = body.map_err(|_| ApiError::invalid("Invalid mirror approval", "body"))?;
    if !approval.publish {
        return Err(ApiError::invalid(
            "Confirm publication of this address.",
            "publish",
        ));
    }
    let mirror = state
        .hidden
        .mirrors
        .iter()
        .find(|mirror| mirror.origin == approval.origin)
        .ok_or_else(|| ApiError::invalid("Select an exact configured mirror origin.", "origin"))?;
    verify(&state, &session, mirror, |nonce| mirror.dial(nonce))
        .await
        .map(Json)
}
