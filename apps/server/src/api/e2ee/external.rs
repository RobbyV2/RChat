//! Joining a group by a commit of one's own: a device that lost its state rejoins (a resync),
//! or a device of a small group joins when nobody added it in time.

use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_e2ee::codec::Kind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::E2eeDevice;
use super::groups::{
    CLOSED, INVALID_COMMIT, Refused, announce, handshake_bytes, in_group, sync_leaves,
};
use crate::api::access::not_found;
use crate::api::{ApiError, ApiErrorBody};
use crate::e2ee::policy::NOT_ALLOWED;
use crate::e2ee::store::{Views, group_row};
use crate::limits::bucket::Policy;
use crate::limits::shared::Rate;
use crate::state::AppState;

const TRY_AGAIN: &str = "Try again";
const TOO_MANY: &str = "Too many key updates. Try again later.";

static RESYNCS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_resyncs", 100_000));

fn per_day(n: u32) -> Policy {
    Policy::Tokens {
        burst: f64::from(n),
        per_sec: f64::from(n) / 86_400.0,
    }
}

/// A device's own commit that joins it to a group.
#[derive(Deserialize, ToSchema)]
pub struct ExternalReq {
    /// The epoch of the GroupInfo it was made from.
    pub epoch: i64,
    /// The commit message, base64url without padding.
    pub commit: String,
    /// The GroupInfo of the new epoch, with its external key and without its tree.
    pub group_info: String,
}

/// An accepted join.
#[derive(Serialize, ToSchema)]
pub struct ExternalOut {
    /// The group's epoch now.
    pub epoch: i64,
    /// The commit's handshake id.
    pub id: i64,
    /// The device's new leaf.
    pub leaf: u32,
}

/// Join a group by commit
///
/// The device's own commit, made from `GET /api/v1/e2ee/groups/{gid}/group_info`. A device
/// holding a leaf rejoins with it (a resync), and the commit removes only its old leaf; at most
/// `E2EE_RESYNCS_PER_DAY` (3) accepted resyncs per device and group by default. A device whose
/// Add waits longer than `E2EE_COMMIT_TIMEOUT_SECS` (15) in a group of at most
/// `E2EE_SMALL_GROUP_LEAVES` (50) devices joins with it. While a removal is pending it answers
/// 409 `Try again`; races with other commits answer 409 `Stale epoch`. Guests never join this
/// way. Emits `e2ee_handshake`. Requires a bearer token and a registered device. General
/// rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/external_commit", tag = "End-to-end encryption", operation_id = "e2ee_external_commit", params(("gid" = String, Path, description = "Group id")), request_body = ExternalReq, responses((status = 200, description = "The device is in the group", body = ExternalOut), (status = 400, description = "`Invalid commit`, `Commit not allowed` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Try again`, `Stale epoch` (with `epoch` and `after`) or `Group closed`", body = ApiErrorBody), (status = 413, description = "`Too large`: a body over `E2EE_HANDSHAKE_MAX_MIB`", body = ApiErrorBody), (status = 429, description = "`Too many key updates. Try again later.` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn external_commit(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Json(req): Json<ExternalReq>,
) -> Result<Json<ExternalOut>, Refused> {
    let db = &state.db;
    let now = state.clock.unix();
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    if !in_group(db, &group, &device.id).await?.0 {
        return Err(not_found().into());
    }
    if group.state != "live" {
        return Err(ApiError::conflict(StatusCode::CONFLICT, CLOSED).into());
    }
    let commit = handshake_bytes(&state, &req.commit, "commit")?;
    let group_info = handshake_bytes(&state, &req.group_info, "group_info")?;
    let not_allowed = || ApiError::invalid(NOT_ALLOWED, "commit");
    let invalid = || ApiError::invalid(INVALID_COMMIT, "commit");
    let row = sqlx::query_as::<_, (String, String)>(
        "SELECT kind, signature_pub FROM e2ee_devices WHERE id = $1",
    )
    .bind(&device.id)
    .fetch_one(db)
    .await?;
    if row.0 != "device" {
        return Err(not_allowed().into());
    }
    let signature_pub = super::sig_key(&row.1, "signature_pub")?;
    let pending_remove = sqlx::query("SELECT 1 FROM e2ee_pending WHERE group_id = $1 AND op = 'remove' AND urgent = 1 AND proposal_ref IS NOT NULL AND epoch = $2")
        .bind(&gid)
        .bind(group.epoch)
        .fetch_optional(db)
        .await?
        .is_some();
    if pending_remove {
        return Err(ApiError::conflict(StatusCode::CONFLICT, TRY_AGAIN).into());
    }
    if group.epoch != req.epoch {
        let mut conn = db.acquire().await?;
        let after = crate::e2ee::log::last_id(&mut conn, &gid).await?;
        return Err(Refused::Stale {
            epoch: group.epoch,
            after,
        });
    }
    let mut view = super::groups::commit_view(db, &gid, req.epoch).await?;
    let leaves = view.leaves().map_err(|_| invalid())?;
    let checked = view.check_commit(&commit).map_err(|_| invalid())?;
    let staged = checked.staged.clone();
    let own_old = leaves
        .iter()
        .find(|l| l.identity.device_id == device.id)
        .map(|l| l.index);
    let late_add = sqlx::query("SELECT 1 FROM e2ee_pending WHERE group_id = $1 AND device_id = $2 AND op = 'add' AND created_at <= $3")
        .bind(&gid)
        .bind(&device.id)
        .bind(now - i64::from(state.limits.e2ee_commit_timeout_secs))
        .fetch_optional(db)
        .await?
        .is_some()
        && group.leaves <= i64::from(state.limits.e2ee_small_group_leaves);
    let shaped = staged.committer.is_none()
        && staged.refs.is_empty()
        && staged.added.is_empty()
        && staged
            .by_value
            .iter()
            .all(|k| k == "external_init" || k == "remove");
    let resync = match (own_old, staged.removes_by_value.as_slice()) {
        (Some(old), [removed]) => *removed == old,
        (None, []) => false,
        (_, _) => return Err(not_allowed().into()),
    };
    if !shaped || !(resync || (own_old.is_none() && late_add)) {
        return Err(not_allowed().into());
    }
    view.check_group_info(&group_info, &checked)
        .map_err(|_| invalid())?;
    view.merge(checked).map_err(|_| invalid())?;
    let merged = view.leaves().map_err(|_| invalid())?;
    let own: Vec<&rchat_e2ee::client::Leaf> = merged
        .iter()
        .filter(|l| l.identity.device_id == device.id)
        .collect();
    let grown = merged.len() + staged.removes_by_value.len() == leaves.len() + 1;
    let leaf = match own.as_slice() {
        _ if !grown => return Err(not_allowed().into()),
        [joiner]
            if joiner.identity.kind == Kind::Device
                && joiner.identity.device_id == device.id
                && joiner.identity.username == device.username
                && joiner.signature_pub == signature_pub.bytes() =>
        {
            joiner.index
        }
        _ => return Err(not_allowed().into()),
    };
    let blob = view.save();
    let new_epoch = req.epoch + 1;
    let mut tx = db.begin().await?;
    let moved = sqlx::query("UPDATE e2ee_groups SET epoch = $3, public_state = $4, group_info = $5, last_epoch_at = $6, request_kind = NULL, request_device = NULL, request_at = NULL WHERE id = $1 AND epoch = $2 AND state = 'live'")
        .bind(&gid)
        .bind(req.epoch)
        .bind(new_epoch)
        .bind(&blob)
        .bind(&group_info)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if moved != 1 {
        drop(tx);
        let row = group_row(db, &gid).await?.ok_or_else(not_found)?;
        let mut conn = db.acquire().await?;
        let after = crate::e2ee::log::last_id(&mut conn, &gid).await?;
        return Err(match row.state.as_str() {
            "live" => Refused::Stale {
                epoch: row.epoch,
                after,
            },
            _ => ApiError::conflict(StatusCode::CONFLICT, CLOSED).into(),
        });
    }
    if resync {
        RESYNCS
            .take(
                &state,
                &format!("{}\n{gid}", device.id),
                per_day(state.limits.e2ee_resyncs_per_day),
                1.0,
            )
            .await
            .map_err(|wait| ApiError::rate(TOO_MANY, Some(wait.as_secs().max(1))))?;
    }
    let id = crate::e2ee::log::append(
        &mut tx, &gid, req.epoch, "external", &device.id, None, &commit, now,
    )
    .await?;
    sync_leaves(&mut tx, &gid, &leaves, &merged, new_epoch).await?;
    sqlx::query(
        "UPDATE e2ee_leaves SET last_commit_at = $3 WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&device.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1 AND device_id = $2 AND op = 'add'")
        .bind(&gid)
        .bind(&device.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE e2ee_pending SET proposal_ref = NULL, kp_ref = NULL, epoch = NULL WHERE group_id = $1 AND epoch = $2")
        .bind(&gid)
        .bind(req.epoch)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Views::shared().wrote(db, &gid, new_epoch, blob);
    announce(&state, &gid, id, req.epoch, "external", &commit).await;
    super::groups::after_epoch(&state, &gid).await;
    Ok(Json(ExternalOut {
        epoch: new_epoch,
        id,
        leaf,
    }))
}

static RESYNC_FETCHES: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_resync_fetches", 100_000));

/// For a `?resync=1` GroupInfo fetch of `gid` by `device`: whether it is within the device's
/// resync fetches of the day (then it costs no tree fetch), and whether it got a hold.
pub(crate) async fn resync_fetch(state: &AppState, device: &str, gid: &str) -> (bool, bool) {
    let within = RESYNC_FETCHES
        .take(
            state,
            &format!("{device}\n{gid}"),
            per_day(state.limits.e2ee_resyncs_per_day.saturating_mul(2)),
            1.0,
        )
        .await
        .is_ok();
    let hold = std::time::Duration::from_secs(u64::from(state.limits.e2ee_resync_hold_secs));
    let held = within
        && crate::e2ee::holds::Holds::shared().request(gid, tokio::time::Instant::now(), hold);
    (within, held)
}
