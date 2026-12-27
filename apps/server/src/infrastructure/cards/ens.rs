//! An operator can check an on-chain ENS card record through their own
//! checkpoint-verified Helios. The instance cannot attest which process
//! owns that socket. Never use this result for a device trust decision.
mod rpc;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rchat_netcard::ens::{card_query, card_record};
pub(crate) use rpc::Helios;
use serde::Serialize;
use std::time::Duration;
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use super::{ApiError, ApiErrorBody, AppState, AuthedSession, Config, SiteAdmin, not_found};
use crate::api::admin_users::protections::check_admin;

static LOOKUPS: Semaphore = Semaphore::const_new(4);

impl Config {
    pub(crate) fn with_helios(mut self, rpc: Option<&str>) -> anyhow::Result<Self> {
        self.helios = rpc.map(Helios::configured).transpose()?;
        Ok(self)
    }
}

/// A display-only ENS text record reported by the operator's local RPC.
/// The response contains no device proof, signing key or route.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct EnsRecord {
    /// Canonical lowercase .eth name checked.
    name: String,
    /// io.github.robbyv2.rchat.card value (ipfs:// plus a raw anchor CID).
    card: String,
    /// Always "operator_rpc". The device must independently check the card.
    source: String,
    /// Ethereum mainnet block number reported for this lookup.
    block: u64,
}

fn unavailable() -> ApiError {
    ApiError::unavailable(
        "The local ENS node is unavailable or still syncing.",
        Some(5),
    )
}

fn invalid() -> ApiError {
    ApiError::unavailable_at(
        StatusCode::BAD_GATEWAY,
        "The local node did not return a valid on-chain ENS card record.",
    )
}

async fn lookup(node: Option<&Helios>, name: String, now: i64) -> Result<EnsRecord, ApiError> {
    let query = card_query(&name).ok_or_else(|| {
        ApiError::invalid("Enter a lowercase ASCII ENS name such as chat.eth", "name")
    })?;
    let node = node.ok_or_else(|| {
        ApiError::unavailable_by(
            "Set ENS_HELIOS_RPC to a local mainnet Helios node to check ENS names.",
            "ENS_HELIOS_RPC",
        )
    })?;
    let _slot = LOOKUPS.try_acquire().map_err(|_| unavailable())?;
    let (block, answer) = tokio::time::timeout(Duration::from_secs(15), node.resolve(&query, now))
        .await
        .map_err(|_| unavailable())??;
    let record = card_record(&answer)
        .map_err(|_| invalid())?
        .ok_or_else(|| not_found().retext("This name has no ENS card record."))?;
    Ok(EnsRecord {
        name,
        card: record.to_owned(),
        source: "operator_rpc".into(),
        block,
    })
}

/// Check an ENS address card record through local Helios
///
/// Only a site administrator can request this check. The operator must run
/// Helios locally with a trusted mainnet checkpoint. Only on-chain card
/// records are supported. No record or off-chain gateway URL is fetched.
/// The reply does not verify the name on a device or authorize any connection.
#[utoipa::path(get, path = "/api/v1/admin/networks/ens/{name}", tag = "Admin", operation_id = "admin_resolve_ens",
    params(("name" = String, Path, description = "Lowercase ASCII .eth name, such as chat.eth")),
    responses(
        (status = 200, description = "ENS card text record for display", body = EnsRecord),
        (status = 400, description = "Invalid or unsupported ENS name", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Direct session required", body = ApiErrorBody),
        (status = 404, description = "Not a site administrator, or no card record", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 502, description = "Invalid or unsupported RPC answer", body = ApiErrorBody),
        (status = 503, description = "Local Helios not configured, not synced or unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn admin_resolve_ens(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
) -> Result<Json<EnsRecord>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    check_admin(&mut *state.db.acquire().await?, &session).await?;
    lookup(state.cards.helios.as_ref(), name, state.clock.unix())
        .await
        .map(Json)
}

#[cfg(test)]
mod tests;
