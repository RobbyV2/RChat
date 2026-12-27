//! A remote app participant is an exact, owner-approved account. It has no
//! local membership, implicit roles, installation powers, or app-link identity.
use super::{
    Actor, ApiError, App, AppState, Authed, Settings, Tx, User, by_id, log, not_found,
    open_primary, placement,
};
use crate::{
    api::{SettingsExt as _, names, seal},
    db,
    fed::app_members as transport,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rchat_fed::call::Origin;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

pub(crate) mod home;
mod leases;
mod permit;
pub(crate) mod relay;
#[cfg(test)]
mod tests;

pub(crate) use leases::drain;
use leases::{PushTarget, next_push, push_targets};
pub(super) use leases::{invalidate, subscribe};

/// An exact remote account and its explicitly granted roles in this app.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AppRemoteMember {
    /// Canonical username and host including any non-default port.
    member: String,
    /// Declared app role names. An omitted list gives no roles.
    #[serde(default)]
    roles: Vec<String>,
}

/// Owner-only view of one app and the server's remote access switch.
#[derive(Serialize, ToSchema)]
pub struct AppRemoteAccess {
    /// Whether the server owner has allowed remote participation.
    enabled: bool,
    /// Server-wide access revision to include in the next change.
    revision: i64,
    /// The installation revision whose roles were displayed.
    app_revision: i64,
    /// Accounts approved for this installation only.
    members: Vec<AppRemoteMember>,
    /// Revoked sessions still waiting for a remote acknowledgement.
    pending: i64,
}

/// Replace the approved accounts for one app or disable remote apps server-wide.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppRemoteManage {
    /// False clears remote access for all apps in this server.
    enabled: bool,
    /// Server access revision returned by the last read.
    revision: i64,
    /// Installation revision returned by the last read.
    app_revision: i64,
    /// Complete replacement list. Must be empty when disabling.
    members: Vec<AppRemoteMember>,
}

fn enabled(settings: &Settings) -> bool {
    settings.workspace_apps && settings.fed && settings.apps_remote
}

async fn owner(state: &AppState, user: &User, app: i64) -> Result<(Tx, App, Actor), ApiError> {
    if user.principal.grant().is_some()
        || user.uid <= 0
        || !names::could_be_username(&user.username)
    {
        return Err(not_found());
    }
    let (tx, app, actor) = open_primary(state, user, app).await?;
    if !actor.owner || actor.remote || actor.link.is_some() || app.dm.is_some() {
        return Err(not_found());
    }
    Ok((tx, app, actor))
}

/// Read the server owner's remote account approvals for this app.
///
/// Only the current owner in a local account session may inspect this list.
#[utoipa::path(get,path="/api/v1/apps/{app}/remote-access",tag="Apps",
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Remote access settings",body=AppRemoteAccess),(status=404,description="Not available",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_remote_access(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AppRemoteAccess>, ApiError> {
    let (mut tx, app, _actor) = owner(&state, &user, id).await?;
    let access = permit::read(&mut tx, &app, user.uid).await?;
    tx.commit().await?;
    Ok(Json(access))
}

/// Set server-wide remote access and the named accounts for this app.
///
/// Removing or changing a grant immediately invalidates its sessions. Turning
/// access off clears all app approvals in this server.
#[utoipa::path(put,path="/api/v1/apps/{app}/remote-access",tag="Apps",request_body=AppRemoteManage,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Updated remote access",body=AppRemoteAccess),(status=404,description="Not available",body=crate::api::ApiErrorBody),(status=409,description="Settings changed",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_remote_manage(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(edit): Json<AppRemoteManage>,
) -> Result<Json<AppRemoteAccess>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, app, actor) = owner(&state, &user, id).await?;
    if edit.enabled && !enabled(&settings) {
        return Err(not_found());
    }
    let access = permit::replace(&state, &mut tx, &app, user.uid, actor.now, edit).await?;
    log(&mut tx, &app, &actor, "remote_access").await?;
    tx.commit().await?;
    if access.pending > 0 {
        leases::wake(state);
    }
    Ok(Json(access))
}

/// Called only after the transport verifies the signed call, its audience,
/// method and replay id. None is reserved for Open and initial Subscribe.
pub(super) async fn admit(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    member: &str,
    app: i64,
    session: &str,
    lease: Option<&str>,
) -> Result<(Tx, App, Actor), ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !enabled(&settings)
        || db::ring(&state.db).required()
        || app <= 0
        || !permit::qualified(member, peer)
        || !leases::nonce(session)
        || !permit::instance_id(instance)
        || transport::origin(state, peer.as_str()).as_ref() != Some(peer)
    {
        return Err(not_found());
    }
    // Obtain the pepper before the writer. A one-connection database cannot
    // service a separate settings lookup while this transaction owns it.
    let pepper = db::pepper(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    let server: String = sqlx::query_scalar(
        "SELECT server FROM installed_apps WHERE id=$1 AND server IS NOT NULL
         AND dm IS NULL AND state='on'",
    )
    .bind(app)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    db::lock_server(&mut tx, &server).await?;
    if transport::identity(&mut tx, peer).await? != instance {
        return Err(not_found());
    }
    let storage = seal::copy_place(
        &mut tx,
        db::is_sqlite(&state.db),
        seal::Source::Server(&server),
    )
    .await?;
    if storage.floor().is_some() {
        return Err(not_found());
    }
    let now = state.clock.unix_ms();
    let mut actor = Actor {
        name: member.to_owned(),
        now,
        pepper,
        remote: true,
        ..Default::default()
    };
    let app = by_id(&mut tx, app, &server, None, &actor).await?;
    placement::require_primary(state, &mut tx, app.id).await?;
    actor.roles = permit::authorized(&mut tx, &app, peer, instance, member, now).await?;
    leases::verify(&mut tx, &app, peer, instance, &actor, session, lease).await?;
    Ok((tx, app, actor))
}
