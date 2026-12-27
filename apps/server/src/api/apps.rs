//! Hosted server workspaces. The place gate runs before the app gate. A
//! workspace administrator can change the definition, but gets no extra
//! record or document rights by virtue of that permission.
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Any, AnyConnection, Row, Transaction, any::AnyRow};
use utoipa::{IntoParams, ToSchema};

use super::{
    ApiError, Authed, OkResp, ProfanityTarget, Settings, SettingsExt as _,
    access::{Proof, not_found, resolve_server, switches::Switches},
    allowed,
    audit::{self, Action, Details},
    ok,
};
use crate::{
    db::{self, User},
    state::AppState,
};

pub(crate) mod actions;
pub(crate) mod discussion;
pub(crate) mod dm;
pub(crate) mod grants;
pub(crate) mod links;
pub(crate) mod migration;
pub(crate) mod office;
pub(crate) mod placement;
pub(crate) mod records;
pub(crate) mod remote;
mod rules;
mod signals;
pub(crate) mod transfer;
pub(crate) use signals::Signals;
#[cfg(test)]
mod tests;

type Tx = Transaction<'static, Any>;
const RETENTION: i64 = 30 * 86_400_000;
const MAX_APPS: i64 = 32;

#[derive(Clone, Default)]
struct Actor {
    name: String,
    owner: bool,
    manager: bool,
    roles: Vec<String>,
    now: i64,
    pepper: Vec<u8>,
    grants: std::sync::Arc<grants::Grants>,
    record: Option<String>,
    link: Option<String>,
    remote: bool,
}

impl Actor {
    // Every rule call receives only the privileges of the exact record it
    // evaluates. Reference targets are projected under their own binding.
    fn for_record(&self, id: &str) -> Self {
        Self {
            record: Some(id.to_owned()),
            ..self.clone()
        }
    }

    fn bind(&mut self, definition: &Value) {
        self.roles = definition["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|role| match role["bind"].as_str() {
                Some("everyone") => true,
                Some("admins") => self.manager,
                Some("owner") => self.owner,
                _ => false,
            })
            .filter_map(|role| role["name"].as_str().map(str::to_owned))
            .collect();
    }

    fn require_manager(&self) -> Result<(), ApiError> {
        self.manager.then_some(()).ok_or_else(not_found)
    }
}

/// One workspace. Its revision describes the installation, never the volume
/// of changes to records a member might not be able to see.
#[derive(Serialize, ToSchema, Default)]
#[schema(as = WorkspaceApp)]
pub struct App {
    /// Site-local installation number.
    id: i64,
    /// Server in which the app is installed, empty for a direct message.
    server: String,
    /// Direct message number when the place is a private conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    dm: Option<i64>,
    /// The app's declarative definition. This contains no record data.
    #[schema(value_type = Object)]
    definition: Value,
    /// Whether this member may manage the installation.
    can_manage: bool,
    /// Pass this value when changing the installation.
    revision: i64,
    /// One of on, paused or removed.
    state: String,
    /// A previous definition is still available for rollback.
    rollback: bool,
}

impl App {
    fn from_row(row: &AnyRow, actor: &Actor) -> Result<Self, ApiError> {
        let raw: String = row.try_get("definition")?;
        Ok(Self {
            id: row.try_get("id")?,
            server: row
                .try_get::<Option<String>, _>("server")?
                .unwrap_or_default(),
            dm: row.try_get("dm")?,
            definition: serde_json::from_str(&raw).map_err(ApiError::internal)?,
            revision: row.try_get("revision")?,
            state: row.try_get("state")?,
            can_manage: actor.manager,
            rollback: actor.manager
                && row
                    .try_get::<Option<i64>, _>("previous_until")?
                    .is_some_and(|v| v > actor.now),
        })
    }

    fn match_revision(&self, expected: i64) -> Result<(), ApiError> {
        if expected != self.revision {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "This app changed. Reload it and try again.",
            ));
        }
        Ok(())
    }
}

async fn member(
    state: &AppState,
    user: &User,
    name: &str,
) -> Result<(Tx, Actor, String), ApiError> {
    let db = &state.db;
    let settings = Settings::cached(db).await;
    Switches::site(&settings).on::<rchat_settings::features::WorkspaceApps>()?;
    let access = allowed(resolve_server(db, name, Some(&user.plain()), &Proof::none()).await)?
        .ok_or_else(not_found)?;
    access.member().map_err(|_| not_found())?;
    if !access.joined().acts() {
        return Err(not_found());
    }
    let pepper = db::pepper(db).await?;
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, access.name()).await?;
    let (owner, manager) = access.app_member_in(&mut tx, &settings).await?;
    // An app has no encrypted storage writer. Honor all three switches,
    // including a site requirement newly applied to an existing server.
    let storage = super::seal::copy_place(
        &mut tx,
        db::is_sqlite(db),
        super::seal::Source::Server(access.name()),
    )
    .await?;
    if storage.floor().is_some() || db::ring(db).required() {
        return Err(not_found());
    }
    Ok((
        tx,
        Actor {
            name: user.username.clone(),
            owner,
            manager,
            roles: Vec::new(),
            now: state.clock.unix_ms(),
            pepper,
            ..Default::default()
        },
        access.name().to_owned(),
    ))
}

async fn by_id(
    conn: &mut AnyConnection,
    id: i64,
    server: &str,
    dm: Option<i64>,
    actor: &Actor,
) -> Result<App, ApiError> {
    let row = sqlx::query(
        "SELECT id,server,dm,definition,revision,state,previous_until,engine,store FROM installed_apps
        WHERE id=$1 AND ((server=$2 AND dm IS NULL) OR (server IS NULL AND dm=$3))
        AND (removed_until IS NULL OR removed_until>$4)",
    )
    .bind(id)
    .bind(server)
    .bind(dm)
    .bind(actor.now)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    let app = App::from_row(&row, actor)?;
    if app.state != "on" && !actor.manager {
        return Err(not_found());
    }
    Ok(app)
}

async fn installation(
    state: &AppState,
    user: &User,
    id: i64,
) -> Result<(Tx, App, Actor), ApiError> {
    let (home, dm): (Option<String>, Option<i64>) =
        sqlx::query_as("SELECT server,dm FROM installed_apps WHERE id=$1")
            .bind(id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(not_found)?;
    let (mut tx, mut actor, server) = match (home, dm) {
        (Some(name), None) => member(state, user, &name).await?,
        (None, Some(dm)) => {
            let (tx, actor) = dm::member(state, user, dm).await?;
            (tx, actor, String::new())
        }
        _ => return Err(not_found()),
    };
    let app = by_id(&mut tx, id, &server, dm, &actor).await?;
    placement::require(state, &mut tx, id).await?;
    if dm.is_none() {
        actor.bind(&app.definition);
    }
    actor.grants = std::sync::Arc::new(grants::held(&mut tx, &app, &actor, user.uid).await?);
    Ok((tx, app, actor))
}

async fn open_gate(state: &AppState, user: &User, id: i64) -> Result<(Tx, App, Actor), ApiError> {
    let (mut tx, app, actor) = installation(state, user, id).await?;
    if app.state != "on" {
        return Err(not_found());
    }
    if app.dm.is_some()
        && sqlx::query("SELECT 1 FROM app_opened WHERE app=$1 AND uid=$2")
            .bind(id)
            .bind(user.uid)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
    {
        return Err(ApiError::app(
            StatusCode::FORBIDDEN,
            "Open this app in the DM before using it.",
        ));
    }
    Ok((tx, app, actor))
}

// Identity-dependent tables live on the primary and may never be looked up
// there for a record that belongs to a separate database.
async fn open_primary(
    state: &AppState,
    user: &User,
    id: i64,
) -> Result<(Tx, App, Actor), ApiError> {
    let (mut tx, app, actor) = open_gate(state, user, id).await?;
    placement::require_primary(state, &mut tx, id).await?;
    Ok((tx, app, actor))
}

async fn open(
    state: &AppState,
    user: &User,
    id: i64,
) -> Result<(placement::DataTx, App, Actor), ApiError> {
    let (gate, app, actor) = open_gate(state, user, id).await?;
    let data = placement::data(state, gate, &app, user).await?;
    Ok((data, app, actor))
}

/// Open an app for the signed-in member.
///
/// In a DM, this records the participant's own decision to use the app. It sends no message.
#[utoipa::path(post,path="/api/v1/apps/{app}/open",tag="Apps",
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Active workspace",body=App),(status=404,description="App not available",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn open_workspace(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<App>, ApiError> {
    let (mut tx, app, actor) = installation(&state, &user, id).await?;
    if app.state != "on" {
        return Err(not_found());
    }
    if app.dm.is_some() {
        sqlx::query("INSERT INTO app_opened(app,uid,opened_at) VALUES($1,$2,$3) ON CONFLICT(app,uid) DO NOTHING")
            .bind(id).bind(user.uid).bind(actor.now).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Json(app))
}

/// Called after the caller has locked the DM against installs and changes to encryption.
pub(super) async fn check_dm_encryption(conn: &mut AnyConnection, id: i64) -> Result<(), ApiError> {
    if sqlx::query("SELECT 1 FROM installed_apps WHERE dm=$1 LIMIT 1")
        .bind(id)
        .fetch_optional(conn)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Remove the apps in this DM before turning on encryption. Open DM apps in the conversation menu.",
        ));
    }
    Ok(())
}

// A change made under the new schema might not fit the old one. Never
// silently discard those fields on rollback. Leave the public revision alone.
async fn bump(conn: &mut AnyConnection, id: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE installed_apps SET previous=NULL,previous_until=NULL WHERE id=$1 AND previous_until IS NOT NULL")
        .bind(id).execute(conn).await?;
    Ok(())
}

async fn log(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    change: &str,
) -> Result<(), ApiError> {
    if app.dm.is_some() {
        return Ok(());
    }
    let entry = audit::Entry::new(
        &app.server,
        &audit::Actor::recorded(&actor.name, false),
        Action::ServerUpdate,
    )
    .details(
        Details::new()
            .set("app_id", app.id)
            .set("app_change", change)
            .set("app_revision", app.revision),
    );
    audit::record(conn, entry).await?;
    Ok(())
}

fn screen(settings: &Settings, value: &Value) -> Result<(), ApiError> {
    match value {
        Value::String(s) => settings.check_profanity(ProfanityTarget::Messages, s)?,
        Value::Array(list) => {
            for item in list {
                screen(settings, item)?;
            }
        }
        Value::Object(obj) => {
            for item in obj.values() {
                screen(settings, item)?;
            }
        }
        _ => (),
    }
    Ok(())
}

fn encode(definition: &Value, settings: &Settings) -> Result<String, ApiError> {
    let data = serde_json::to_string(definition).map_err(ApiError::internal)?;
    if data.len() > 2 * 1024 * 1024 {
        return Err(ApiError::invalid_at(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Use a definition of at most 2 MiB.",
            "definition",
        ));
    }
    rules::validate(definition)?;
    screen(settings, definition)?;
    Ok(data)
}

/// Apps this member can open or manage.
#[derive(Serialize, ToSchema)]
pub struct WorkspaceList {
    /// Visible installations in creation order.
    apps: Vec<App>,
    /// Whether the member can install another app here.
    can_manage: bool,
}

/// A workspace definition reviewed by the installer.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallWorkspace {
    /// A format 1 definition.
    #[schema(value_type = Object)]
    definition: Value,
}

/// List installed workspace apps.
///
/// Only managers see paused apps and apps still in the removal grace period.
#[utoipa::path(get, path="/api/v1/servers/{name}/apps", tag="Apps",
    params(("name" = String, Path, description="Server name")),
    responses((status=200,description="Visible apps",body=WorkspaceList),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn workspace_apps(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(server): Path<String>,
) -> Result<Json<WorkspaceList>, ApiError> {
    let (mut tx, actor, server) = member(&state, &user, &server).await?;
    let rows=sqlx::query("SELECT id,server,dm,definition,revision,state,previous_until,engine,store FROM installed_apps
        WHERE server=$1 AND (removed_until IS NULL OR removed_until>$2) AND (state='on' OR $3=1) ORDER BY id")
        .bind(server).bind(actor.now).bind(i64::from(actor.manager)).fetch_all(&mut *tx).await?;
    let apps = rows
        .iter()
        .map(|row| {
            placement::require_row(&state, row)?;
            App::from_row(row, &actor)
        })
        .collect::<Result<_, _>>()?;
    tx.commit().await?;
    Ok(Json(WorkspaceList {
        apps,
        can_manage: actor.manager,
    }))
}

/// Install a shared workspace.
///
/// Checks management permission and validates every collection and rule before saving.
#[utoipa::path(post,path="/api/v1/servers/{name}/apps",tag="Apps",request_body=InstallWorkspace,
    params(("name" = String, Path, description="Server name")),
    responses((status=200,description="Installed workspace",body=App),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn install_workspace(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(server): Path<String>,
    Json(input): Json<InstallWorkspace>,
) -> Result<Json<App>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, actor, server) = member(&state, &user, &server).await?;
    actor.require_manager()?;
    let data = encode(&input.definition, &settings)?;
    let key = input.definition["id"]
        .as_str()
        .ok_or_else(|| ApiError::invalid("Missing app id.", "id"))?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM installed_apps WHERE server=$1")
        .bind(&server)
        .fetch_one(&mut *tx)
        .await?;
    if count >= MAX_APPS {
        return Err(ApiError::app(
            StatusCode::CONFLICT,
            "This server already has 32 apps.",
        ));
    }
    let route = placement::allocate(&state, &mut tx, Some(&server)).await?;
    placement::eligible(&state, &route.engine, &input.definition)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO installed_apps(server,app_key,definition,created_at,engine,store)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(server,app_key) DO NOTHING RETURNING id",
    )
    .bind(&server)
    .bind(key)
    .bind(data)
    .bind(actor.now)
    .bind(&route.engine)
    .bind(route.store.as_deref())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::conflict(StatusCode::CONFLICT, "An app here already uses that id."))?;
    placement::bind(&state, &mut tx, id, &route.engine).await?;
    let app = by_id(&mut tx, id, &server, None, &actor).await?;
    log(&mut tx, &app, &actor, "installed").await?;
    tx.commit().await?;
    Ok(Json(app))
}

/// Open an installed workspace.
///
/// Returns the definition and this member's current management rights.
#[utoipa::path(get,path="/api/v1/apps/{app}",tag="Apps",
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Installed workspace",body=App),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn workspace_app(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<App>, ApiError> {
    let (tx, app, _) = installation(&state, &user, id).await?;
    tx.commit().await?;
    Ok(Json(app))
}

/// A single installation change. Choose exactly one of state, definition or rollback.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceEdit {
    /// Revision read from the app.
    revision: i64,
    /// Use paused to suspend access, or on to resume or undo removal.
    state: Option<String>,
    /// A compatible replacement with the same app id.
    #[schema(value_type = Option<Object>)]
    definition: Option<Value>,
    /// Restore the previous definition before any writes under the new one.
    rollback: Option<bool>,
    /// A preview receipt when the replacement changes access or automation.
    confirmation: Option<String>,
}

/// Upgrade, pause, resume or restore an app.
///
/// A rollback remains available for 30 days or until the next record write, whichever comes first.
#[utoipa::path(patch,path="/api/v1/apps/{app}",tag="Apps",request_body=WorkspaceEdit,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Updated app",body=App),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn update_workspace(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(edit): Json<WorkspaceEdit>,
) -> Result<Json<App>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, app, actor) = installation(&state, &user, id).await?;
    actor.require_manager()?;
    app.match_revision(edit.revision)?;
    let change = match (
        edit.state.as_deref(),
        edit.definition,
        edit.rollback.unwrap_or_default(),
    ) {
        (Some(next @ ("paused" | "on")), None, false) if app.state != "removed" || next == "on" => {
            sqlx::query("UPDATE installed_apps SET state=$1,removed_until=NULL,revision=revision+1 WHERE id=$2")
                .bind(next).bind(id).execute(&mut *tx).await?;
            next
        }
        (None, Some(definition), false) if app.state != "removed" => {
            placement::require_primary(&state, &mut tx, id).await?;
            let raw = encode(&definition, &settings)?;
            if definition["id"] != app.definition["id"] {
                return Err(ApiError::invalid("Keep the same app id.", "id"));
            }
            if app.dm.is_some() {
                dm::allowed(&definition)?;
            }
            rules::upgrade(&app.definition, &definition)?;
            migration::check_data(&mut tx, &app, &definition).await?;
            migration::check_approval(&app, &actor, &definition, edit.confirmation.as_deref())?;
            sqlx::query("UPDATE installed_apps SET previous=definition,previous_until=$1,definition=$2,revision=revision+1 WHERE id=$3")
                .bind(actor.now+RETENTION).bind(raw).bind(id).execute(&mut *tx).await?;
            "updated"
        }
        (None, None, true) if app.rollback && app.state != "removed" => {
            placement::require_primary(&state, &mut tx, id).await?;
            sqlx::query("UPDATE installed_apps SET definition=previous,previous=NULL,previous_until=NULL,revision=revision+1 WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            "rolled_back"
        }
        _ => return Err(ApiError::invalid("Choose one available change.", "state")),
    };
    remote::invalidate(&mut tx, id).await?;
    let result = by_id(&mut tx, id, &app.server, app.dm, &actor).await?;
    log(&mut tx, &result, &actor, change).await?;
    tx.commit().await?;
    Ok(Json(result))
}

/// Remove a workspace.
///
/// Server managers have 30 days to undo removal. A DM app and all its data are deleted immediately.
#[utoipa::path(delete,path="/api/v1/apps/{app}",tag="Apps",
    params(("app"=i64,Path,description="Installation number"),("revision"=i64,Query,description="Current installation revision")),
    responses((status=200,description="Removal scheduled",body=OkResp),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remove_workspace(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<Removal>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, mut app, actor) = installation(&state, &user, id).await?;
    actor.require_manager()?;
    app.match_revision(q.revision)?;
    if app.state == "removed" {
        return Err(not_found());
    }
    if let Some(dm) = app.dm {
        // DM removal must immediately unblock both forms of encryption.
        sqlx::query("DELETE FROM installed_apps WHERE id=$1 AND dm=$2")
            .bind(id)
            .bind(dm)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(ok());
    }
    sqlx::query("UPDATE installed_apps SET state='removed',removed_until=$1,revision=revision+1 WHERE id=$2")
        .bind(actor.now+RETENTION).bind(id).execute(&mut *tx).await?;
    app.revision += 1;
    remote::invalidate(&mut tx, id).await?;
    log(&mut tx, &app, &actor, "removed").await?;
    tx.commit().await?;
    Ok(ok())
}

#[derive(Deserialize)]
pub(crate) struct Removal {
    revision: i64,
}

/// Read one visible app record.
///
/// Unknown records and records excluded by the read rule have the same response.
#[utoipa::path(get,path="/api/v1/apps/{app}/records/{id}",tag="Apps",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id")),
    responses((status=200,description="Projected app record",body=records::AppRecord),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_record(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec)): Path<(i64, String)>,
) -> Result<Json<records::AppRecord>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let row = records::read(&mut tx, &app, &actor, &rec).await?;
    tx.commit().await?;
    Ok(Json(row))
}

/// List or search one collection.
///
/// Each result passes the collection's read rule and field masks before it is returned.
#[utoipa::path(post,path="/api/v1/apps/{app}/query",tag="Apps",request_body=records::Query,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Visible app records",body=records::Page),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_query(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(q): Json<records::Query>,
) -> Result<Json<records::Page>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let page = records::query(&mut tx, &app, &actor, q).await?;
    tx.commit().await?;
    Ok(Json(page))
}

/// Save changes to app records.
///
/// Writes run in order. A conflict, invalid value or refused operation rolls back the entire batch.
#[utoipa::path(post,path="/api/v1/apps/{app}/write",tag="Apps",request_body=records::WriteRequest,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Saved records that the writer can still see",body=records::Written),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_write(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<records::WriteRequest>,
) -> Result<Json<records::Written>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    for op in &req.writes {
        if let records::Write::Create { values, .. } | records::Write::Update { values, .. } = op {
            screen(&settings, values)?;
        }
    }
    let result = records::write(&mut tx, &app, &actor, req).await?;
    actions::after_write(&mut tx, &app, &actor, &settings, &result).await?;
    if !tx.external() {
        links::after_write(&state, &mut tx, &app, &actor, &settings, &result).await?;
        links::enqueue(&state, &mut tx, &app, &actor, &settings, &result, user.uid).await?;
        bump(&mut tx, id).await?;
    }
    tx.commit().await?;
    if settings.apps_remote && settings.fed && app.dm.is_none() {
        let ids = result
            .records
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>();
        remote::home::changed(&state, &app, &ids).await;
    }
    Ok(Json(result))
}

/// A short-lived event declared in an app definition.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAppSignal {
    /// Declared event name.
    name: String,
    /// Declared event field values.
    #[schema(value_type=Object)]
    values: Value,
}

/// A visible app signal. The sender always comes from the authenticated account.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct AppSignal {
    /// Opaque id for deduplication.
    id: String,
    /// Declared event name.
    name: String,
    /// Sending account.
    from: String,
    /// Validated event fields.
    #[schema(value_type=Object)]
    values: Value,
}

/// Signal continuation. Signals expire after five seconds.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub struct SignalQuery {
    /// The last visible event already received.
    after: Option<String>,
}

/// Send an app signal.
///
/// Signals expire after five seconds. Copies relay them only while the bus can seal frames.
#[utoipa::path(post,path="/api/v1/apps/{app}/signals",tag="Apps",request_body=NewAppSignal,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=202,description="Signal accepted",body=OkResp),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn send_app_signal(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<NewAppSignal>,
) -> Result<(StatusCode, Json<OkResp>), ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (tx, app, actor) = open_gate(&state, &user, id).await?;
    let values = rules::signal(&app.definition, &req.name, &actor, &req.values)?;
    screen(&settings, &values)?;
    if values.to_string().len() > 1024 {
        return Err(ApiError::invalid("Signal exceeds 1 KiB.", "values"));
    }
    let nonce = rchat_crypto::random::array::<16>().map_err(ApiError::internal)?;
    let signal = AppSignal {
        id: format!("{:032x}", u128::from_be_bytes(nonce)),
        name: req.name,
        from: actor.name,
        values,
    };
    tx.commit().await?;
    state
        .app_signals
        .send(&app, signal.clone(), &state.clock, state.bus.as_ref())
        .await;
    if settings.apps_remote && settings.fed && app.dm.is_none() {
        remote::home::signaled(&state, &app, &signal).await;
    }
    Ok((StatusCode::ACCEPTED, ok()))
}

/// Receive current app signals.
///
/// The current membership, app revision and receive rule apply to every event.
#[utoipa::path(get,path="/api/v1/apps/{app}/signals",tag="Apps",
    params(("app"=i64,Path,description="Installation number"),SignalQuery),
    responses((status=200,description="Current visible events",body=[AppSignal]),(status=401,description="Sign in first",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_signals(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<SignalQuery>,
) -> Result<Json<Vec<AppSignal>>, ApiError> {
    let (tx, app, actor) = open_gate(&state, &user, id).await?;
    let events = state.app_signals.visible(&app, &actor, q.after.as_deref());
    tx.commit().await?;
    Ok(Json(events))
}
