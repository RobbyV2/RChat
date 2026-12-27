//! First-party mesh pairing and hosted text delivery. A session may only
//! submit frames sent by its own live pairing. Only a configured jobs copy opens a local node.

pub(crate) mod broker;
mod gate;
pub(crate) mod gateway;
mod keys;
mod membership;
mod node;
#[cfg(test)]
mod tests;
mod uplink;
pub(crate) mod worker;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::access::grants;
use crate::api::audit::{Action, Details};
use crate::api::reauth::AuthedSession;
use crate::api::{ApiError, ApiErrorBody, OkResp, ok};
use crate::state::AppState;

pub(crate) use keys::reseal;
pub(crate) use uplink::MeshSend;

fn downlink_enabled(state: &AppState) -> bool {
    state.mesh_downlink
}

/// Expire delayed-delivery records even when pairing has stopped or mesh
/// was switched off. The jobs role already holds the DB maintenance lease.
pub(crate) async fn expire(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let options = super::mesh_options(state).await?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    membership::sweep(&mut tx, &options, now).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/mesh/devices", get(mesh_devices).post(pair_mesh_device))
        .route("/mesh/devices/{id}", delete(unpair_mesh_device))
        .route("/mesh/scopes/{scope}/pairings", get(mesh_pairings))
        .route("/mesh/uplink", post(mesh_uplink))
        .route(
            "/servers/{name}/mesh",
            get(server_mesh).put(set_server_mesh),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
}

/// Pairing information for the signed-in account.
///
/// All binary fields in the mesh API use unpadded base64url.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshDevices {
    /// Instance identity used to derive the hosted radio route.
    instance_id: String,
    /// Suite-prefixed H1 encapsulation key for this instance.
    kem_public: String,
    /// Minimum seconds between transmissions from the same device.
    rate_secs: u32,
    /// Maximum age of an uploaded frame in days.
    days_kept: u32,
    /// The account's current pairings, including its other sessions.
    devices: Vec<MeshDevice>,
}

/// One node paired by this account.
///
/// Only the owning session can refresh it or upload its frames.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshDevice {
    /// Instance-assigned device row used to upload or unpair.
    id: i64,
    /// App-generated local identifier for this device.
    device_id: String,
    /// Meshtastic node number supplied at pairing.
    node_num: u32,
    /// Hosted scopes still readable by this account.
    scopes: Vec<String>,
}

/// The complete set of spaces this device opts into.
///
/// Repeat the same identifier and ciphertext for a refresh. A new exchange requires unpairing.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MeshPair {
    /// Local device identifier, 1 to 128 ASCII letters, digits, dots, underscores or dashes.
    device_id: String,
    /// Unsigned node number, excluding zero and the broadcast address.
    node_num: u32,
    /// H1 encapsulation ciphertext from DeviceKey::pair, never the shared secret.
    ciphertext: String,
    /// Up to 32 distinct hosted channels (c12) or DMs (d34). Omitted spaces are unpaired.
    scopes: Vec<String>,
}

/// The result of pairing or refreshing one node.
///
/// Each space is authorized independently before any keys are released.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshPaired {
    /// Instance-assigned device row.
    id: i64,
    /// The selected spaces, each with its own pairing and key schedule.
    scopes: Vec<MeshScope>,
}

/// Keys and membership for one selected space.
///
/// Read-only members receive keys for opening messages.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshScope {
    /// Canonical channel or DM scope.
    scope: String,
    /// Random 16-byte identifier of this device in this space.
    pairing: String,
    /// Whether this account can currently post text here.
    send: bool,
    /// Device-wrapped roots from today through the configured advance window.
    roots: Vec<MeshRoot>,
    /// First page of live pairings for this space.
    members: MeshMembers,
}

/// A day root wrapped by the shared mesh implementation.
///
/// The row, day, scope and pairing are authenticated when the root is opened.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshRoot {
    /// Identifier of this root generation.
    row: i64,
    /// UTC day counted from January 1, 2026.
    day: u32,
    /// Encrypted bytes of rchat_mesh::roots::Wrapped.
    wire: String,
    /// Highest accepted counter under this key, or null if none. Always advance past it.
    floor: Option<u32>,
}

/// One page of live mesh membership.
///
/// Start a new snapshot without a cursor when refreshing.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshMembers {
    /// Up to 500 current pairings in cursor order.
    pairings: Vec<MeshMember>,
    /// Cursor to pass as after, or null on the final page.
    next: Option<i64>,
}

/// One device in the selected space.
///
/// No node numbers, gateway locations or device keys are shared here.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshMember {
    /// The 16-byte identifier used to derive the sender key.
    pairing: String,
    /// Account name, or an empty string if the account is hidden from this viewer.
    account: String,
    /// The send permission recorded at the most recent access check.
    send: bool,
}

/// Cursor for a snapshot of the pairing list.
#[derive(Deserialize)]
pub(crate) struct Page {
    /// Last row returned by the preceding page, omitted to start over.
    after: Option<i64>,
}

/// A batch of the current session's own frames.
///
/// Anonymous uploads and uploads for other devices are refused.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MeshUpload {
    /// The device row returned by pairing.
    device: i64,
    /// One to sixteen unpadded base64url frames, each at most 219 bytes.
    frames: Vec<String>,
}

/// Per-frame decisions in submission order.
///
/// A retry uses the original frame bytes.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshResults {
    /// One decision for every submitted frame.
    results: Vec<MeshResult>,
}

/// The fate of one uploaded frame.
///
/// Only an accepted text or an identical retry can name a message.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshResult {
    /// One of accepted, duplicate, ignored, not_ours, forged, stale, future, over_burst, later, slow_mode or dropped.
    status: &'static str,
    /// Hosted message id when delivery was confirmed.
    message_id: Option<i64>,
}

/// The mesh choice of a hosted server.
///
/// The site switch always takes precedence over this choice.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerMesh {
    /// Whether members may opt into mesh in this server's text channels.
    enabled: bool,
}

/// List the account's mesh devices.
///
/// Returns the instance pairing key and current transmission limits to first-party sessions.
#[utoipa::path(get, path = "/api/v1/mesh/devices", tag = "Mesh",
    responses(
        (status = 200, description = "Account devices and instance key", body = MeshDevices),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh is off or the caller is an app", body = ApiErrorBody),
        (status = 503, description = "Pairing key unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn mesh_devices(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<MeshDevices>, ApiError> {
    let options = gate::require(&state, &session, false).await?;
    let key = keys::instance(&state.db).await?;
    Ok(Json(MeshDevices {
        instance_id: state.instance.id.clone(),
        kem_public: keys::encode(key.encapsulation_key().encode()),
        rate_secs: options.mesh_rate_secs,
        days_kept: options.mesh_days_kept,
        devices: membership::devices(&state, &session, &options).await?,
    }))
}

/// Pair or refresh the current session's node.
///
/// Checks membership in every space. Only hosted text channels and DMs without end-to-end encryption can use day roots.
#[utoipa::path(post, path = "/api/v1/mesh/devices", tag = "Mesh", request_body = MeshPair,
    responses(
        (status = 200, description = "Device and wrapped day roots", body = MeshPaired),
        (status = 400, description = "Invalid pairing fields or exchange", body = ApiErrorBody),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh is disabled or session is ineligible", body = ApiErrorBody),
        (status = 404, description = "At least one space is unavailable", body = ApiErrorBody),
        (status = 409, description = "Unpair the previous device before replacing it", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn pair_mesh_device(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<MeshPair>,
) -> Result<Json<MeshPaired>, ApiError> {
    let options = gate::require(&state, &session, false).await?;
    membership::pair(&state, &session, req, &options)
        .await
        .map(Json)
}

/// Disconnect a node owned by this account.
///
/// Revoking another session's device also retires the active day roots it received.
#[utoipa::path(delete, path = "/api/v1/mesh/devices/{id}", tag = "Mesh",
    params(("id" = i64, Path, description = "Instance-assigned device row")),
    responses(
        (status = 200, description = "Device disconnected", body = OkResp),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh is off or the caller is an app", body = ApiErrorBody),
        (status = 404, description = "No such device on this account", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn unpair_mesh_device(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    gate::require(&state, &session, false).await?;
    membership::unpair(&state, &session, id).await?;
    Ok(ok())
}

/// Read a space's current mesh pairings.
///
/// Requires a live pairing in the requesting session and current permission to read the space.
#[utoipa::path(get, path = "/api/v1/mesh/scopes/{scope}/pairings", tag = "Mesh",
    params(("scope" = String, Path, description = "Channel or DM scope such as c12 or d3"),
        ("after" = Option<i64>, Query, description = "Cursor from the previous page")),
    responses(
        (status = 200, description = "One page of live pairings", body = MeshMembers),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh is off or the caller is an app", body = ApiErrorBody),
        (status = 404, description = "Space unavailable or session unpaired", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn mesh_pairings(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(scope): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<MeshMembers>, ApiError> {
    let options = gate::require(&state, &session, false).await?;
    membership::page(
        &state,
        &session,
        &scope,
        page.after.unwrap_or_default(),
        &options,
    )
    .await
    .map(Json)
}

/// Deliver the paired session's own mesh text.
///
/// Verifies the route, device tag, time, replay counter, current permissions and limits before the normal hosted message write.
#[utoipa::path(post, path = "/api/v1/mesh/uplink", tag = "Mesh", request_body = MeshUpload,
    responses(
        (status = 200, description = "Per-frame upload decisions", body = MeshResults),
        (status = 400, description = "Invalid batch size or encoding", body = ApiErrorBody),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh uploads are disabled or caller is ineligible", body = ApiErrorBody),
        (status = 404, description = "Device not paired to this session", body = ApiErrorBody),
        (status = 429, description = "Upload allowance exhausted for this minute", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn mesh_uplink(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<MeshUpload>,
) -> Result<Json<MeshResults>, ApiError> {
    let options = gate::require(&state, &session, true).await?;
    uplink::batch(&state, &session, req, &options)
        .await
        .map(Json)
}

/// Read the server's mesh policy.
///
/// Members may inspect the server switch even when their own device is unpaired.
#[utoipa::path(get, path = "/api/v1/servers/{name}/mesh", tag = "Mesh",
    params(("name" = String, Path, description = "Hosted server name")),
    responses(
        (status = 200, description = "Current server choice", body = ServerMesh),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Mesh is off or the caller is an app", body = ApiErrorBody),
        (status = 404, description = "Server unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn server_mesh(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
) -> Result<Json<ServerMesh>, ApiError> {
    gate::require(&state, &session, false).await?;
    let server = gate::member(&state.db, &name, &session.user).await?;
    let enabled = gate::enabled(&mut *state.db.acquire().await?, server.name()).await?;
    Ok(Json(ServerMesh { enabled }))
}

/// Allow or turn off mesh in a hosted server.
///
/// Requires Manage server. Turning mesh off removes channel pairings and retires exposed roots in the same transaction.
#[utoipa::path(put, path = "/api/v1/servers/{name}/mesh", tag = "Mesh", request_body = ServerMesh,
    params(("name" = String, Path, description = "Hosted server name")),
    responses(
        (status = 200, description = "Stored server choice", body = ServerMesh),
        (status = 401, description = "Sign in first", body = ApiErrorBody),
        (status = 403, description = "Manage server required or site mesh disabled", body = ApiErrorBody),
        (status = 404, description = "Server unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn set_server_mesh(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(req): Json<ServerMesh>,
) -> Result<Json<ServerMesh>, ApiError> {
    gate::require(&state, &session, false).await?;
    let server = gate::member(&state.db, &name, &session.user).await?;
    let grant = server.grant::<grants::ManageServer>(&state.db).await?;
    let mut edit = grant.editing(&state.db).await?;
    let name = server.name();
    let before = gate::enabled(edit.conn(), name).await?;
    if before != req.enabled {
        sqlx::query("INSERT INTO server_mesh(server,enabled) VALUES($1,$2) ON CONFLICT(server) DO UPDATE SET enabled=$2")
            .bind(name).bind(i64::from(req.enabled)).execute(edit.conn()).await?;
        if !req.enabled {
            membership::disable(edit.conn(), name, state.clock.unix()).await?;
        }
        edit.record(
            Action::ServerFeatures,
            Details::new().change("mesh", before, req.enabled),
        )
        .await?;
    }
    edit.commit().await?;
    Ok(Json(req))
}
