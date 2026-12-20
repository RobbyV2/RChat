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

/// Withdrawing an application's access stops sends as soon as the owner saves
/// the selection, even before a member has received the removal proposal.
pub(super) async fn removal_pending(db: &Db, gid: &str, epoch: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM e2ee_pending WHERE group_id=$1 AND op='remove' AND urgent=1
        AND (reason='retired' OR (proposal_ref IS NOT NULL AND epoch=$2))",
    )
    .bind(gid)
    .bind(epoch)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// An encryption group as a device in it sees it.
#[derive(Serialize, ToSchema)]
pub struct GroupView {
    /// 32 lowercase hex characters.
    pub id: String,
    /// The space it belongs to.
    pub space_id: String,
    /// `dm`, `everyone` or `viewset`.
    pub audience: String,
    /// The space's generation, as the group's binding names it.
    pub generation: i64,
    /// The DM the group belongs to; `null` for a server's.
    pub dm_id: Option<i64>,
    /// The DM's participants: one for a DM with oneself, two otherwise; empty for a server's.
    pub dm_users: Vec<String>,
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
pub(crate) async fn in_group(
    db: &Db,
    group: &GroupRow,
    device: &str,
) -> Result<(bool, bool), ApiError> {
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
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}", tag = "End-to-end encryption", operation_id = "e2ee_group", params(("gid" = String, Path, description = "Group id")), responses((status = 200, description = "The group", body = GroupView), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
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
    let removal_pending = removal_pending(db, &group.id, group.epoch).await?;
    let space = sqlx::query("SELECT generation, dm_id FROM e2ee_spaces WHERE id = $1")
        .bind(&group.space_id)
        .fetch_one(db)
        .await?;
    let dm_id: Option<i64> = space.try_get(1)?;
    let mut dm_users = match dm_id {
        Some(dm) => crate::db::dms::pair(db, dm, false)
            .await?
            .unwrap_or_default(),
        None => Vec::new(),
    };
    dm_users.dedup();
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
        generation: space.try_get(0)?,
        dm_id,
        dm_users,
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
    /// The service's key, with its suite id.
    ds: Vec<u8>,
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
            && created.external_senders == [self.ds.clone()]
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
#[utoipa::path(put, path = "/api/v1/e2ee/groups/{gid}", tag = "End-to-end encryption", operation_id = "e2ee_create_group", params(("gid" = String, Path, description = "Group id")), request_body = GroupPut, responses((status = 200, description = "The group is live", body = EpochOut), (status = 400, description = "`Invalid group`: unreadable, more than one leaf, not this device's leaf, or bound to something else; or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`The group is already set up`, or another device was asked to set it up", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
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
        && URL_SAFE_NO_PAD.encode(&creator.signature_pub) == signature_pub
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
    after_epoch(&state, &gid).await;
    Ok(Json(EpochOut { epoch: 0 }))
}

/// A commit of a member.
#[derive(Deserialize, ToSchema)]
pub struct CommitReq {
    /// The epoch the commit was made at.
    pub epoch: i64,
    /// The last handshake id the committer read.
    pub after: i64,
    /// The proposals it commits, by reference (lowercase hex).
    #[serde(default)]
    pub refs: Vec<String>,
    /// The commit message, base64url without padding.
    pub commit: String,
    /// The GroupInfo of the new epoch, with its external key and without its tree.
    pub group_info: String,
    /// The Welcome for the devices it adds, when it adds any.
    #[serde(default)]
    pub welcome: Option<String>,
}

/// An accepted commit.
#[derive(Serialize, ToSchema)]
pub struct CommitOut {
    /// The group's epoch now.
    pub epoch: i64,
    /// The commit's handshake id.
    pub id: i64,
}

/// What an accepted commit changed.
pub struct Accepted {
    pub epoch: i64,
    pub id: i64,
    /// The devices it added, with their leaves.
    pub added: Vec<(String, u32)>,
    /// The devices it removed.
    pub removed: Vec<String>,
}

/// A refused commit: an error, or a race the committer resolves by reading the log after
/// `after` and trying again.
pub enum Refused {
    Error(ApiError),
    /// Another commit moved the group first.
    Stale {
        epoch: i64,
        after: i64,
    },
    /// A security removal was issued after the committer's `after`.
    Changed {
        after: i64,
    },
}

pub(super) async fn commit_view(db: &Db, gid: &str, expected: i64) -> Result<View, Refused> {
    let (epoch, view) = Views::shared().load(db, gid).await?;
    if epoch != expected {
        let mut conn = db.acquire().await?;
        let after = crate::e2ee::log::last_id(&mut conn, gid).await?;
        return Err(Refused::Stale { epoch, after });
    }
    Ok(view)
}

impl From<ApiError> for Refused {
    fn from(e: ApiError) -> Refused {
        Refused::Error(e)
    }
}

impl From<sqlx::Error> for Refused {
    fn from(e: sqlx::Error) -> Refused {
        Refused::Error(e.into())
    }
}

impl axum::response::IntoResponse for Refused {
    fn into_response(self) -> axum::response::Response {
        let conflict = |error: &str| ApiError::conflict(StatusCode::CONFLICT, error);
        match self {
            Refused::Error(e) => e.into_response(),
            Refused::Stale { epoch, after } => {
                let mut fields = serde_json::Map::new();
                fields.insert("epoch".to_string(), epoch.into());
                fields.insert("after".to_string(), after.into());
                conflict(STALE).with_fields(fields)
            }
            Refused::Changed { after } => {
                let mut fields = serde_json::Map::new();
                fields.insert("after".to_string(), after.into());
                conflict(CHANGED).with_fields(fields)
            }
        }
    }
}

const STALE: &str = "Stale epoch";
const CHANGED: &str = "Proposals changed";
pub(super) const CLOSED: &str = "Group closed";
pub(super) const INVALID_COMMIT: &str = "Invalid commit";
const WELCOME_INCOMPLETE: &str = "Welcome incomplete";

pub(super) fn handshake_bytes(
    state: &AppState,
    text: &str,
    field: &str,
) -> Result<Vec<u8>, ApiError> {
    let data = URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| ApiError::invalid(INVALID_COMMIT, field))?;
    let max = state.limits.e2ee_handshake_max_mib as usize * 1024 * 1024;
    match data.len() <= max {
        true => Ok(data),
        false => Err(ApiError::limit(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Too large",
            &rchat_settings::items::E2EE_HANDSHAKE_MAX_MIB,
        )),
    }
}

/// The group's leaves whose devices were revoked or are gone.
async fn removable(db: &Db, gid: &str) -> sqlx::Result<Vec<u32>> {
    let leaves: Vec<i64> = sqlx::query_scalar("SELECT l.leaf FROM e2ee_leaves l WHERE l.group_id = $1 AND NOT EXISTS(SELECT 1 FROM e2ee_devices d WHERE d.id = l.device_id AND d.state <> 'revoked')")
        .bind(gid)
        .fetch_all(db)
        .await?;
    Ok(leaves
        .into_iter()
        .filter_map(|l| u32::try_from(l).ok())
        .collect())
}

/// The refs (hex) of the proposals the service issued for `epoch` up to `after`, and of the
/// security removals pending among them.
async fn issued(
    db: &Db,
    gid: &str,
    epoch: i64,
    after: i64,
) -> sqlx::Result<(Vec<Vec<u8>>, Vec<Vec<u8>>)> {
    let refs: Vec<String> = sqlx::query_scalar("SELECT proposal_ref FROM e2ee_handshakes WHERE group_id = $1 AND epoch = $2 AND kind = 'proposal' AND id <= $3 AND proposal_ref IS NOT NULL")
        .bind(gid)
        .bind(epoch)
        .bind(after)
        .fetch_all(db)
        .await?;
    let must: Vec<String> = sqlx::query_scalar("SELECT p.proposal_ref FROM e2ee_pending p WHERE p.group_id = $1 AND p.op = 'remove' AND p.urgent = 1 AND p.epoch = $2 AND p.proposal_ref IS NOT NULL AND EXISTS(SELECT 1 FROM e2ee_handshakes h WHERE h.group_id = p.group_id AND h.epoch = p.epoch AND h.proposal_ref = p.proposal_ref AND h.id <= $3)")
        .bind(gid)
        .bind(epoch)
        .bind(after)
        .fetch_all(db)
        .await?;
    let bytes = |list: Vec<String>| list.iter().filter_map(|r| hex::decode(r).ok()).collect();
    Ok((bytes(refs), bytes(must)))
}

/// An Add the service issued: the KeyPackage ref (hex) it consumed, and its device and account.
struct Invited {
    kp_ref: String,
    device: String,
    username: String,
}

/// The Adds among `refs` the service issued.
async fn added_packages(db: &Db, gid: &str, refs: &[String]) -> sqlx::Result<Vec<Invited>> {
    let mut out = Vec::new();
    for r in refs {
        let row = sqlx::query(
            "SELECT p.kp_ref, p.device_id, d.username FROM e2ee_pending p JOIN e2ee_devices d ON d.id = p.device_id WHERE p.group_id = $1 AND p.op = 'add' AND p.proposal_ref = $2 AND p.kp_ref IS NOT NULL",
        )
        .bind(gid)
        .bind(r)
        .fetch_optional(db)
        .await?;
        if let Some(row) = row {
            out.push(Invited {
                kp_ref: row.try_get(0)?,
                device: row.try_get(1)?,
                username: row.try_get(2)?,
            });
        }
    }
    Ok(out)
}

/// The accounts of the group's device leaves and pending Adds: whose apps get its handshake
/// events.
async fn audience(db: &Db, gid: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT username FROM e2ee_leaves WHERE group_id = $1 AND kind = 'device' UNION SELECT DISTINCT d.username FROM e2ee_pending p JOIN e2ee_devices d ON d.id = p.device_id WHERE p.group_id = $1 AND p.op = 'add' AND d.kind = 'device'")
        .bind(gid)
        .fetch_all(db)
        .await
}

/// Tells the group's devices about handshake `id`.
pub(crate) async fn announce(
    state: &AppState,
    gid: &str,
    id: i64,
    epoch: i64,
    kind: &str,
    data: &[u8],
) {
    let users = audience(&state.db, gid).await.unwrap_or_default();
    state.hub.broadcast(crate::ws::WsEvent::E2eeHandshake {
        group: gid.to_string(),
        id,
        epoch,
        kind: kind.to_string(),
        bytes: data.len() as i64,
        data: (data.len() <= crate::e2ee::log::INLINE_BYTES).then(|| URL_SAFE_NO_PAD.encode(data)),
        users,
    });
}

/// Brings the group's leaf rows from `was` to `merged` after a commit to `epoch`: the devices
/// it added (with their leaves) and the devices it removed.
pub(super) async fn sync_leaves(
    conn: &mut sqlx::AnyConnection,
    gid: &str,
    was: &[rchat_e2ee::client::Leaf],
    merged: &[rchat_e2ee::client::Leaf],
    epoch: i64,
) -> sqlx::Result<(Vec<(String, u32)>, Vec<String>)> {
    let before: std::collections::HashMap<u32, &str> = was
        .iter()
        .map(|l| (l.index, l.identity.device_id.as_str()))
        .collect();
    let after: std::collections::HashMap<u32, &str> = merged
        .iter()
        .map(|l| (l.index, l.identity.device_id.as_str()))
        .collect();
    let mut removed = Vec::new();
    for (index, dev) in &before {
        if after.get(index) != Some(dev) {
            sqlx::query("DELETE FROM e2ee_leaves WHERE group_id = $1 AND leaf = $2")
                .bind(gid)
                .bind(i64::from(*index))
                .execute(&mut *conn)
                .await?;
            removed.push(dev.to_string());
        }
    }
    let mut added = Vec::new();
    for leaf in merged {
        if before.get(&leaf.index) == Some(&leaf.identity.device_id.as_str()) {
            continue;
        }
        let kind = match leaf.identity.kind {
            Kind::Device => "device",
            Kind::Guest => "guest",
            Kind::Compliance => "compliance",
        };
        sqlx::query("INSERT INTO e2ee_leaves(group_id, leaf, device_id, username, kind, added_epoch) VALUES($1, $2, $3, $4, $5, $6)")
            .bind(gid)
            .bind(i64::from(leaf.index))
            .bind(&leaf.identity.device_id)
            .bind(&leaf.identity.username)
            .bind(kind)
            .bind(epoch)
            .execute(&mut *conn)
            .await?;
        added.push((leaf.identity.device_id.clone(), leaf.index));
    }
    let guests = merged
        .iter()
        .filter(|l| l.identity.kind == Kind::Guest)
        .count() as i64;
    sqlx::query("UPDATE e2ee_groups SET leaves = $2, guests = $3 WHERE id = $1")
        .bind(gid)
        .bind(merged.len() as i64)
        .bind(guests)
        .execute(&mut *conn)
        .await?;
    Ok((added, removed))
}

/// Brings a group that moved to a new epoch back to its target, re-arming what the commit left
/// out.
pub(super) async fn after_epoch(state: &AppState, gid: &str) {
    if let Err(e) =
        crate::e2ee::driver::changed(state, crate::e2ee::driver::Change::Group { gid }).await
    {
        tracing::warn!("an encryption group could not be reconciled: {}", e.error());
    }
}

/// Checks and logs a member commit of `device`: every check runs before any write, and the
/// writes run in one short transaction.
pub(crate) async fn accept_commit(
    state: &AppState,
    gid: &str,
    device: &E2eeDevice,
    req: CommitReq,
    now: i64,
) -> Result<Accepted, Refused> {
    let db = &state.db;
    let group = group_row(db, gid).await?.ok_or_else(not_found)?;
    if !in_group(db, &group, &device.id).await?.0 {
        return Err(not_found().into());
    }
    if group.state != "live" {
        return Err(ApiError::conflict(StatusCode::CONFLICT, CLOSED).into());
    }
    let commit = handshake_bytes(state, &req.commit, "commit")?;
    let group_info = handshake_bytes(state, &req.group_info, "group_info")?;
    let welcome = req
        .welcome
        .as_deref()
        .map(|w| handshake_bytes(state, w, "welcome"))
        .transpose()?;
    if group.epoch != req.epoch {
        let mut conn = db.acquire().await?;
        let after = crate::e2ee::log::last_id(&mut conn, gid).await?;
        return Err(Refused::Stale {
            epoch: group.epoch,
            after,
        });
    }
    let invalid = || ApiError::invalid(INVALID_COMMIT, "commit");
    let mut view = commit_view(db, gid, req.epoch).await?;
    Views::include_proposals(db, gid, &mut view, req.after).await?;
    let leaves = view.leaves().map_err(|_| invalid())?;
    let checked = view.check_commit(&commit).map_err(|_| invalid())?;
    let staged = checked.staged.clone();
    if device.application.is_some() {
        use rchat_identity::application_device::{Commit, application_commit_ok};
        if group.request_device.as_deref() != Some(device.id.as_str())
            || group.request_kind.as_deref() != Some("commit")
            || !staged.path
            || !staged.by_value.is_empty()
            || !staged.added.is_empty()
            || !staged.removed.is_empty()
            || !application_commit_ok(Commit::SelfUpdate, staged.refs.len())
        {
            return Err(ApiError::invalid(crate::e2ee::policy::NOT_ALLOWED, "commit").into());
        }
    }
    let mut claimed: Vec<Vec<u8>> = req
        .refs
        .iter()
        .map(|r| hex::decode(r).map_err(|_| invalid()))
        .collect::<Result<_, _>>()?;
    let mut committed = staged.refs.clone();
    claimed.sort();
    committed.sort();
    if claimed != committed {
        return Err(invalid().into());
    }
    let (issued, must_cover) = issued(db, gid, req.epoch, req.after).await?;
    let caller_leaf = leaves
        .iter()
        .find(|l| l.identity.device_id == device.id)
        .map(|l| l.index);
    let caller_kind = leaves
        .iter()
        .find(|l| l.identity.device_id == device.id)
        .map_or(Kind::Device, |l| l.identity.kind);
    let removable = removable(db, gid).await?;
    crate::e2ee::policy::member_commit(
        &staged,
        &crate::e2ee::policy::Allowed {
            issued: &issued,
            must_cover: &must_cover,
            caller_leaf,
            caller_kind,
            removable: &removable,
            leaves: &leaves,
        },
    )
    .map_err(|why| ApiError::invalid(why, "commit"))?;
    view.check_group_info(&group_info, &checked)
        .map_err(|_| invalid())?;
    let invited = added_packages(db, gid, &req.refs).await?;
    let incomplete = || ApiError::invalid(WELCOME_INCOMPLETE, "welcome");
    let parts = match (&welcome, staged.added.is_empty()) {
        (None, true) => Vec::new(),
        (Some(w), false) => rchat_e2ee::ds::trim_welcome(w).map_err(|_| incomplete())?,
        (None, false) | (Some(_), true) => return Err(incomplete().into()),
    };
    let mut welcomed: Vec<String> = parts.iter().map(|p| hex::encode(&p.key_package)).collect();
    let mut wanted: Vec<String> = invited.iter().map(|i| i.kp_ref.clone()).collect();
    welcomed.sort();
    wanted.sort();
    if welcomed != wanted || wanted.len() != staged.added.len() {
        return Err(incomplete().into());
    }
    let parts: Vec<(String, Vec<u8>)> = parts
        .into_iter()
        .filter_map(|p| {
            let kp = hex::encode(&p.key_package);
            invited
                .iter()
                .find(|i| i.kp_ref == kp)
                .map(|i| (i.device.clone(), p.welcome))
        })
        .collect();
    view.merge(checked).map_err(|_| invalid())?;
    let merged = view.leaves().map_err(|_| invalid())?;
    let blob = view.save();
    let tree = match parts.is_empty() {
        true => Vec::new(),
        false => view.tree().map_err(|_| invalid())?,
    };
    let new_epoch = req.epoch + 1;
    let mut tx = db.begin().await?;
    if !invited.is_empty()
        && let Some(target) = crate::e2ee::driver::target(&mut tx, gid, now).await?
        && invited.iter().any(|i| !target.contains(&i.device))
    {
        return Err(invalid().into());
    }
    let pending_removes: Vec<(String, i64)> = sqlx::query_as("SELECT p.proposal_ref, h.id FROM e2ee_pending p JOIN e2ee_handshakes h ON h.group_id = p.group_id AND h.epoch = p.epoch AND h.proposal_ref = p.proposal_ref WHERE p.group_id = $1 AND p.op = 'remove' AND p.urgent = 1 AND p.epoch = $2 AND h.id > $3")
        .bind(gid)
        .bind(req.epoch)
        .bind(req.after)
        .fetch_all(&mut *tx)
        .await?;
    let moved = sqlx::query("UPDATE e2ee_groups SET epoch = $3, public_state = $4, group_info = $5, last_epoch_at = $6, request_kind = NULL, request_device = NULL, request_at = NULL WHERE id = $1 AND epoch = $2 AND state = 'live' AND ($7 = '' OR (request_device=$7 AND request_kind='commit'))")
        .bind(gid)
        .bind(req.epoch)
        .bind(new_epoch)
        .bind(&blob)
        .bind(&group_info)
        .bind(now)
        .bind(device.application.as_ref().map_or("", |a| a.device()))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if moved != 1 {
        drop(tx);
        let row = group_row(db, gid).await?.ok_or_else(not_found)?;
        if row.state != "live" {
            return Err(ApiError::conflict(StatusCode::CONFLICT, CLOSED).into());
        }
        let mut conn = db.acquire().await?;
        let after = crate::e2ee::log::last_id(&mut conn, gid).await?;
        return Err(Refused::Stale {
            epoch: row.epoch,
            after,
        });
    }
    if let Some((_, id)) = pending_removes.iter().find(|(r, _)| !req.refs.contains(r)) {
        return Err(Refused::Changed { after: *id });
    }
    let id = crate::e2ee::log::append(
        &mut tx, gid, req.epoch, "commit", &device.id, None, &commit, now,
    )
    .await?;
    let (added, removed) = sync_leaves(&mut tx, gid, &leaves, &merged, new_epoch).await?;
    let compliance = |list: &[rchat_e2ee::client::Leaf]| {
        list.iter().any(|l| l.identity.kind == Kind::Compliance)
    };
    if compliance(&merged) && !compliance(&leaves) {
        let space: (String, i64) = sqlx::query_as("SELECT s.id, s.generation FROM e2ee_groups g JOIN e2ee_spaces s ON s.id = g.space_id WHERE g.id = $1")
            .bind(gid)
            .fetch_one(&mut *tx)
            .await?;
        crate::api::instance_audit::record_system(
            &mut tx,
            "e2ee_compliance_added",
            Some("group"),
            serde_json::json!({"space": space.0, "generation": space.1}),
            now,
        )
        .await?;
    }
    sqlx::query(
        "UPDATE e2ee_leaves SET last_commit_at = $3 WHERE group_id = $1 AND device_id = $2",
    )
    .bind(gid)
    .bind(&device.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    crate::e2ee::driver::consume(&mut tx, gid, &req.refs).await?;
    for r in &req.refs {
        sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1 AND proposal_ref = $2")
            .bind(gid)
            .bind(r)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE e2ee_pending SET proposal_ref = NULL, kp_ref = NULL, epoch = NULL WHERE group_id = $1 AND epoch = $2")
        .bind(gid)
        .bind(req.epoch)
        .execute(&mut *tx)
        .await?;
    let queued = match parts.is_empty() {
        true => Vec::new(),
        false => {
            crate::e2ee::trees::keep(&mut tx, gid, new_epoch, &tree, &group_info, now).await?;
            crate::e2ee::trees::queue(&mut tx, gid, new_epoch, &parts, now).await?
        }
    };
    tx.commit().await?;
    Views::shared().wrote(db, gid, new_epoch, blob);
    announce(state, gid, id, req.epoch, "commit", &commit).await;
    for (welcome, device) in queued {
        if let Some(who) = invited.iter().find(|i| i.device == device) {
            state.hub.broadcast(crate::ws::WsEvent::E2eeWelcome {
                id: welcome,
                group: gid.to_string(),
                epoch: new_epoch,
                device_id: device.clone(),
                username: who.username.clone(),
            });
        }
    }
    if !parts.is_empty() {
        let budget = i64::from(state.limits.e2ee_tree_store_mib) * 1024 * 1024;
        crate::e2ee::trees::prune(db, gid, budget).await?;
    }
    after_epoch(state, gid).await;
    Ok(Accepted {
        epoch: new_epoch,
        id,
        added,
        removed,
    })
}

/// Commit to an encryption group
///
/// A member's commit for the group's current epoch. The server checks it before it changes
/// anything: it must be a valid commit, name exactly `refs`, hold only proposals the server
/// issued for this epoch (and every pending security removal known at `after`), remove by
/// itself only leaves of revoked devices, keep the committer's credential and signature key,
/// come with the next epoch's GroupInfo, and, when it adds devices, with a Welcome for exactly
/// them. The first commit for an epoch wins; the others get 409 `Stale epoch` with the current
/// `epoch` and the last handshake id as `after`. A security removal issued after `after` that
/// the commit leaves out gives 409 `Proposals changed` with its id as `after`. Emits
/// `e2ee_handshake` to the group's devices. Bodies are at most `E2EE_HANDSHAKE_MAX_MIB` (8)
/// MiB each by default. Requires a bearer token and a registered device in the group. General
/// rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/commit", tag = "End-to-end encryption", operation_id = "e2ee_commit", params(("gid" = String, Path, description = "Group id")), request_body = CommitReq, responses((status = 200, description = "The commit is logged", body = CommitOut), (status = 400, description = "`Invalid commit`, `Commit not allowed`, `Welcome incomplete` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Stale epoch` (with `epoch` and `after`), `Proposals changed` (with `after`) or `Group closed`", body = ApiErrorBody), (status = 413, description = "`Too large`: a body over `E2EE_HANDSHAKE_MAX_MIB`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn commit(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Json(req): Json<CommitReq>,
) -> Result<Json<CommitOut>, Refused> {
    let now = state.clock.unix();
    let Accepted { epoch, id, .. } = accept_commit(&state, &gid, &device, req, now).await?;
    Ok(Json(CommitOut { epoch, id }))
}

/// Where a page of the log starts.
#[derive(Deserialize, utoipa::IntoParams)]
pub struct LogQuery {
    /// The last handshake id read; 0 or left out for the oldest kept.
    #[serde(default)]
    pub after: i64,
    /// At most this many, up to 50.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One logged handshake.
#[derive(Serialize, ToSchema)]
pub struct Handshake {
    /// Increasing over time.
    pub id: i64,
    /// The epoch it was made at.
    pub epoch: i64,
    /// `proposal`, `commit` or `external`.
    pub kind: String,
    /// `ds` for the server's own proposals, else the committing device.
    pub sender: String,
    /// A proposal's reference, lowercase hex.
    pub proposal_ref: Option<String>,
    /// The MLS message, base64url without padding.
    pub data: String,
    /// Unix seconds when it was logged.
    pub created_at: i64,
}

/// Read a group's handshake log
///
/// The proposals and commits of the group after `after`, oldest first: at most 50, and at most
/// 8 MiB unless one alone is larger, with `X-Next-Cursor` (the last id) when more follow. An
/// `after` older than the kept log (`E2EE_KEY_RETENTION_DAYS`) answers 410 `Log pruned`: the
/// device joins again. For a device with a leaf or a pending Add in the group. Requires a bearer
/// token and a registered device. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}/handshakes", tag = "End-to-end encryption", operation_id = "e2ee_handshakes", params(("gid" = String, Path, description = "Group id"), LogQuery), responses((status = 200, description = "The page", body = Vec<Handshake>), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 410, description = "`Log pruned`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn handshakes(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    axum::extract::Query(q): axum::extract::Query<LogQuery>,
) -> Result<crate::api::Paged<Handshake>, ApiError> {
    let db = &state.db;
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    if !in_group(db, &group, &device.id).await?.0 {
        return Err(not_found());
    }
    if crate::e2ee::log::pruned(db, &gid, q.after).await? {
        return Err(ApiError::app(StatusCode::GONE, "Log pruned"));
    }
    let limit = q
        .limit
        .unwrap_or(crate::e2ee::log::PAGE)
        .clamp(1, crate::e2ee::log::PAGE);
    let (entries, more) =
        crate::e2ee::log::page(db, &gid, q.after, limit, crate::e2ee::log::PAGE_BYTES).await?;
    let next = match (more, entries.last()) {
        (true, Some(last)) => Some(last.id.to_string()),
        (_, _) => None,
    };
    let page = entries
        .into_iter()
        .map(|e| Handshake {
            id: e.id,
            epoch: e.epoch,
            kind: e.kind,
            sender: e.sender,
            proposal_ref: e.proposal_ref,
            data: URL_SAFE_NO_PAD.encode(e.data),
            created_at: e.created_at,
        })
        .collect();
    Ok(crate::api::Paged(page, next))
}
