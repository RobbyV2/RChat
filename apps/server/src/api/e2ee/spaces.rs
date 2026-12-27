//! Encrypted spaces of DMs: the space and the group a DM's encrypted messages go to.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::E2eeDevice;
use crate::api::access::resolve_dm;
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::e2ee::store::reserve_group;
use crate::state::AppState;

const NO_PEER_DEVICE: &str = "The other side hasn't set up encryption";
const SETTINGS_CHANGED: &str = "Settings changed. Try again.";

/// An encrypted space: a server's or a DM's.
#[derive(Serialize, ToSchema)]
pub struct Space {
    /// 32 lowercase hex characters.
    pub id: String,
    /// The DM it belongs to; `null` for a server's.
    pub dm_id: Option<i64>,
    /// Counts the times the space was turned on.
    pub generation: i64,
    /// `on` or `off`.
    pub state: String,
    /// The space is a public server's.
    pub public: bool,
    /// Groups of the space hold the compliance member.
    pub compliance: bool,
}

/// A space's group, as its devices see it.
#[derive(Serialize, ToSchema)]
pub struct SpaceGroup {
    /// 32 lowercase hex characters.
    pub id: String,
    /// `creating`, `live` or `closed`.
    pub state: String,
}

/// The DM's encrypted space and its group.
#[derive(Serialize, ToSchema)]
pub struct DmGroup {
    /// The DM's encrypted space.
    pub space: Space,
    /// Its group.
    pub group: SpaceGroup,
}

/// Asking for a DM's group.
#[derive(Deserialize, ToSchema)]
pub struct DmGroupReq {
    /// Whether the app saw the compliance archive on (`e2ee_compliance` of
    /// `GET /api/v1/settings`).
    #[serde(default)]
    pub compliance_seen: bool,
}

async fn space_of(db: &crate::db::Db, dm: i64) -> sqlx::Result<Option<Space>> {
    sqlx::query("SELECT id, generation, state, public, compliance FROM e2ee_spaces WHERE dm_id = $1 ORDER BY generation DESC LIMIT 1")
        .bind(dm)
        .fetch_optional(db)
        .await?
        .map(|r| {
            Ok(Space {
                id: r.try_get(0)?,
                dm_id: Some(dm),
                generation: r.try_get(1)?,
                state: r.try_get(2)?,
                public: r.try_get::<i64, _>(3)? != 0,
                compliance: r.try_get::<i64, _>(4)? != 0,
            })
        })
        .transpose()
}

/// Get or start a DM's encryption group
///
/// The group the DM's encrypted messages go to. The first call makes the DM's encrypted space
/// and reserves its group, then asks one of the participants' devices, this one when it can,
/// to set it up (`e2ee_create_request`); later calls answer the same group. Either participant
/// may call it; the other must have registered a device (400 `The other side hasn't set up
/// encryption`). `compliance_seen` must match the `e2ee_compliance` switch (409 `Settings
/// changed. Try again.`). Answers the uniform 404 while the `e2ee` switch is off. Requires a
/// bearer token and a registered device. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/dms/{id}/e2ee_group", tag = "End-to-end encryption", operation_id = "e2ee_dm_group", params(("id" = i64, Path, description = "DM conversation id")), request_body = DmGroupReq, responses((status = 200, description = "The space and its group", body = DmGroup), (status = 400, description = "`The other side hasn't set up encryption` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such DM, one you are not in, or the `e2ee` switch is off; identical responses", body = ApiErrorBody), (status = 409, description = "`Settings changed. Try again.`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn dm_group(
    State(state): State<AppState>,
    Authed(user): Authed,
    device: E2eeDevice,
    Path(id): Path<i64>,
    Json(req): Json<DmGroupReq>,
) -> Result<Json<DmGroup>, ApiError> {
    let db = &state.db;
    let dm = resolve_dm(db, id, &user).await?;
    crate::e2ee::require_on(db).await?;
    if let Some(access) = &device.application {
        let gid = access
            .group_for(dm.id())
            .ok_or_else(crate::api::access::not_found)?;
        let space = space_of(db, dm.id())
            .await?
            .ok_or_else(crate::api::access::not_found)?;
        return Ok(Json(DmGroup {
            space,
            group: SpaceGroup {
                id: gid.to_owned(),
                state: "live".into(),
            },
        }));
    }
    let peer = dm
        .users()
        .iter()
        .find(|u| **u != user.username)
        .cloned()
        .unwrap_or_else(|| user.username.clone());
    let peer_devices: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_devices WHERE username = $1 AND kind = 'device' AND state <> 'revoked'")
        .bind(&peer)
        .fetch_one(db)
        .await?;
    if peer_devices == 0 {
        return Err(ApiError::invalid(NO_PEER_DEVICE, "id"));
    }
    let compliance = crate::api::Settings::cached(db).await.e2ee_compliance;
    if req.compliance_seen != compliance {
        return Err(ApiError::conflict(StatusCode::CONFLICT, SETTINGS_CHANGED));
    }
    let now = state.clock.unix();
    if space_of(db, dm.id()).await?.is_none() {
        crate::api::allowed(dm.writable(db).await)?.ok_or_else(crate::api::access::not_found)?;
        let mut tx = crate::db::begin_write(db).await?;
        crate::api::seal::dm_place(&mut tx, crate::db::is_sqlite(db), dm.id()).await?;
        crate::api::apps::check_dm_encryption(&mut tx, dm.id()).await?;
        let mut bytes = [0u8; 16];
        rand::rng().fill_bytes(&mut bytes);
        sqlx::query("INSERT INTO e2ee_spaces(id, dm_id, generation, state, compliance, created_by, created_at, updated_at) VALUES($1, $2, 1, 'on', $3, $4, $5, $5) ON CONFLICT(dm_id, generation) DO NOTHING")
            .bind(hex::encode(bytes))
            .bind(dm.id())
            .bind(i64::from(compliance))
            .bind(&user.username)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    let space = space_of(db, dm.id())
        .await?
        .ok_or_else(|| ApiError::internal("a DM space is missing"))?;
    let existing = || async {
        sqlx::query_as::<_, (String, String)>("SELECT id, state FROM e2ee_groups WHERE space_id = $1 AND state <> 'closed' ORDER BY created_at LIMIT 1")
            .bind(&space.id)
            .fetch_optional(db)
            .await
    };
    let group = match existing().await? {
        Some(group) if crate::e2ee::store::current(db, &group.0).await? => group,
        _ => {
            let mut tx = db.begin().await?;
            sqlx::query("UPDATE e2ee_spaces SET updated_at = $2 WHERE id = $1")
                .bind(&space.id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            let taken: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM e2ee_groups WHERE space_id = $1 AND state <> 'closed'",
            )
            .bind(&space.id)
            .fetch_optional(&mut *tx)
            .await?;
            if taken.is_none() {
                reserve_group(&mut tx, &space.id, "dm", None, space.compliance, now).await?;
                sqlx::query("UPDATE e2ee_groups SET request_kind = 'create' WHERE space_id = $1 AND state = 'creating'")
                    .bind(&space.id)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            let group = existing()
                .await?
                .ok_or_else(|| ApiError::internal("a DM group is missing"))?;
            crate::e2ee::committer::request(&state, &group.0, None, Some(&device.id)).await?;
            group
        }
    };
    Ok(Json(DmGroup {
        space,
        group: SpaceGroup {
            id: group.0,
            state: group.1,
        },
    }))
}
