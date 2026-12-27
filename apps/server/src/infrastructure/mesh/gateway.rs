//! Bridge one operator-configured local node. Only encrypted hosted packets
//! are admitted. The application session bound at pairing remains the authority.
//! No inbound field names a user, gateway, network destination or timestamp.

mod downlink;
mod settings;
#[cfg(test)]
mod tests;

use axum::{Json, extract::State, http::StatusCode};
use rchat_mesh::airtime::Preset;
use rchat_mesh::frame::{self, Kind};
use rchat_mesh::gateway::Gateway;
use rchat_mesh::instance::{HELD_MINUTES, Uplink};
use rchat_mesh::keys::{DeviceKey, route_of};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row, any::AnyRow};
use std::sync::LazyLock;
use utoipa::ToSchema;

use crate::api::{self, ApiError, ApiErrorBody, reauth::AuthedSession};
use crate::db::User;
use crate::infrastructure::{domains, mesh_options};
use crate::state::AppState;

use super::{gate, keys, membership, uplink};

const HEARD_SECS: i64 = 6 * 3600;
const AIRTIME_MS: i64 = 60_000;
const CHANNELS: i64 = 3;

// Each jobs process owns one local adapter. Neither a second copy sharing
// this database nor a restarted process inherits a prior radio contact.
static LOCAL: LazyLock<Gateway> = LazyLock::new(|| Gateway(rand::random()));

/// Radio delivery choices for this sign-in.
///
/// An empty list never authorizes a transmission. Other sessions are private.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshSettings {
    /// Device row bound to this session, or null when not paired.
    device: Option<i64>,
    /// Hosted spaces explicitly selected for encrypted radio delivery.
    scopes: Vec<String>,
}

/// Change delivery for one pairing.
///
/// The device must belong to the session making the request.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MeshSetting {
    /// Instance-assigned device row returned by pairing.
    device: i64,
    /// Paired text channel or direct conversation such as c12 or d34.
    scope: String,
    /// True opts in to new text messages after the next verified radio contact.
    enabled: bool,
}

/// Get radio delivery settings for this session.
///
/// Requires a first-party session. Only current, readable pairings are returned.
#[utoipa::path(get, path="/api/v1/mesh/settings", tag="Mesh",
    responses(
        (status=200, description="Current device and its selected spaces",body=MeshSettings),
        (status=401, description="Sign in first",body=ApiErrorBody),
        (status=403, description="Mesh is disabled or session is ineligible",body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn mesh_settings(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<MeshSettings>, ApiError> {
    let options = gate::require(&state, &session, false).await?;
    settings::list(&state, &session, &options).await.map(Json)
}

/// Change radio delivery for one paired space.
///
/// Delivery is off until enabled for the current pairing. A local node with
/// operator consent can send new text from selected DMs and up to three text
/// channels. Disconnecting or leaving a space removes its choice.
#[utoipa::path(put, path="/api/v1/mesh/settings", tag="Mesh", request_body=MeshSetting,
    responses(
        (status=200, description="Updated choices for this session",body=MeshSettings),
        (status=400, description="Invalid request or too many channels selected",body=ApiErrorBody),
        (status=401, description="Sign in first",body=ApiErrorBody),
        (status=403, description="Mesh or downlink is disabled or session is ineligible",body=ApiErrorBody),
        (status=404, description="Space or pairing unavailable",body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn set_mesh_settings(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(change): Json<MeshSetting>,
) -> Result<Json<MeshSettings>, ApiError> {
    let options = gate::require(&state, &session, change.enabled).await?;
    if change.enabled && !super::downlink_enabled(&state) {
        return Err(ApiError::off_site(
            StatusCode::FORBIDDEN,
            "Mesh downlink is off on this site",
            &rchat_settings::items::MESH_DOWNLINK,
        ));
    }
    settings::change(&state, &session, &change, &options).await?;
    settings::list(&state, &session, &options).await.map(Json)
}

/// A device joined to the *same* account's still-present session. The stored
/// token hash is only a row binding. Never reconstruct or accept a bearer.
struct Bound {
    id: i64,
    account: String,
    handle: String,
    stored: String,
    wrapped: Vec<u8>,
    domain: Option<i64>,
}

impl Bound {
    fn read(row: &AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("device")?,
            account: row.try_get("username")?,
            handle: row.try_get("session_id")?,
            stored: row.try_get("session_key")?,
            wrapped: row.try_get("key_wrapped")?,
            domain: row.try_get("domain_id")?,
        })
    }

    async fn device_key(&self, state: &AppState) -> Result<DeviceKey, ApiError> {
        let instance = keys::instance(&state.db).await?;
        let ciphertext = keys::open(
            &state.db,
            &mut *state.db.acquire().await?,
            "mesh_devices",
            &self.stored,
            &self.wrapped,
        )
        .await?;
        DeviceKey::accept(&instance, &ciphertext).map_err(ApiError::internal)
    }

    // Run inside a fresh SocketDomain task-local context. The actual live
    // token's handle resolves expiry, suspension and overdue protections,
    // without refreshing the idle clock through background radio traffic.
    async fn viewer(&self, state: &AppState) -> Result<Option<User>, ApiError> {
        if self.handle.is_empty() || !domains::socket_session(self.domain) {
            return Ok(None);
        }
        let Some(user) = api::allowed(api::user_for_handle(state, &self.handle).await)?.flatten()
        else {
            return Ok(None);
        };
        if user.uid <= 0
            || user.username != self.account
            || user.principal.grant().is_some()
            || api::restricted(&state.db, &user, state.clock.unix()).await
        {
            return Ok(None);
        }
        Ok(Some(user.plain()))
    }
}

// A single instance node has one quota per period across connections and
// copies. A backward clock must not reset an allowance that was already used.
async fn charge(
    conn: &mut AnyConnection,
    kind: &'static str,
    period: i64,
    amount: i64,
    limit: i64,
) -> sqlx::Result<bool> {
    if !(1..=limit).contains(&amount) {
        return Ok(false);
    }
    Ok(sqlx::query(
        "INSERT INTO mesh_radio_budget(kind,period,used) VALUES($1,$2,$3)
         ON CONFLICT(kind) DO UPDATE SET period=$2,
            used=CASE WHEN mesh_radio_budget.period=$2 THEN mesh_radio_budget.used+$3 ELSE $3 END
         WHERE mesh_radio_budget.period<$2 OR (mesh_radio_budget.period=$2 AND mesh_radio_budget.used+$3<=$4)"
    ).bind(kind).bind(period).bind(amount).bind(limit).execute(conn).await?.rows_affected() == 1)
}

/// Accept one decoded packet from the trusted local adapter.
pub(crate) async fn receive(state: &AppState, from: u32, frame: &[u8]) -> Result<Uplink, ApiError> {
    receive_on(state, from, frame, Some(*LOCAL)).await
}

/// Transport-selected return path, never a value supplied by the radio.
/// Receive-only brokers cannot arm any gateway for downlink.
pub(super) async fn receive_on(
    state: &AppState,
    from: u32,
    frame: &[u8],
    receiver: Option<Gateway>,
) -> Result<Uplink, ApiError> {
    let options = mesh_options(state).await?;
    if !options.mesh || !options.mesh_uplink || matches!(from, 0 | u32::MAX) {
        return Ok(Uplink::Ignored);
    }
    let now = state.clock.unix();
    let minute = gate::minute(now)?;
    if !charge(
        &mut *state.db.acquire().await?,
        "receive",
        i64::from(minute),
        1,
        i64::from(options.mesh_uplink_per_min),
    )
    .await?
    {
        return Ok(Uplink::Later);
    }
    let Some(parts) = frame::split(frame) else {
        return Ok(Uplink::Ignored);
    };
    let head = parts.head;
    if head.p2p || head.route != route_of(&state.instance.id) {
        return Ok(Uplink::NotOurs);
    }
    if head.kind != Kind::Msg as u8 {
        return Ok(Uplink::Ignored);
    }
    // Short radio addresses may collide. Bound decapsulation work, then
    // demand exactly one valid tag. No decision relies on node number alone.
    let rows = sqlx::query(
        "SELECT d.id AS device,d.username,d.session_key,d.key_wrapped,t.session_id,x.domain_id
         FROM mesh_id_index i JOIN mesh_scopes s ON s.id=i.pairing_id
         JOIN mesh_devices d ON d.id=s.device AND d.username=s.username
         JOIN mesh_day_roots r ON r.id=i.generation AND r.scope=s.scope
         JOIN tokens t ON t.token=d.session_key AND t.username=d.username
         LEFT JOIN domain_sessions x ON x.token=t.token
         WHERE i.space_id=$1 AND i.sender_id=$2 AND d.node_num=$3 AND d.refreshed_at >= $4
           AND s.send=1 AND r.day <= $5 AND t.session_id IS NOT NULL
           AND (x.domain_id IS NULL OR EXISTS(SELECT 1 FROM site_domains a WHERE a.id=x.domain_id AND a.state='active'))
         LIMIT 9"
    ).bind(head.space.as_slice()).bind(head.sender.as_slice()).bind(i64::from(from))
        .bind(membership::cutoff(&options,now)).bind(i64::from(head.day())).fetch_all(&state.db).await?;
    if rows.is_empty() || rows.len() > 8 {
        return Ok(Uplink::NotOurs);
    }
    let mut verified = None;
    for row in &rows {
        let device = Bound::read(row)?;
        let key = device.device_key(state).await?;
        let day = head.day();
        if [Some(day), day.checked_sub(1), day.checked_add(1)]
            .into_iter()
            .flatten()
            .any(|d| key.check_uplink(frame, d))
            && verified.replace((device, key)).is_some()
        {
            return Ok(Uplink::Dropped);
        }
    }
    let Some((device, key)) = verified else {
        return Ok(Uplink::Forged);
    };
    let id = device.id;
    let result = domains::SocketDomain::capture(state)
        .run(async {
            let Some(user) = device.viewer(state).await? else {
                return Ok(None);
            };
            uplink::deliver_bound(state, &user, id, device.stored, key, &options, frame)
                .await
                .map(Some)
        })
        .await?;
    let Some(result) = result else {
        return Ok(Uplink::NotOurs);
    };
    let outcome = match result.status {
        "accepted" => Uplink::Accepted,
        "ignored" => Uplink::Ignored,
        "not_ours" => Uplink::NotOurs,
        "forged" => Uplink::Forged,
        "stale" => Uplink::Stale,
        "future" => Uplink::Future,
        "duplicate" => Uplink::Duplicate,
        "over_burst" => Uplink::OverBurst,
        "later" => Uplink::Later,
        "slow_mode" => Uplink::SlowMode,
        _ => Uplink::Dropped,
    };
    if super::downlink_enabled(state)
        && outcome == Uplink::Accepted
        && head.minute.abs_diff(minute) <= HELD_MINUTES
        && let Some(message) = result.message_id
        && let Some(receiver) = receiver
    {
        settings::heard(state, id, message, now, receiver).await?;
    }
    Ok(outcome)
}

/// Return at most one ciphertext for immediate, single transmission by the
/// already inspected, unlicensed node. The worker never retries this result.
pub(crate) async fn next_downlink(
    state: &AppState,
    preset: Preset,
) -> Result<Option<Vec<u8>>, ApiError> {
    next_on(state, preset, *LOCAL).await
}

/// A transport may consume only a choice armed on this same receiver.
pub(super) async fn next_on(
    state: &AppState,
    preset: Preset,
    receiver: Gateway,
) -> Result<Option<Vec<u8>>, ApiError> {
    if !super::downlink_enabled(state) {
        return Ok(None);
    }
    downlink::next(state, preset, receiver).await
}
