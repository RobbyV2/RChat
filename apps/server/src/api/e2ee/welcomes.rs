//! Welcomes waiting for a device, the trees they join with, and the GroupInfo for joining by
//! commit.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::E2eeDevice;
use crate::api::access::not_found;
use crate::api::{ApiError, ApiErrorBody, OkResp, Paged, ok};
use crate::e2ee::store::group_row;
use crate::e2ee::trees;
use crate::limits::bucket::Policy;
use crate::limits::shared::Rate;
use crate::state::AppState;

const PAGE: i64 = 50;
/// The most first tree fetches one copy remembers.
const FIRSTS_MAX: usize = 100_000;
const TOO_OFTEN: &str = "Too many attempts. Try again later";
const TREE_GONE: &str = "This tree is no longer kept. Join again.";

static FETCHES: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_tree_fetches", 100_000));
static FIRSTS: LazyLock<Mutex<HashSet<(String, String, i64)>>> = LazyLock::new(Default::default);

/// Counts a fetch of a tree or GroupInfo of `gid` by `device` past its free ones.
async fn paced(state: &AppState, device: &str, gid: &str) -> Result<(), ApiError> {
    let n = state.limits.e2ee_tree_fetches_per_hour;
    let policy = Policy::Tokens {
        burst: f64::from(n),
        per_sec: f64::from(n) / 3_600.0,
    };
    FETCHES
        .take(state, &format!("{device}\n{gid}"), policy, 1.0)
        .await
        .map_err(|wait| ApiError::rate(TOO_OFTEN, Some(wait.as_secs().max(1))))
}

/// A Welcome waiting for this device.
#[derive(Serialize, ToSchema)]
pub struct Welcome {
    /// Increasing over time.
    pub id: i64,
    /// The group it invites the device to.
    pub group_id: String,
    /// The epoch the device joins at.
    pub epoch: i64,
    /// The Welcome message for this device alone, base64url without padding.
    pub data: String,
}

/// Where a page of Welcomes starts.
#[derive(Deserialize, IntoParams)]
pub struct WelcomesQuery {
    /// The last Welcome id read.
    #[serde(default)]
    pub after: i64,
}

/// List the Welcomes waiting for this device
///
/// The Welcomes the server keeps for this session's device, oldest first, 50 a page with
/// `X-Next-Cursor`. A device joins each with the tree of its epoch, then deletes it. They are
/// kept for `E2EE_KEY_RETENTION_DAYS`. Requires a bearer token and a registered device. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/welcomes", tag = "End-to-end encryption", operation_id = "e2ee_welcomes", params(WelcomesQuery), responses((status = 200, description = "The page", body = Vec<Welcome>), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_welcomes(
    State(state): State<AppState>,
    device: E2eeDevice,
    Query(q): Query<WelcomesQuery>,
) -> Result<Paged<Welcome>, ApiError> {
    let rows = sqlx::query("SELECT id, group_id, epoch, data FROM e2ee_welcomes w WHERE device_id = $1 AND id > $2
        AND ($4=0 OR EXISTS(SELECT 1 FROM e2ee_app_device_groups p JOIN e2ee_leaves l ON l.device_id=p.device_id AND l.group_id=p.group_id
            WHERE p.device_id=w.device_id AND p.group_id=w.group_id AND p.state='listed' AND l.added_epoch=w.epoch
            AND NOT EXISTS (SELECT 1 FROM e2ee_left gone WHERE gone.device_id=p.device_id AND gone.group_id=p.group_id)))
        ORDER BY id LIMIT $3")
        .bind(&device.id)
        .bind(q.after)
        .bind(PAGE + 1)
        .bind(i64::from(device.application.is_some()))
        .fetch_all(&state.db)
        .await?;
    let more = rows.len() as i64 > PAGE;
    let page = rows
        .iter()
        .take(PAGE as usize)
        .map(|r| -> sqlx::Result<Welcome> {
            Ok(Welcome {
                id: r.try_get(0)?,
                group_id: r.try_get(1)?,
                epoch: r.try_get(2)?,
                data: URL_SAFE_NO_PAD.encode(r.try_get::<Vec<u8>, _>(3)?),
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    let next = match (more, page.last()) {
        (true, Some(last)) => Some(last.id.to_string()),
        (_, _) => None,
    };
    Ok(Paged(page, next))
}

/// Delete a Welcome
///
/// The device joined with it, or gave up on it. Only this session's device deletes its own.
/// Requires a bearer token and a registered device. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/e2ee/welcomes/{id}", tag = "End-to-end encryption", operation_id = "e2ee_delete_welcome", params(("id" = i64, Path, description = "Welcome id")), responses((status = 200, description = "Deleted", body = OkResp), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such Welcome for this device. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_welcome(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let gid: Option<String> = sqlx::query_scalar(
        "DELETE FROM e2ee_welcomes WHERE id = $1 AND device_id = $2 RETURNING group_id",
    )
    .bind(id)
    .bind(&device.id)
    .fetch_optional(&state.db)
    .await?;
    let gid = gid.ok_or_else(not_found)?;
    let budget = i64::from(state.limits.e2ee_tree_store_mib) * 1024 * 1024;
    trees::prune(&state.db, &gid, budget).await?;
    Ok(ok())
}

/// Which tree.
#[derive(Deserialize, IntoParams)]
pub struct TreeQuery {
    /// The epoch of a Welcome waiting for this device.
    pub epoch: i64,
}

/// Get the tree a Welcome joins with
///
/// The group's ratchet tree at `epoch` (`application/octet-stream`), for a device with a
/// Welcome to that epoch waiting. The first fetch for each Welcome is free; later ones count
/// against `E2EE_TREE_FETCHES_PER_HOUR` (3) per device and group by default. 410 when the tree
/// is no longer kept: the device joins by commit instead. Requires a bearer token and a
/// registered device. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}/tree", tag = "End-to-end encryption", operation_id = "e2ee_tree", params(("gid" = String, Path, description = "Group id"), TreeQuery), responses((status = 200, description = "The tree's TLS bytes", content_type = "application/octet-stream", body = Vec<u8>), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no Welcome for this device at that epoch. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 410, description = "`This tree is no longer kept. Join again.`", body = ApiErrorBody), (status = 429, description = "`Too many attempts. Try again later` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn tree(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Query(q): Query<TreeQuery>,
) -> Result<Response, ApiError> {
    let welcome: Option<i64> = sqlx::query_scalar(
        "SELECT MIN(id) FROM e2ee_welcomes WHERE device_id = $1 AND group_id = $2 AND epoch = $3",
    )
    .bind(&device.id)
    .bind(&gid)
    .bind(q.epoch)
    .fetch_one(&state.db)
    .await?;
    let welcome = welcome.ok_or_else(not_found)?;
    let first = FIRSTS.lock().is_ok_and(|mut seen| {
        if seen.len() >= FIRSTS_MAX {
            seen.clear();
        }
        seen.insert((crate::db::pool_key(&state.db), device.id.clone(), welcome))
    });
    if !first {
        paced(&state, &device.id, &gid).await?;
    }
    let tree = trees::tree_at(&state.db, &gid, q.epoch, state.clock.unix())
        .await?
        .ok_or_else(|| ApiError::app(StatusCode::GONE, TREE_GONE))?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], tree).into_response())
}

/// What a device joins a group by commit with.
#[derive(Serialize, ToSchema)]
pub struct GroupInfoOut {
    /// The group's epoch.
    pub epoch: i64,
    /// The GroupInfo of that epoch, with its external key, base64url without padding.
    pub group_info: String,
    /// The group's ratchet tree, base64url without padding.
    pub tree: String,
}

/// Whether a GroupInfo fetch is for a resync.
#[derive(Deserialize, IntoParams)]
pub struct GroupInfoQuery {
    /// `1` when the device is about to rejoin by commit.
    #[serde(default)]
    pub resync: Option<u8>,
}

/// Get what joining a group by commit needs
///
/// The group's current GroupInfo and tree, for a device that holds a leaf in it or waits to be
/// added; anyone else gets the same 404 as a missing group. Fetches count against
/// `E2EE_TREE_FETCHES_PER_HOUR` (3) per device and group by default. With `resync=1`, up to
/// twice `E2EE_RESYNCS_PER_DAY` fetches a day per device and group cost no tree fetch, and
/// each may hold new Adds and housekeeping removals of the group for `E2EE_RESYNC_HOLD_SECS`
/// (10) so the rejoin isn't lost to a race; a group is held at most half the time, and never
/// against a security removal. Requires a bearer token and a registered device. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}/group_info", tag = "End-to-end encryption", operation_id = "e2ee_group_info", params(("gid" = String, Path, description = "Group id"), GroupInfoQuery), responses((status = 200, description = "The GroupInfo and tree", body = GroupInfoOut), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "`Too many attempts. Try again later` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn group_info(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Query(q): Query<GroupInfoQuery>,
) -> Result<Json<GroupInfoOut>, ApiError> {
    let db = &state.db;
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    if group.state != "live" || !super::groups::in_group(db, &group, &device.id).await?.0 {
        return Err(not_found());
    }
    let free = match q.resync {
        Some(1) => {
            super::external::resync_fetch(&state, &device.id, &gid)
                .await
                .0
        }
        Some(_) | None => false,
    };
    if !free {
        paced(&state, &device.id, &gid).await?;
    }
    let (epoch, view) = crate::e2ee::store::Views::shared().load(db, &gid).await?;
    let info: Vec<u8> = sqlx::query_scalar("SELECT group_info FROM e2ee_groups WHERE id = $1")
        .bind(&gid)
        .fetch_one(db)
        .await?;
    let tree = view
        .tree()
        .map_err(|_| ApiError::internal("a group tree cannot be read"))?;
    Ok(Json(GroupInfoOut {
        epoch,
        group_info: URL_SAFE_NO_PAD.encode(info),
        tree: URL_SAFE_NO_PAD.encode(tree),
    }))
}

/// Deletes Welcomes kept past the retention, then the trees of groups no Welcome waits for.
pub async fn sweep(db: &crate::db::Db, cutoff: i64) -> sqlx::Result<u64> {
    let welcomes = crate::db::delete_batched(
        db,
        "DELETE FROM e2ee_welcomes WHERE id IN (SELECT id FROM e2ee_welcomes WHERE created_at < $1 ORDER BY id LIMIT $2)",
        cutoff,
    )
    .await?;
    let trees = crate::db::delete_batched(
        db,
        "DELETE FROM e2ee_trees WHERE created_at < $1 AND group_id IN (SELECT t.group_id FROM e2ee_trees t WHERE t.created_at < $1 AND NOT EXISTS(SELECT 1 FROM e2ee_welcomes w WHERE w.group_id = t.group_id) LIMIT $2)",
        cutoff,
    )
    .await?;
    Ok(welcomes + trees)
}
