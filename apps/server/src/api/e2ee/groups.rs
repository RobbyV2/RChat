//! Encryption groups: reading one, and its creation by the device the delivery service asked.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::codec::{Audience, Kind};
use rchat_e2ee::ds::{Created, View};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::E2eeDevice;
use crate::api::access::not_found;
use crate::api::instance::Peer;
use crate::api::{ApiError, ApiErrorBody};
use crate::db::Db;
use crate::e2ee::store::{GroupRow, Views, group_row};
use crate::state::AppState;

const INVALID_GROUP: &str = "Invalid group";
const TAKEN: &str = "The group is already set up";

/// An encryption group as a device in it sees it.
#[derive(Serialize, ToSchema)]
pub struct GroupView {
    /// 32 lowercase hex characters.
    pub id: String,
    /// The space it belongs to.
    pub space_id: String,
    /// `dm`, `everyone` or `viewset`.
    pub audience: String,
    /// `creating`, `live` or `closed`.
    pub state: String,
    /// The current epoch.
    pub epoch: i64,
    /// Devices in the group, guests included.
    pub leaves: i64,
    /// Guest devices in the group.
    pub guests: i64,
    /// The compliance member is in the group.
    pub compliance: bool,
    /// The calling device waits to be added.
    pub pending_for_me: bool,
    /// A removal waits for its commit; content waits until it lands.
    pub removal_pending: bool,
}

/// Whether `device` may see group `gid`: it holds a leaf, waits to be added, or was asked to
/// create it.
async fn in_group(db: &Db, group: &GroupRow, device: &str) -> Result<(bool, bool), ApiError> {
    let leaf = sqlx::query("SELECT 1 FROM e2ee_leaves WHERE group_id = $1 AND device_id = $2")
        .bind(&group.id)
        .bind(device)
        .fetch_optional(db)
        .await?
        .is_some();
    let pending = sqlx::query(
        "SELECT 1 FROM e2ee_pending WHERE group_id = $1 AND device_id = $2 AND op = 'add'",
    )
    .bind(&group.id)
    .bind(device)
    .fetch_optional(db)
    .await?
    .is_some();
    let creator = group.request_kind.as_deref() == Some("create")
        && group.request_device.as_deref() == Some(device);
    Ok((leaf || pending || creator, pending))
}

/// Read an encryption group
///
/// The group's state and epoch, for a device that holds a leaf in it, waits to be added, or was
/// asked to create it; any other caller gets the same 404 as a group that doesn't exist.
/// Requires a bearer token and a registered device. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}", tag = "End-to-end encryption", operation_id = "e2ee_group", params(("gid" = String, Path, description = "Group id")), responses((status = 200, description = "The group", body = GroupView), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_group(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
) -> Result<Json<GroupView>, ApiError> {
    let db = &state.db;
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    let (seen, pending_for_me) = in_group(db, &group, &device.id).await?;
    if !seen {
        return Err(not_found());
    }
    let removal_pending = sqlx::query("SELECT 1 FROM e2ee_pending WHERE group_id = $1 AND op = 'remove' AND urgent = 1 AND proposal_ref IS NOT NULL AND epoch = $2")
        .bind(&group.id)
        .bind(group.epoch)
        .fetch_optional(db)
        .await?
        .is_some();
    let GroupRow {
        id,
        space_id,
        audience,
        state: group_state,
        epoch,
        leaves,
        guests,
        compliance,
        request_kind: _,
        request_device: _,
    } = group;
    Ok(Json(GroupView {
        id,
        space_id,
        audience,
        state: group_state,
        epoch,
        leaves,
        guests,
        compliance,
        pending_for_me,
        removal_pending,
    }))
}

/// A group as its creator made it.
#[derive(Deserialize, ToSchema)]
pub struct GroupPut {
    /// The group's GroupInfo message at epoch 0, with its external key and without its tree,
    /// base64url without padding.
    pub group_info: String,
    /// The group's ratchet tree, base64url without padding.
    pub tree: String,
}

/// A group's epoch after a change.
#[derive(Serialize, ToSchema)]
pub struct EpochOut {
    /// The group's epoch now.
    pub epoch: i64,
}

fn bytes(text: &str, field: &str) -> Result<Vec<u8>, ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| ApiError::invalid(INVALID_GROUP, field))
}

/// What a new group must be bound to.
struct Binding {
    audience: Audience,
    space_id: [u8; 16],
    generation: i64,
    compliance: bool,
    public: bool,
    instance: String,
    ds: [u8; 32],
}

impl Binding {
    fn holds(&self, created: &Created) -> bool {
        let ext = &created.ext;
        ext.audience == self.audience
            && ext.space_id == self.space_id
            && i64::from(ext.generation) == self.generation
            && ext.compliance == self.compliance
            && ext.public == self.public
            && ext.instance == self.instance
            && created.external_senders == [self.ds]
    }
}

async fn binding_of(
    state: &AppState,
    group: &GroupRow,
    instance: String,
) -> Result<Binding, ApiError> {
    let space = sqlx::query("SELECT generation, public FROM e2ee_spaces WHERE id = $1")
        .bind(&group.space_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    let audience = match group.audience.as_str() {
        "dm" => Audience::Dm,
        "everyone" => Audience::Everyone,
        _ => Audience::Viewset,
    };
    let space_id = hex::decode(&group.space_id)
        .ok()
        .and_then(|b| <[u8; 16]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| ApiError::internal("a space id is not 16 bytes"))?;
    Ok(Binding {
        audience,
        space_id,
        generation: space.try_get(0)?,
        compliance: group.compliance,
        public: space.try_get::<i64, _>(1)? != 0,
        instance,
        ds: crate::e2ee::ds_keys(&state.db).await?.signer.public(),
    })
}

/// Counts a problem of `kind` with group `gid` for the hidden admin panel.
pub(crate) async fn note_problem(db: &Db, gid: &str, kind: &str, now: i64) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO e2ee_problems(group_id, kind, count, last_at) VALUES($1, $2, 1, $3) ON CONFLICT(group_id, kind) DO UPDATE SET count = e2ee_problems.count + 1, last_at = excluded.last_at")
        .bind(gid)
        .bind(kind)
        .bind(now)
        .execute(db)
        .await
        .map(|_| ())
}

/// Set up an encryption group
///
/// The device the delivery service asked to create the group sends it at epoch 0: one leaf,
/// its own, bound to the group's space, generation, audience, compliance and public choices
/// and to this instance's host, with this instance's delivery key as its only external sender.
/// The first one sent wins; the group goes live. Requires a bearer token and the asked device.
/// General rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/e2ee/groups/{gid}", tag = "End-to-end encryption", operation_id = "e2ee_create_group", params(("gid" = String, Path, description = "Group id")), request_body = GroupPut, responses((status = 200, description = "The group is live", body = EpochOut), (status = 400, description = "`Invalid group`: unreadable, more than one leaf, not this device's leaf, or bound to something else; or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses", body = ApiErrorBody), (status = 409, description = "`The group is already set up`, or another device was asked to set it up", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_group(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Json(req): Json<GroupPut>,
) -> Result<Json<EpochOut>, ApiError> {
    let db = &state.db;
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    if !in_group(db, &group, &device.id).await?.0 {
        return Err(not_found());
    }
    let asked = group.state == "creating"
        && group.request_kind.as_deref() == Some("create")
        && group.request_device.as_deref() == Some(device.id.as_str());
    if !asked {
        return Err(ApiError::conflict(StatusCode::CONFLICT, TAKEN));
    }
    let group_info = bytes(&req.group_info, "group_info")?;
    let tree = bytes(&req.tree, "tree")?;
    let t = state.clock.unix();
    let invalid = || ApiError::invalid(INVALID_GROUP, "group_info");
    let (view, created) = View::from_created(&group_info, &tree).map_err(|_| invalid())?;
    let signature_pub: String =
        sqlx::query_scalar("SELECT signature_pub FROM e2ee_devices WHERE id = $1")
            .bind(&device.id)
            .fetch_one(db)
            .await?;
    let creator = &created.creator;
    let own = creator.identity.kind == Kind::Device
        && creator.identity.username == device.username
        && creator.identity.device_id == device.id
        && URL_SAFE_NO_PAD.encode(creator.signature_pub) == signature_pub
        && hex::encode(created.gid) == gid;
    if !own {
        return Err(invalid());
    }
    let instance = state
        .instance
        .host(&state.instance.origin(peer, &headers))
        .to_lowercase();
    if !binding_of(&state, &group, instance).await?.holds(&created) {
        note_problem(db, &gid, "binding", t).await?;
        return Err(invalid());
    }
    let blob = view.save();
    let mut tx = db.begin().await?;
    let live = sqlx::query("UPDATE e2ee_groups SET state = 'live', epoch = 0, public_state = $2, group_info = $3, leaves = 1, creator_device = $4, request_kind = NULL, request_device = NULL, request_at = NULL, last_epoch_at = $5 WHERE id = $1 AND state = 'creating' AND request_kind = 'create' AND request_device = $4")
        .bind(&gid)
        .bind(&blob)
        .bind(&group_info)
        .bind(&device.id)
        .bind(t)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if live != 1 {
        return Err(ApiError::conflict(StatusCode::CONFLICT, TAKEN));
    }
    sqlx::query("INSERT INTO e2ee_leaves(group_id, leaf, device_id, username, kind, added_epoch, last_commit_at) VALUES($1, $2, $3, $4, 'device', 0, $5)")
        .bind(&gid)
        .bind(i64::from(creator.index))
        .bind(&device.id)
        .bind(&device.username)
        .bind(t)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Views::shared().wrote(db, &gid, 0, blob);
    Ok(Json(EpochOut { epoch: 0 }))
}
