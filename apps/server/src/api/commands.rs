//! Server commands for the palette: the commands of a server a member may run, and a run of one.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use rchat_automation::model::{Arg, ArgKind};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::access::{Proof, not_found, resolve_channel, resolve_server};
use crate::api::{ApiError, ApiErrorBody, Authed, Settings};
use crate::automations::commands::{self, Listed, Refused};
use crate::automations::press::FeedbackBody;
use crate::state::AppState;

/// One argument of a command.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CommandArg {
    /// What it is called, and what the run names it by.
    pub name: String,
    /// A run must give it.
    pub required: bool,
    /// `text`, `member`, `channel`, `number` or `choice`.
    pub kind: String,
    /// The smallest number.
    pub min: Option<i64>,
    /// The longest text, or the largest number.
    pub max: Option<i64>,
    /// The labels a choice offers, in order.
    pub options: Vec<String>,
}

/// A command a member may run.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ServerCommand {
    /// The automation it runs.
    pub automation_id: i64,
    /// `[a-z0-9-]`, up to 32; what the run names.
    pub name: String,
    /// Up to 100 characters.
    pub description: String,
    /// Up to 5.
    pub args: Vec<CommandArg>,
    /// The text channels it may run in; `null` for every channel.
    pub channels: Option<Vec<i64>>,
}

/// The commands of a server.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CommandList {
    /// Changes when the server's automations do.
    pub version: i64,
    /// By name.
    pub commands: Vec<ServerCommand>,
}

fn arg_of(a: &Arg) -> CommandArg {
    let (kind, min, max, options) = match &a.kind {
        ArgKind::Text { max } => ("text", None, Some(i64::from(*max)), Vec::new()),
        ArgKind::Member => ("member", None, None, Vec::new()),
        ArgKind::Channel => ("channel", None, None, Vec::new()),
        ArgKind::Number { min, max } => ("number", Some(*min), Some(*max), Vec::new()),
        ArgKind::Choice { options } => (
            "choice",
            None,
            None,
            options.iter().map(|o| o.label.clone()).collect(),
        ),
    };
    CommandArg {
        name: a.name.clone(),
        required: a.required,
        kind: kind.to_string(),
        min,
        max,
        options,
    }
}

/// List a server's commands
///
/// The commands of the server's automations that run now, by name, at most
/// `AUTOMATION_COMMANDS_PER_SERVER` (50 by default), each with the channels it may run in that you
/// can view. Members only, let in; empty while automations are off for the server. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/commands", tag = "Servers", operation_id = "list_commands", params(("name" = String, Path, description = "Server name, case-insensitive")), responses((status = 200, description = "The commands", body = CommandList), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Finish joining this server first` or `Agree to the updated rules to keep talking`", body = ApiErrorBody), (status = 404, description = "No access to the server", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<CommandList>, ApiError> {
    let db = &state.db;
    let access = resolve_server(db, &name.to_lowercase(), Some(&user), &Proof::none()).await?;
    if !access.is_member() {
        return Err(not_found());
    }
    access.joined().check()?;
    let switches = access.switches(&Settings::cached(db).await);
    if switches
        .on::<rchat_settings::features::Automations>()
        .is_err()
    {
        return Ok(Json(CommandList {
            version: 0,
            commands: Vec::new(),
        }));
    }
    let rights = access.channel_rights(db).await?;
    let viewed = |id: &i64| rights.get(id).is_some_and(|r| r.view());
    let mut conn = db.acquire().await?;
    let (version, listed) = commands::listed(&mut conn, &state, access.name()).await?;
    let mut out = Vec::new();
    for Listed {
        automation,
        name,
        description,
        args,
        scope,
    } in listed
    {
        out.push(ServerCommand {
            automation_id: automation,
            name,
            description,
            args: args.iter().map(arg_of).collect(),
            channels: commands::channels_of(&mut conn, access.name(), &scope)
                .await?
                .map(|ids| ids.into_iter().filter(viewed).collect()),
        });
    }
    Ok(Json(CommandList {
        version,
        commands: out,
    }))
}

/// A run of a command.
#[derive(Deserialize, ToSchema)]
pub struct RunCommandReq {
    /// The channel it runs in.
    pub channel_id: i64,
    /// By argument name: a member by username, a channel by id, a choice by its label.
    #[serde(default)]
    pub args: BTreeMap<String, String>,
}

/// Run a server command
///
/// Runs command `command` of the server in a channel of it, as its automation, at once: the run
/// waits up to 2 seconds, and `more` says some went on after that. The answer is for the caller
/// alone: `text` is what the command's `notify` actions said, `jump` its newest post. Needs read
/// access to the channel, membership let in, no timeout, and automations on in the place.
/// `AUTOMATION_COMMAND_RUNS_PER_MINUTE` runs a minute per account and server (20 by default).
#[utoipa::path(post, path = "/api/v1/servers/{name}/commands/{command}/run", tag = "Servers", operation_id = "run_command", params(("name" = String, Path, description = "Server name, case-insensitive"), ("command" = String, Path, description = "The command's name")), request_body = RunCommandReq, responses((status = 200, description = "What came of the run", body = FeedbackBody), (status = 400, description = "The command can't run in that channel, or an argument doesn't fit (`field` names it)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not a member, `Finish joining this server first`, `Agree to the updated rules to keep talking`, timed out, or automations are off for the server or channel (with a reason)", body = ApiErrorBody), (status = 404, description = "No such command, or a channel of another server or one you can't read; identical responses", body = ApiErrorBody), (status = 429, description = "`Too many commands`, with `retry_after`", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn run(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, command)): Path<(String, String)>,
    Json(req): Json<RunCommandReq>,
) -> Result<Json<FeedbackBody>, ApiError> {
    let db = &state.db;
    let channel = resolve_channel(db, req.channel_id, Some(&user), &Proof::none()).await?;
    let server = channel.server().name().to_string();
    if server != name.to_lowercase() {
        return Err(not_found());
    }
    let switches = channel.switches(&Settings::cached(db).await);
    let right = channel.command_right(db, &switches).await?;
    let mut conn = db.acquire().await?;
    let (_, listed) = commands::listed(&mut conn, &state, &server).await?;
    drop(conn);
    let found = listed
        .iter()
        .find(|c| c.name == command)
        .ok_or_else(not_found)?;
    let mut viewed = std::collections::HashSet::new();
    for a in found.args.iter().filter(|a| a.kind == ArgKind::Channel) {
        let Some(id) = req
            .args
            .get(&a.name)
            .and_then(|v| v.trim().trim_start_matches('#').parse::<i64>().ok())
        else {
            continue;
        };
        match resolve_channel(db, id, Some(&user), &Proof::none()).await {
            Ok(c) if c.server().name() == server => {
                viewed.insert(id);
            }
            Ok(_) => {}
            Err(e) if e.status().as_u16() == 404 => {}
            Err(e) => return Err(e),
        }
    }
    match Box::pin(commands::run(
        &state, &right, &user, found, &req.args, &viewed,
    ))
    .await?
    {
        Ok(answer) => Ok(Json(answer)),
        Err(Refused::NotHere) => Err(ApiError::invalid(
            "This command can't be used in this channel",
            "channel_id",
        )),
        Err(Refused::Args(problem)) => Err(ApiError::invalid(problem.text(), problem.arg())),
        Err(Refused::NoMember(arg)) => Err(ApiError::invalid("No such member", &arg)),
        Err(Refused::NoChannel(arg)) => Err(ApiError::invalid("No such channel", &arg)),
        Err(Refused::TooMany { wait_ms }) => Err(ApiError::rate(
            "Too many commands",
            Some(u64::try_from((wait_ms + 999) / 1000).unwrap_or(1).max(1)),
        )),
    }
}
