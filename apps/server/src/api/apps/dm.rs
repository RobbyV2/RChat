//! A DM app belongs to its conversation. Both participants can manage it,
//! but neither receives a server role or any extra record permissions.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rchat_access_policy::Switch;
use serde::Deserialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::{Actor, App, InstallWorkspace, Tx, WorkspaceList, by_id, encode};
use crate::{
    api::{
        ApiError, Authed, OkResp, Settings, SettingsExt,
        access::{DmAccess, not_found, resolve_dm},
        access_profiles, friends, ok, seal,
    },
    db::{self, User},
    state::AppState,
};

#[cfg(test)]
mod tests;

const MAX_APPS: u32 = 5;

async fn participant(state: &AppState, user: &User, dm: i64) -> Result<DmAccess, ApiError> {
    if user.uid <= 0 || user.principal.grant().is_some() {
        return Err(not_found());
    }
    resolve_dm(&state.db, dm, &user.plain()).await
}

/// Take the participant locks in the same order as blocks. Recheck the
/// exact pair and the caller's account id after acquiring the DM row lock
/// shared by installs, app operations and both forms of encryption.
async fn lock_participant(
    state: &AppState,
    user: &User,
    access: &DmAccess,
) -> Result<(Tx, seal::Floors), ApiError> {
    let [a, b] = access.users() else {
        return Err(not_found());
    };
    let db = &state.db;
    let mut tx = db::begin_write(db).await?;
    friends::lock_users(&mut tx, db, &[a, b]).await?;
    let storage = seal::dm_place(&mut tx, db::is_sqlite(db), access.id()).await?;
    sqlx::query(
        "SELECT 1 FROM dms d
         JOIN users me ON me.username IN (d.user_a,d.user_b)
         WHERE d.id=$1 AND d.user_a=$2 AND d.user_b=$3
           AND me.username=$4 AND me.uid=$5 AND me.suspended_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM users u WHERE u.username IN (d.user_a,d.user_b)
                           AND u.password_hash='!purging')",
    )
    .bind(access.id())
    .bind(a)
    .bind(b)
    .bind(&user.username)
    .bind(user.uid)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    Ok((tx, storage))
}

/// Recheck privacy in both directions without leaving the transaction.
async fn still_writable(tx: &mut Tx, user: &User, peer: &str) -> Result<(), ApiError> {
    let pair = sqlx::query(
        "SELECT 1 FROM users peer
         WHERE peer.username=$1 AND peer.uid>0 AND peer.suspended_at IS NULL
           AND (peer.username=$2 OR NOT EXISTS (
             SELECT 1 FROM privacy p WHERE p.username IN ($2,peer.username)
             AND p.dms='friends' AND NOT EXISTS (
               SELECT 1 FROM friends f WHERE f.username=p.username
               AND f.friend=CASE WHEN p.username=$2 THEN peer.username ELSE $2 END
             )
           ))",
    )
    .bind(peer)
    .bind(&user.username)
    .fetch_optional(&mut **tx)
    .await?;
    if pair.is_none() || db::friends::either_blocked(tx, &user.username, peer).await? {
        return Err(not_found());
    }
    if user.username != peer {
        for name in [user.username.as_str(), peer] {
            if !access_profiles::enabled_in(tx, name, Switch::DmWrites, true).await? {
                return Err(not_found());
            }
        }
    }
    Ok(())
}

/// Use the ordinary DM write gate even on reads. A block or policy change
/// closes access to every app path, including lookups by installation id.
pub(super) async fn member(
    state: &AppState,
    user: &User,
    dm: i64,
) -> Result<(Tx, Actor), ApiError> {
    let db = &state.db;
    let access = participant(state, user, dm).await?;
    let write = crate::api::allowed(access.writable(db).await)?.ok_or_else(not_found)?;
    let settings = Settings::cached(db).await;
    write
        .switches(&settings)
        .on::<rchat_settings::features::WorkspaceApps>()?;
    let peer = write
        .users()
        .iter()
        .find(|name| **name != user.username)
        .unwrap_or(&user.username);
    let pepper = db::pepper(db).await?;
    let (mut tx, storage) = lock_participant(state, user, &access).await?;
    still_writable(&mut tx, user, peer).await?;
    if storage.floor().is_some()
        || db::ring(db).required()
        || sqlx::query("SELECT 1 FROM e2ee_spaces WHERE dm_id=$1 AND state='on' LIMIT 1")
            .bind(dm)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
    {
        return Err(ApiError::off_server(
            StatusCode::FORBIDDEN,
            "Apps aren't available in encrypted DMs yet.",
            "apps_encrypted",
        ));
    }
    Ok((
        tx,
        Actor {
            name: user.username.clone(),
            manager: true,
            owner: false,
            now: state.clock.unix_ms(),
            pepper,
            ..Default::default()
        },
    ))
}

/// Apply the same DM-specific restrictions on installation and upgrade.
pub(super) fn allowed(def: &Value) -> Result<(), ApiError> {
    for key in [
        "roles",
        "grants",
        "actions",
        "privileges",
        "links",
        "timers",
        "schedules",
        "notifications",
        "webhooks",
    ] {
        if def
            .get(key)
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
            return Err(ApiError::invalid(
                "DM apps cannot use roles, grants, actions, sharing or notifications.",
                key,
            ));
        }
    }
    Ok(())
}

/// List apps in a direct message.
///
/// Both participants can manage the apps. Listing does not open an app.
#[utoipa::path(get, path="/api/v1/dms/{dm}/apps", tag="Apps", operation_id="dm_apps",
    params(("dm"=i64,Path,description="DM conversation id")),
    responses(
        (status=200,description="Apps in this conversation",body=WorkspaceList),
        (status=401,description="Sign in first",body=crate::api::ApiErrorBody),
        (status=403,description="Apps are unavailable in an encrypted DM",body=crate::api::ApiErrorBody),
        (status=404,description="Unknown or unavailable conversation",body=crate::api::ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn dm_apps(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(dm): Path<i64>,
) -> Result<Json<WorkspaceList>, ApiError> {
    let (mut tx, actor) = member(&state, &user, dm).await?;
    let rows = sqlx::query(
        "SELECT id,server,dm,definition,revision,state,previous_until,engine,store FROM installed_apps
         WHERE dm=$1 AND server IS NULL AND state<>'removed' ORDER BY id",
    )
    .bind(dm)
    .fetch_all(&mut *tx)
    .await?;
    let apps = rows
        .iter()
        .map(|row| {
            super::placement::require_row(&state, row)?;
            App::from_row(row, &actor)
        })
        .collect::<Result<_, _>>()?;
    tx.commit().await?;
    Ok(Json(WorkspaceList {
        apps,
        can_manage: actor.manager,
    }))
}

/// Install an app in a direct message.
///
/// Either participant can install an app. The other person's account is
/// never used to grant access, subscribe to events or post a message.
#[utoipa::path(post, path="/api/v1/dms/{dm}/apps", tag="Apps", operation_id="install_dm_app",
    params(("dm"=i64,Path,description="DM conversation id")), request_body=InstallWorkspace,
    responses(
        (status=200,description="Installed app",body=App),
        (status=400,description="Invalid or unsupported definition",body=crate::api::ApiErrorBody),
        (status=401,description="Sign in first",body=crate::api::ApiErrorBody),
        (status=403,description="Apps are unavailable in an encrypted DM",body=crate::api::ApiErrorBody),
        (status=404,description="Unknown or unavailable conversation",body=crate::api::ApiErrorBody),
        (status=409,description="Duplicate app id or five apps already installed",body=crate::api::ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn install_dm_app(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(dm): Path<i64>,
    Json(input): Json<InstallWorkspace>,
) -> Result<Json<App>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, actor) = member(&state, &user, dm).await?;
    allowed(&input.definition)?;
    let data = encode(&input.definition, &settings)?;
    let key = input.definition["id"]
        .as_str()
        .ok_or_else(|| ApiError::invalid("Missing app id.", "id"))?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM installed_apps WHERE dm=$1")
        .bind(dm)
        .fetch_one(&mut *tx)
        .await?;
    if count >= i64::from(MAX_APPS) {
        return Err(ApiError::account_limit(
            StatusCode::CONFLICT,
            "This DM already has five apps.",
            "apps_per_dm",
            MAX_APPS,
        ));
    }
    let route = super::placement::allocate(&state, &mut tx, None).await?;
    super::placement::eligible(&state, &route.engine, &input.definition)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO installed_apps(dm,app_key,definition,created_at,engine,store)
         VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(dm,app_key) DO NOTHING RETURNING id",
    )
    .bind(dm)
    .bind(key)
    .bind(data)
    .bind(actor.now)
    .bind(&route.engine)
    .bind(route.store.as_deref())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::conflict(StatusCode::CONFLICT, "An app here already uses that id."))?;
    super::placement::bind(&state, &mut tx, id, &route.engine).await?;
    // Installing opens the app only for this account. The peer must opt in
    // through the ordinary open route before any record or signal access.
    sqlx::query("INSERT INTO app_opened(app,uid,opened_at) VALUES($1,$2,$3)")
        .bind(id)
        .bind(user.uid)
        .bind(actor.now)
        .execute(&mut *tx)
        .await?;
    let app = by_id(&mut tx, id, "", Some(dm), &actor).await?;
    tx.commit().await?;
    Ok(Json(app))
}

/// Confirmation for permanent removal of every app in a conversation.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ClearDmApps {
    /// Must be true. All app records and documents will be deleted.
    confirm: bool,
}

/// Permanently remove all apps from a direct message.
///
/// An active participant can do this even when a block, encryption or a site
/// setting prevents opening the apps. The response reveals no app data or count.
#[utoipa::path(delete, path="/api/v1/dms/{dm}/apps", tag="Apps", operation_id="clear_dm_apps",
    params(("dm"=i64,Path,description="DM conversation id")), request_body=ClearDmApps,
    responses(
        (status=200,description="The conversation has no apps",body=OkResp),
        (status=400,description="Confirmation required",body=crate::api::ApiErrorBody),
        (status=401,description="Sign in first",body=crate::api::ApiErrorBody),
        (status=404,description="Unknown or unavailable conversation",body=crate::api::ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn clear_dm_apps(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(dm): Path<i64>,
    Json(input): Json<ClearDmApps>,
) -> Result<Json<OkResp>, ApiError> {
    let access = participant(&state, &user, dm).await?;
    let (mut tx, _) = lock_participant(&state, &user, &access).await?;
    if !input.confirm {
        return Err(ApiError::invalid(
            "Confirm permanent removal of all apps in this DM.",
            "confirm",
        ));
    }
    super::placement::require_dm(&state, &mut tx, dm).await?;
    sqlx::query("DELETE FROM installed_apps WHERE dm=$1 AND server IS NULL")
        .bind(dm)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}
