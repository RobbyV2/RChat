//! Private Waku light clients. One dedicated loopback client per operator
//! entry. Each belongs to a single account and accepts one filter at a time.
//! The browser selects a name, cluster and shard, never an address. Its
//! current reader must authenticate every encrypted peer frame in both
//! directions. The instance has neither the key nor the room identifier.

mod node;
mod rest;
#[cfg(test)]
mod tests;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rchat_settings::items as st;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::features::Feature;
use crate::api::reauth::{AuthedSession, Session};
use crate::api::{ApiError, ApiErrorBody, Settings, SettingsExt as _, access_profiles};
use crate::db;
use crate::state::AppState;

pub(crate) use node::Config;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/net/waku/nodes", get(waku_nodes))
        .route("/net/waku/mesh", post(waku_mesh))
        .layer(DefaultBodyLimit::max(2048))
}

/// The exact operator choice offered to this account on this server copy.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WakuNodeInfo {
    /// Operator label, never interpreted as a URL.
    name: String,
    /// Private static cluster. Public cluster 1 is unavailable.
    cluster: u16,
    /// Static relay shard within the cluster.
    shard: u16,
    /// Ephemeral reference to this configuration, unusable as authorization.
    selection: String,
}

/// List of private node choices for one signed-in account.
#[derive(Serialize, ToSchema)]
pub(crate) struct WakuNodes {
    /// Empty when the operator assigned no node to this account.
    nodes: Vec<WakuNodeInfo>,
}

/// One opaque encrypted mesh packet. No account or radio metadata.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WakuFrame {
    /// Daily mesh content topic derived by the shared frame codec.
    topic: String,
    /// Complete RChat P2P mesh text frame in padded standard Base64.
    payload: String,
}

/// A single action in a device's opt-in mesh relay.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WakuMeshRequest {
    /// A choice from the current account's list.
    node: WakuNodeInfo,
    /// Fresh 16 random bytes in lowercase hex, reused only by this subscription.
    handle: String,
    /// One of subscribe, poll, push or close.
    action: String,
    /// True while the user has chosen this node and turned on this relay.
    consent: bool,
    /// Only for subscribe. One or two current daily P2P mesh topics.
    #[serde(default)]
    topics: Vec<String>,
    /// Required for push and omitted otherwise.
    frame: Option<WakuFrame>,
}

/// A poll returns only matching, structurally valid packets. Always check
/// sender authorization, uplink tag and ciphertext locally before display.
#[derive(Serialize, ToSchema)]
pub(crate) struct WakuMeshResponse {
    /// Encrypted frames on a poll. Empty for other successful operations.
    frames: Vec<WakuFrame>,
}

fn unavailable() -> ApiError {
    ApiError::unavailable("The private Waku node is unavailable", None)
}

fn refused() -> ApiError {
    ApiError::unavailable_at(StatusCode::FORBIDDEN, "Private Waku relay is unavailable")
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid private mesh operation", "action")
}

fn direct(session: &Session) -> Result<(), ApiError> {
    let user = &session.user;
    if user.principal.grant().is_some() {
        return Err(ApiError::insufficient_scope("never"));
    }
    if user.uid <= 0 || user.suspended_at.is_some() || user.password_hash == db::PURGING_HASH {
        return Err(refused());
    }
    Ok(())
}

async fn push_limit(state: &AppState, session: &Session) -> Result<usize, ApiError> {
    let mesh = super::mesh_options(state).await?;
    if !mesh.mesh || !mesh.mesh_uplink {
        return Err(refused());
    }
    let rows = db::instance::controls(&state.db).await?;
    if !Settings::read_rows(&rows).on(Feature::P2p) {
        return Err(refused());
    }
    access_profiles::for_caller(
        &state.db,
        &session.user.username,
        rchat_access_policy::Switch::P2p,
        true,
        &st::FEATURE_P2P,
    )
    .await?;
    Ok(mesh.mesh_uplink_per_min.min(60) as usize)
}

/// List my private Waku nodes without contacting any node.
///
/// First-party accounts only. The operator assigns each node to a user ID.
#[utoipa::path(get, path="/api/v1/net/waku/nodes", tag="Mesh",
    responses(
        (status=200, description="My private Waku nodes", body=WakuNodes),
        (status=401, description="Sign in first", body=ApiErrorBody),
        (status=403, description="Relay is disabled", body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn waku_nodes(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<WakuNodes>, ApiError> {
    direct(&session)?;
    let nodes = state.waku.choices(session.user.uid);
    if !nodes.is_empty() {
        push_limit(&state, &session).await?;
    }
    Ok(Json(WakuNodes { nodes }))
}

/// Relay encrypted P2P text through an explicitly chosen private Waku node.
///
/// A filter belongs to this login on this copy and expires after one hour
/// at most. Poll every few seconds. Close when leaving the conversation.
#[utoipa::path(post, path="/api/v1/net/waku/mesh", tag="Mesh", request_body=WakuMeshRequest,
    responses(
        (status=200, description="Operation confirmed", body=WakuMeshResponse),
        (status=400, description="Invalid operation, topic or packet", body=ApiErrorBody),
        (status=401, description="Sign in first", body=ApiErrorBody),
        (status=403, description="Unavailable node, filter or relay permission", body=ApiErrorBody),
        (status=429, description="Relay limit reached", body=ApiErrorBody),
        (status=503, description="Private node unavailable", body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn waku_mesh(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(request): Json<WakuMeshRequest>,
) -> Result<Json<WakuMeshResponse>, ApiError> {
    direct(&session)?;
    let node = state.waku.chosen(session.user.uid, &request.node)?;
    let frames = node.execute(&state, &session, request).await?;
    Ok(Json(WakuMeshResponse { frames }))
}
