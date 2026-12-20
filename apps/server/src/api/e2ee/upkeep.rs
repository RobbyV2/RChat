//! Keeping groups healthy: self-updates, leaving and rejoining, problem reports, the member list
//! and the hidden admin's problem counts.

use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::E2eeDevice;
use crate::api::access::not_found;
use crate::api::admin::SiteAdmin;
use crate::api::{ApiError, ApiErrorBody, Authed, NEXT_CURSOR, OkResp, ok};
use crate::db::Db;
use crate::e2ee::driver::{Change, changed};
use crate::e2ee::store::{GroupRow, group_row};
use crate::limits::bucket::Policy;
use crate::limits::shared::Rate;
use crate::state::AppState;

const PAGE: i64 = 50;
const DAY: f64 = 86_400.0;
/// Days between the scheduled self-updates of a device in a small group.
pub const ROTATE_DAYS: f64 = 7.0;
/// Most characters of a problem's detail.
pub const DETAIL_MAX: usize = 500;
const TRY_AGAIN: &str = "Try again";
const TOO_MANY_UPDATES: &str = "Too many key updates. Try again later.";
const TOO_MANY_PROBLEMS: &str = "Too many reports. Try again tomorrow.";
const NOT_LEFT: &str = "This device didn't leave the group";
const PROBLEM_KINDS: [&str; 4] = ["binding", "policy", "decrypt", "late"];

static SLOTS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_self_updates", 100_000));
static GROUP_SLOTS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_group_rotations", 100_000));
static PROBLEMS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_problems", 100_000));

fn tokens(burst: f64, per_day: f64) -> Policy {
    Policy::Tokens {
        burst,
        per_sec: per_day / DAY,
    }
}

fn too_many(text: &str) -> impl Fn(std::time::Duration) -> ApiError + '_ {
    move |wait| ApiError::rate(text, Some(wait.as_secs().max(1)))
}

/// The group, when `device` holds a leaf in it.
async fn leaf_group(db: &Db, gid: &str, device: &str) -> Result<(GroupRow, i64), ApiError> {
    let group = group_row(db, gid).await?.ok_or_else(not_found)?;
    let leaf: Option<i64> =
        sqlx::query_scalar("SELECT leaf FROM e2ee_leaves WHERE group_id = $1 AND device_id = $2")
            .bind(gid)
            .bind(device)
            .fetch_optional(db)
            .await?;
    Ok((group, leaf.ok_or_else(not_found)?))
}

/// A self-update slot.
#[derive(Serialize, ToSchema)]
pub struct Slot {
    /// The epoch to commit at.
    pub epoch: i64,
    /// The last handshake id the commit may build on.
    pub after: i64,
    /// Due housekeeping removals to commit with the update, by reference.
    pub refs: Vec<String>,
}

/// Ask to renew this device's keys in a group
///
/// Opens a slot for this device's self-update commit, with the due housekeeping removals it
/// carries along. 409 `Try again` while another commit is asked for. In groups of at most
/// `E2EE_SMALL_GROUP_LEAVES` (50) devices a device gets one every 7 days plus
/// `E2EE_ROTATIONS_PER_DAY` (1) more a day; in larger ones each account gets
/// `E2EE_ROTATIONS_PER_DAY` a day and the group `E2EE_GROUP_ROTATIONS_PER_DAY` (10) a day from
/// everyone. Past them: 429 `Too many key updates. Try again later.`. Requires a bearer token and
/// a device with a leaf in the group. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/self_update", tag = "End-to-end encryption", operation_id = "e2ee_self_update", params(("gid" = String, Path, description = "Group id")), responses((status = 200, description = "The slot", body = Slot), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or none this device holds a leaf in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Try again`", body = ApiErrorBody), (status = 429, description = "`Too many key updates. Try again later.` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn self_update(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
) -> Result<Json<Slot>, ApiError> {
    let db = &state.db;
    let (group, _) = leaf_group(db, &gid, &device.id).await?;
    if group.state != "live" || group.request_device.is_some() {
        return Err(ApiError::conflict(StatusCode::CONFLICT, TRY_AGAIN));
    }
    let limits = &state.limits;
    let rotations = f64::from(limits.e2ee_rotations_per_day);
    match group.leaves <= i64::from(limits.e2ee_small_group_leaves) {
        true => SLOTS
            .take(
                &state,
                &format!("{}\n{gid}", device.id),
                tokens(rotations + 1.0, rotations + 1.0 / ROTATE_DAYS),
                1.0,
            )
            .await
            .map_err(too_many(TOO_MANY_UPDATES))?,
        false => {
            SLOTS
                .take(
                    &state,
                    &format!("{}\n{gid}", device.username),
                    tokens(rotations, rotations),
                    1.0,
                )
                .await
                .map_err(too_many(TOO_MANY_UPDATES))?;
            let group_rate = f64::from(limits.e2ee_group_rotations_per_day);
            GROUP_SLOTS
                .take(&state, &gid, tokens(group_rate, group_rate), 1.0)
                .await
                .map_err(too_many(TOO_MANY_UPDATES))?;
        }
    }
    let now = state.clock.unix();
    let opened = sqlx::query("UPDATE e2ee_groups SET request_kind = 'commit', request_device = $2, request_at = $3 WHERE id = $1 AND state = 'live' AND request_device IS NULL AND epoch = $4")
        .bind(&gid)
        .bind(&device.id)
        .bind(now)
        .bind(group.epoch)
        .execute(db)
        .await?
        .rows_affected();
    if opened != 1 {
        return Err(ApiError::conflict(StatusCode::CONFLICT, TRY_AGAIN));
    }
    let refs: Vec<String> = if device.application.is_some() {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT proposal_ref FROM e2ee_pending WHERE group_id = $1 AND epoch = $2 AND op = 'remove' AND urgent = 0 AND proposal_ref IS NOT NULL ORDER BY created_at, device_id")
            .bind(&gid)
            .bind(group.epoch)
            .fetch_all(db)
            .await?
    };
    let mut conn = db.acquire().await?;
    let after = crate::e2ee::log::last_id(&mut conn, &gid).await?;
    Ok(Json(Slot {
        epoch: group.epoch,
        after,
        refs,
    }))
}

/// Leave a group
///
/// Takes this device out of the group: the group drops its leaf with its next housekeeping
/// commit, and doesn't add it back until it rejoins. Never paced. Requires a bearer token and a
/// device with a leaf in the group. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/leave", tag = "End-to-end encryption", operation_id = "e2ee_leave", params(("gid" = String, Path, description = "Group id")), responses((status = 200, description = "Left", body = OkResp), (status = 400, description = "`Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or none this device holds a leaf in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn leave(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    leaf_group(&state.db, &gid, &device.id).await?;
    sqlx::query("INSERT INTO e2ee_left(group_id, device_id, left_at) VALUES($1, $2, $3) ON CONFLICT(group_id, device_id) DO NOTHING")
        .bind(&gid)
        .bind(&device.id)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await?;
    changed(&state, Change::Group { gid: &gid }).await?;
    Ok(ok())
}

/// Rejoin a group
///
/// Undoes a leave: the group adds this device again. At most `E2EE_DEVICE_CHANGES_PER_DAY` (10)
/// a day per account by default, shared with device registrations. Requires a bearer token and
/// a device that left the group. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/rejoin", tag = "End-to-end encryption", operation_id = "e2ee_rejoin", params(("gid" = String, Path, description = "Group id")), responses((status = 200, description = "Rejoining", body = OkResp), (status = 400, description = "`This device didn't leave the group` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "`Too many device changes today. Try again tomorrow.` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn rejoin(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    group_row(&state.db, &gid).await?.ok_or_else(not_found)?;
    let left = sqlx::query("SELECT 1 FROM e2ee_left WHERE group_id = $1 AND device_id = $2")
        .bind(&gid)
        .bind(&device.id)
        .fetch_optional(&state.db)
        .await?;
    if left.is_none() {
        return Err(ApiError::invalid(NOT_LEFT, "gid"));
    }
    super::devices::pace_change(&state, &device.username).await?;
    sqlx::query("DELETE FROM e2ee_left WHERE group_id = $1 AND device_id = $2")
        .bind(&gid)
        .bind(&device.id)
        .execute(&state.db)
        .await?;
    changed(&state, Change::Group { gid: &gid }).await?;
    Ok(ok())
}

/// A problem a device hit in a group.
#[derive(Deserialize, ToSchema)]
pub struct ProblemReq {
    /// `binding`, `policy`, `decrypt` or `late`.
    pub kind: String,
    /// The epoch it happened at.
    pub epoch: i64,
    /// What happened, at most 500 characters.
    #[serde(default)]
    pub detail: String,
}

/// Report a problem with a group
///
/// Counts a problem for the site's administrators; nothing else changes. At most
/// `E2EE_PROBLEMS_PER_DAY` (10) a day per device by default. Requires a bearer token and a
/// device with a part in the group. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/e2ee/groups/{gid}/problem", tag = "End-to-end encryption", operation_id = "e2ee_problem", params(("gid" = String, Path, description = "Group id")), request_body = ProblemReq, responses((status = 200, description = "Counted", body = OkResp), (status = 400, description = "An unknown kind, a detail over 500 characters, or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or one this device has no part in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "`Too many reports. Try again tomorrow.` (with `Retry-After`), or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn problem(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Json(req): Json<ProblemReq>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let group = group_row(db, &gid).await?.ok_or_else(not_found)?;
    if !super::groups::in_group(db, &group, &device.id).await?.0 {
        return Err(not_found());
    }
    if !PROBLEM_KINDS.contains(&req.kind.as_str()) {
        return Err(ApiError::invalid(
            "kind must be binding, policy, decrypt or late",
            "kind",
        ));
    }
    if req.detail.chars().count() > DETAIL_MAX {
        return Err(ApiError::invalid(
            format!("A detail is at most {DETAIL_MAX} characters"),
            "detail",
        ));
    }
    let n = f64::from(state.limits.e2ee_problems_per_day);
    PROBLEMS
        .take(&state, &device.id, tokens(n, n), 1.0)
        .await
        .map_err(too_many(TOO_MANY_PROBLEMS))?;
    super::groups::note_problem(db, &gid, &req.kind, state.clock.unix()).await?;
    Ok(ok())
}

/// One device in a group.
#[derive(Serialize, ToSchema)]
pub struct GroupMember {
    /// Its leaf.
    pub leaf: i64,
    /// Its account; `-` for the compliance member.
    pub username: String,
    /// Device id.
    pub device_id: String,
    /// `device` or `compliance`.
    pub kind: String,
}

/// A page of a group's devices.
#[derive(Serialize, ToSchema)]
pub struct GroupMembers {
    /// The devices, by leaf, guests left out.
    pub members: Vec<GroupMember>,
    /// How many guest devices the group holds.
    pub guests: i64,
}

/// Where a page of members starts.
#[derive(Deserialize, IntoParams)]
pub struct MembersQuery {
    /// `X-Next-Cursor` of the page before.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// List a group's devices
///
/// The devices of the group by leaf, 50 a page with `X-Next-Cursor`, without guests, which only
/// count in `guests`. Requires a bearer token and a device with a leaf in the group. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/groups/{gid}/members", tag = "End-to-end encryption", operation_id = "e2ee_members", params(("gid" = String, Path, description = "Group id"), MembersQuery), responses((status = 200, description = "The page", body = GroupMembers), (status = 400, description = "`Invalid cursor` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such group, or none this device holds a leaf in; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn members(
    State(state): State<AppState>,
    device: E2eeDevice,
    Path(gid): Path<String>,
    Query(q): Query<MembersQuery>,
) -> Result<Response, ApiError> {
    let db = &state.db;
    let (group, _) = leaf_group(db, &gid, &device.id).await?;
    let after = match &q.cursor {
        Some(raw) => crate::api::cursor_int(raw)?,
        None => -1,
    };
    let rows = sqlx::query("SELECT leaf, username, device_id, kind FROM e2ee_leaves WHERE group_id = $1 AND kind <> 'guest' AND leaf > $2 ORDER BY leaf LIMIT $3")
        .bind(&gid)
        .bind(after)
        .bind(PAGE + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > PAGE;
    let members = rows
        .iter()
        .take(PAGE as usize)
        .map(|r| -> sqlx::Result<GroupMember> {
            Ok(GroupMember {
                leaf: r.try_get(0)?,
                username: r.try_get(1)?,
                device_id: r.try_get(2)?,
                kind: r.try_get(3)?,
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    let next = match (more, members.last()) {
        (true, Some(last)) => Some(last.leaf.to_string()),
        (_, _) => None,
    };
    let mut res = Json(GroupMembers {
        members,
        guests: group.guests,
    })
    .into_response();
    if let Some(cursor) = next
        && let Ok(value) = HeaderValue::from_str(&cursor)
    {
        res.headers_mut().insert(NEXT_CURSOR, value);
    }
    Ok(res)
}

/// Problems counted for one group.
#[derive(Serialize, ToSchema)]
pub struct ProblemCount {
    /// The group.
    pub group_id: String,
    /// `binding`, `policy`, `decrypt` or `late`.
    pub kind: String,
    /// How many were reported.
    pub count: i64,
    /// Unix seconds of the last one.
    pub last_at: i64,
}

/// Where a page of problem counts starts.
#[derive(Deserialize, IntoParams)]
pub struct ProblemsQuery {
    /// How many counts to skip.
    #[serde(default)]
    pub offset: Option<i64>,
}

/// List encryption problems
///
/// The problems devices reported, by group and kind, most first, 50 a page: counts only, no
/// names. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/e2ee/problems", tag = "Admin", operation_id = "admin_e2ee_problems", params(ProblemsQuery), responses((status = 200, description = "The page", body = Vec<ProblemCount>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn admin_problems(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ProblemsQuery>,
) -> Result<Json<Vec<ProblemCount>>, ApiError> {
    SiteAdmin::of(user)?;
    let rows = sqlx::query("SELECT group_id, kind, count, last_at FROM e2ee_problems ORDER BY count DESC, last_at DESC, group_id, kind LIMIT $1 OFFSET $2")
        .bind(PAGE)
        .bind(q.offset.unwrap_or(0).clamp(0, crate::api::OFFSET_MAX))
        .fetch_all(&state.db)
        .await?;
    Ok(Json(
        rows.iter()
            .map(|r| -> sqlx::Result<ProblemCount> {
                Ok(ProblemCount {
                    group_id: r.try_get(0)?,
                    kind: r.try_get(1)?,
                    count: r.try_get(2)?,
                    last_at: r.try_get(3)?,
                })
            })
            .collect::<sqlx::Result<Vec<_>>>()?,
    ))
}
