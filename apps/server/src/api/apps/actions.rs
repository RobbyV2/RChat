//! Invoker-only app actions. The interpreter sees a JSON snapshot and has no
//! way to read more data or perform a write. Its proposed changes pass through
//! the same member, collection, mask, reference and version checks as a form.

use super::{Actor, App, bump, open, records, rules, screen};
use crate::{
    api::{ApiError, Authed, Settings, SettingsExt as _, access::not_found, budget::Slots},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use definition::{Action, Catalog, Event, Mutation, Scope};
use records::{AppRecord, Write};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::AnyConnection;
use std::{sync::LazyLock, time::Duration};
use tokio::time::timeout;
use utoipa::ToSchema;

mod definition;
mod runtime;
#[cfg(test)]
mod tests;
mod triggers;

pub(super) use triggers::after_write;

const MAX_WRITES: usize = 16;
const DEADLINE: Duration = Duration::from_secs(3);
static RUNS: LazyLock<Rate> = LazyLock::new(|| Rate::new("app-actions", 100_000));
static RUNNING: LazyLock<Slots> = LazyLock::new(Slots::default);

/// Invoke a declared action using the caller's own account.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppActionRequest {
    /// Values for the action's declared input fields.
    #[schema(value_type = Object)]
    pub args: Value,
    /// Record id for a record action. Omit for app actions.
    pub record: Option<String>,
    /// Version read by the caller. Required with a record id.
    pub version: Option<i64>,
    /// Installation revision shown to the caller. Required when confirming a preview.
    pub revision: Option<i64>,
    /// Whether the caller approved an action that asks for confirmation.
    #[serde(default)]
    pub confirmed: bool,
    /// Exercise the proposed changes and roll back, even when confirmed.
    #[serde(default)]
    pub dry_run: bool,
}

/// The action's result and the outcome of applying its proposed changes.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppActionResult {
    /// JSON supplied by the app. Display it as untrusted app content.
    #[schema(value_type = Value)]
    pub result: Value,
    /// Number of changes checked, including during a preview.
    pub writes: usize,
    /// False for a dry run or a preview awaiting confirmation.
    pub confirmed: bool,
    /// Installation revision under which the action ran.
    pub revision: i64,
    /// Internal hints for authorized readers after commit. These ids never
    /// appear in the action result or a remote notification.
    #[serde(skip)]
    pub(super) changed: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    result: Value,
    #[serde(default)]
    writes: Vec<Write>,
}

#[derive(Serialize)]
struct Member<'a> {
    id: &'a str,
    roles: &'a [String],
}

#[derive(Serialize)]
struct Input<'a> {
    me: Member<'a>,
    args: &'a Value,
    record: Option<&'a AppRecord>,
    event: Option<Event>,
    now: i64,
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid or unsupported WebAssembly action.", "actions")
}

fn timed_out() -> ApiError {
    ApiError::unavailable("The app action took too long.", None)
}

fn refused() -> ApiError {
    ApiError::app(StatusCode::FORBIDDEN, "Refused by the app.")
}

pub(super) fn validate(def: &Value) -> Result<(), ApiError> {
    definition::validate(def)
}

fn check_changes(
    action: &Action,
    record: Option<&AppRecord>,
    output: &Output,
    settings: &Settings,
) -> Result<(), ApiError> {
    if output.writes.len() > MAX_WRITES {
        return Err(too_many_writes());
    }
    screen(settings, &output.result)?;
    let mut target = record;
    for change in &output.writes {
        match change {
            Write::Create {
                collection, values, ..
            } => {
                if !action.creates.contains(collection) {
                    return Err(refused());
                }
                screen(settings, values)?;
            }
            Write::Update { id, version, .. } | Write::Delete { id, version } => {
                // The module may change its bound record once. Never look up
                // a guest-provided id to decide whether it is a valid target.
                let row = target.take().ok_or_else(refused)?;
                if row.id != *id || row.version != *version {
                    return Err(refused());
                }
                match change {
                    Write::Update { values, .. } if action.mutate.contains(&Mutation::Update) => {
                        screen(settings, values)?;
                    }
                    Write::Delete { .. } if action.mutate.contains(&Mutation::Delete) => {}
                    _ => return Err(refused()),
                }
            }
        }
    }
    Ok(())
}

fn too_many_writes() -> ApiError {
    ApiError::account_limit(
        StatusCode::BAD_REQUEST,
        "Too many action writes.",
        "app_action_writes",
        MAX_WRITES as u32,
    )
}

async fn propose(
    action: &Action,
    actor: &Actor,
    settings: &Settings,
    args: &Value,
    record: Option<&AppRecord>,
    event: Option<Event>,
) -> Result<Output, ApiError> {
    let context = Input {
        me: Member {
            id: &actor.name,
            roles: &actor.roles,
        },
        args,
        record,
        event,
        now: actor.now,
    };
    // A visible document can exceed the action input budget. Stop writing
    // at the boundary instead of allocating another copy of the full record.
    let mut input = vec![0; runtime::MESSAGE];
    let mut cursor = std::io::Cursor::new(input.as_mut_slice());
    serde_json::to_writer(&mut cursor, &context).map_err(|_| {
        ApiError::invalid_at(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Action input exceeds 32 KiB.",
            "args",
        )
    })?;
    let size = cursor.position() as usize;
    input.truncate(size);
    let output = action
        .code
        .clone()
        .run(input, action.fuel.unwrap_or(runtime::FUEL))
        .await?;
    check_changes(action, record, &output, settings)?;
    Ok(output)
}

pub(super) async fn invoke(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    name: &str,
    req: AppActionRequest,
) -> Result<AppActionResult, ApiError> {
    if app.dm.is_some() || actor.link.is_some() {
        return Err(not_found());
    }
    // Check the definition before resolving a target or executing any code,
    // even for a preview. Confirmation must refer to the version shown.
    match req.revision {
        Some(revision) => app.match_revision(revision)?,
        None if req.confirmed && !req.dry_run => {
            return Err(ApiError::invalid(
                "Confirm the previewed app revision.",
                "revision",
            ));
        }
        None => {}
    }
    let catalog = Catalog::parse(&app.definition)?;
    let (index, action) = catalog
        .actions
        .iter()
        .enumerate()
        .find(|(_, a)| a.name == name && !a.automatic())
        .ok_or_else(not_found)?;
    let declaration = &app.definition["actions"][index];
    rules::action_schema(&app.definition, declaration)?;
    let args = rules::action_args(&app.definition, declaration, actor, &req.args)?;
    screen(settings, &args)?;
    let record = match (action.scope, req.record, req.version) {
        (Scope::App, None, None) => None,
        (Scope::Record, Some(id), Some(version)) => {
            let row = records::read(conn, app, actor, &id).await?;
            if action.collection.as_deref() != Some(row.collection.as_str()) {
                return Err(not_found());
            }
            if version != row.version {
                return Err(ApiError::conflict(
                    StatusCode::CONFLICT,
                    "This record has changed. Reload it and try again.",
                ));
            }
            Some(row)
        }
        _ => {
            return Err(ApiError::invalid(
                "Expected the record and version declared by this action.",
                "record",
            ));
        }
    };
    let output = propose(action, actor, settings, &args, record.as_ref(), None).await?;
    let writes = output.writes.len();
    let changed = if writes > 0 {
        records::write(
            conn,
            app,
            actor,
            records::WriteRequest {
                writes: output.writes,
            },
        )
        .await?
        .records
        .into_iter()
        .map(|row| row.id)
        .collect()
    } else {
        Vec::new()
    };
    Ok(AppActionResult {
        changed,
        result: output.result,
        writes,
        confirmed: !req.dry_run && (!action.confirm || req.confirmed),
        revision: app.revision,
    })
}

async fn run(
    mut tx: super::placement::DataTransaction<'_>,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    name: &str,
    req: AppActionRequest,
) -> Result<AppActionResult, ApiError> {
    let response = timeout(DEADLINE, invoke(&mut tx, app, actor, settings, name, req))
        .await
        .map_err(|_| timed_out())??;
    if response.confirmed {
        if response.writes > 0 && !tx.external() {
            bump(&mut tx, app.id).await?;
        }
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(response)
}

/// Run or preview an app action.
///
/// A record action receives the current masked record at the supplied version.
/// A preview checks all changes in a transaction and saves nothing.
#[utoipa::path(post, path = "/api/v1/apps/{app}/actions/{name}", operation_id = "app_action", tag = "Apps",
    params(("app" = i64, Path, description = "Installation number"), ("name" = String, Path, description = "Action name")),
    request_body = AppActionRequest,
    responses((status = 200, description = "Action result or preview", body = AppActionResult),
        (status = 400, description = "Invalid input or action failed", body = crate::api::ApiErrorBody),
        (status = 403, description = "Action or write refused", body = crate::api::ApiErrorBody),
        (status = 404, description = "Action or record unavailable", body = crate::api::ApiErrorBody),
        (status = 409, description = "Record changed", body = crate::api::ApiErrorBody),
        (status = 429, description = "Too many actions", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn app_action(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, name)): Path<(i64, String)>,
    Json(req): Json<AppActionRequest>,
) -> Result<Json<AppActionResult>, ApiError> {
    let app_key = format!("{}:{id}", crate::db::pool_key(&state.db));
    let _slot = RUNNING
        .enter(format!("{app_key}:{}", user.uid), 1)
        .ok_or_else(|| ApiError::rate("One action at a time.", Some(1)))?;
    let policy = Policy::Window {
        limit: 120,
        window: Duration::from_secs(60),
    };
    RUNS.take(&state, &user.uid.to_string(), policy, 1.0)
        .await
        .map_err(|wait| ApiError::rate("Too many app actions.", Some(wait.as_secs().max(1))))?;
    let settings = Settings::cached(&state.db).await;
    let (tx, app, actor) = open(&state, &user, id).await?;
    let _app_slot = RUNNING
        .enter(app_key, 4)
        .ok_or_else(|| ApiError::unavailable("This app is busy.", Some(1)))?;
    let response = run(tx, &app, &actor, &settings, &name, req).await?;
    if response.confirmed && settings.fed && settings.apps_remote && !response.changed.is_empty() {
        super::remote::home::changed(&state, &app, &response.changed).await;
    }
    Ok(Json(response))
}
