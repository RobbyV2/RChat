use crate::api::SettingsExt as _;
use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_automation::model::{ActionKind, Automation, Id, Trigger};
use rchat_automation::validate::{self, Refs, Saving};
use rchat_perms::Mask;
use rchat_settings::features::Automations as Switch;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::switches::On;
use crate::api::access::{Proof, ServerAccess, grants, missing, resolve_server};
use crate::api::audit::{self, Action, Details, Entry};
use crate::api::servers::guard_rchat;
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Problem, ProfanityTarget, Settings, ok};
use crate::automations::changed;
use crate::db::{Db, User, lock_server};
use crate::state::AppState;

pub(crate) mod leaderboard;

#[cfg(test)]
mod tests;

pub(crate) const UNKNOWN: &str = "Unknown automation";
const CREATOR_ONLY: &str = "Only the server creator can change this";
const NEEDS: &str = "You don't have every permission this automation uses";

fn counter_names(body: &Automation) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Trigger::CounterReached { counter, .. } = &body.trigger {
        names.insert(counter.clone());
    }
    for condition in validate::flatten(&body.conditions) {
        if let rchat_automation::model::Condition::Counter { name, .. } = condition {
            names.insert(name.clone());
        }
    }
    for action in &body.actions {
        match &action.kind {
            ActionKind::CounterAdd { name, .. } | ActionKind::CounterSet { name, .. } => {
                names.insert(name.clone());
            }
            _ => {}
        }
    }
    names
}

async fn check_counter_cap(
    state: &AppState,
    tx: &mut sqlx::AnyConnection,
    server: &str,
    replacing: Option<i64>,
    body: &Automation,
) -> Result<(), ApiError> {
    let mut names = counter_names(body);
    if names.is_empty() {
        return Ok(());
    }
    let rows = if let Some(id) = replacing {
        sqlx::query("SELECT body FROM automations WHERE server = $1 AND id <> $2")
            .bind(server)
            .bind(id)
            .fetch_all(&mut *tx)
            .await?
    } else {
        sqlx::query("SELECT body FROM automations WHERE server = $1")
            .bind(server)
            .fetch_all(&mut *tx)
            .await?
    };
    for row in rows {
        let json: String = row.try_get(0)?;
        if let Ok(existing) = serde_json::from_str::<Automation>(&json) {
            names.extend(counter_names(&existing));
        }
    }
    let max = state.limits.automation_counters_per_server.max(0) as usize;
    if names.len() > max {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!("A server can have at most {max} automation counters"),
            &rchat_settings::items::AUTOMATION_COUNTERS_PER_SERVER,
        ));
    }
    Ok(())
}

/// One automation of a server.
#[derive(Serialize, ToSchema)]
pub struct ServerAutomation {
    /// The automation's id in the server.
    pub id: i64,
    /// Its name, as in its body.
    pub name: String,
    /// Whether it runs, as in its body.
    pub enabled: bool,
    /// The kit that set it up (`role_panel`, `tickets`, `starboard` or `sticky`), if one did.
    pub kit: Option<String>,
    /// The automation: its trigger, conditions, actions, options and kit, as the shared rules
    /// read it. Channels and roles are ids, also those the reader can't view.
    #[schema(value_type = Object)]
    pub body: Automation,
    /// `ok`; `paused_owner` while its owner lacks a right it needs or is gone; `paused_rate`
    /// once it posted past its bucket (60 runs a minute, or a tenth of
    /// `AUTOMATION_RUNS_PER_MINUTE` when that is more) in each of five minutes in a row, until
    /// it is saved again; `invalid` when the shared rules refuse its body.
    pub status: String,
    /// Why it is paused.
    pub status_detail: Option<String>,
    /// Whose rights it runs with; empty while nobody owns it.
    pub owner: Option<String>,
    /// How many times it ran.
    pub runs: i64,
    /// When it last ran, in Unix seconds.
    pub last_run_at: Option<i64>,
    /// Who saved it first; empty for staff or a deleted account.
    pub created_by: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
    /// Who changed it last; empty for staff or a deleted account.
    pub updated_by: Option<String>,
    /// Unix seconds.
    pub updated_at: i64,
}

/// The automations of a server.
#[derive(Serialize, ToSchema)]
pub struct ServerAutomations {
    /// Every automation of the server. A server has at most `AUTOMATIONS_PER_SERVER`, so the
    /// list comes whole.
    pub automations: Vec<ServerAutomation>,
    /// Whether Pause all is on. Locked automations keep running while it is.
    pub paused: bool,
    /// Goes up by one on every change to the server's automations or to Pause all.
    pub version: i64,
    /// Who turned on "Give back roles when people rejoin", `null` while it is off. A member let
    /// in again within 30 days of leaving gets back the roles they had that this member may still
    /// give and that a member may get by their own act (no permissions beyond Mention everyone).
    pub role_memory: Option<String>,
}

/// An automation to save.
#[derive(Deserialize, ToSchema)]
pub struct NewAutomation {
    /// The automation: its name, trigger, conditions, actions, options and kit.
    #[schema(value_type = Object)]
    pub body: Automation,
}

/// What to change of an automation.
#[derive(Deserialize, ToSchema)]
pub struct AutomationChange {
    /// Turns it on or off.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Replaces it. You become its owner.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub body: Option<Automation>,
}

/// Whether every automation of the server is paused.
#[derive(Deserialize, ToSchema)]
pub struct PauseAutomations {
    /// Pause every automation of the server, or resume them.
    pub paused: bool,
}

/// An automation as a server keeps it.
struct Stored {
    row: ServerAutomation,
}

impl Stored {
    fn creator_only(&self) -> bool {
        self.row.body.options.locked || self.row.body.safety()
    }

    // Permissions and guard timing were checked before taking the server lock.
    // Bind those decisions to the body they covered, even for same-second edits.
    async fn unchanged(
        &self,
        conn: &mut sqlx::AnyConnection,
        on: &On<'_, Switch>,
        server: &str,
    ) -> Result<(), ApiError> {
        let now = one_of(conn, on, server, self.row.id).await?.row;
        if now.body != self.row.body || now.owner != self.row.owner {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "The automation changed. Reload it and try again.",
            ));
        }
        Ok(())
    }
}

const COLUMNS: &str = "id, name, enabled, kit, body, status, status_detail, owner, runs, last_run_at, created_by, created_at, updated_by, updated_at";

fn stored(r: &sqlx::any::AnyRow) -> Result<Stored, ApiError> {
    let body: String = r.try_get(4)?;
    Ok(Stored {
        row: ServerAutomation {
            id: r.try_get(0)?,
            name: r.try_get(1)?,
            enabled: r.try_get::<i64, _>(2)? != 0,
            kit: r.try_get(3)?,
            body: serde_json::from_str(&body).map_err(ApiError::internal)?,
            status: r.try_get(5)?,
            status_detail: r.try_get(6)?,
            owner: r.try_get(7)?,
            runs: r.try_get(8)?,
            last_run_at: r.try_get(9)?,
            created_by: r.try_get(10)?,
            created_at: r.try_get(11)?,
            updated_by: r.try_get(12)?,
            updated_at: r.try_get(13)?,
        },
    })
}

/// The automations of a server, read while the site has automations on.
async fn all_of<'e, E: sqlx::Executor<'e, Database = sqlx::Any>>(
    ex: E,
    _on: &On<'_, Switch>,
    server: &str,
) -> Result<Vec<Stored>, ApiError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM automations WHERE server = $1 ORDER BY id"
    )))
    .bind(server)
    .fetch_all(ex)
    .await?
    .iter()
    .map(stored)
    .collect()
}

async fn one_of<'e, E: sqlx::Executor<'e, Database = sqlx::Any>>(
    ex: E,
    _on: &On<'_, Switch>,
    server: &str,
    id: i64,
) -> Result<Stored, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM automations WHERE server = $1 AND id = $2"
    )))
    .bind(server)
    .bind(id)
    .fetch_optional(ex)
    .await?;
    match row {
        Some(r) => stored(&r),
        None => Err(missing(crate::api::access::Missing::Automation)),
    }
}

/// The server's Pause all switch and version.
async fn state_of<'e, E: sqlx::Executor<'e, Database = sqlx::Any>>(
    ex: E,
    server: &str,
) -> Result<(bool, i64), ApiError> {
    let r =
        sqlx::query("SELECT automations_paused, automations_version FROM servers WHERE name = $1")
            .bind(server)
            .fetch_one(ex)
            .await?;
    Ok((r.try_get::<i64, _>(0)? != 0, r.try_get(1)?))
}

/// The server, for a caller who manages its automations while the site has them on. Never the
/// built-in server.
async fn server(state: &AppState, user: &User, name: &str) -> Result<ServerAccess, ApiError> {
    let access = resolve_server(&state.db, name, Some(user), &Proof::none()).await?;
    guard_rchat(&state.db, access.name()).await?;
    Ok(access)
}

/// The decision that the caller may change a locked automation, or lock or unlock one: they made
/// the server, or nobody did (or the account is gone) and they hold Delete server. Only `creator`
/// makes one.
struct Creator(());

async fn creator(db: &Db, access: &ServerAccess, user: &User) -> Result<Creator, ApiError> {
    let made_by: Option<String> = sqlx::query("SELECT creator FROM servers WHERE name = $1")
        .bind(access.name())
        .fetch_one(db)
        .await?
        .try_get(0)?;
    match made_by {
        Some(name) if name == user.username => Ok(Creator(())),
        Some(_) => Err(ApiError::perm(CREATOR_ONLY, "creator")),
        None => match access.grant::<grants::DeleteServer>(db).await {
            Ok(_) => Ok(Creator(())),
            Err(_) => Err(ApiError::perm(CREATOR_ONLY, "creator")),
        },
    }
}

/// The creator's right when any of `locked` is set.
async fn creator_if(
    db: &Db,
    access: &ServerAccess,
    user: &User,
    locked: &[bool],
) -> Result<Option<Creator>, ApiError> {
    match locked.iter().any(|l| *l) {
        true => Ok(Some(creator(db, access, user).await?)),
        false => Ok(None),
    }
}

/// The caller's own bits as a member of the server: what an automation they own runs with.
async fn member_bits(db: &Db, access: &ServerAccess, user: &User) -> Result<Mask, ApiError> {
    Ok(access.member_perms(db, &user.username).await? as Mask)
}

/// The decision that the caller holds, as a member, every permission an automation's actions
/// need. Only `covers` makes one.
struct Covers(());

async fn covers(
    db: &Db,
    access: &ServerAccess,
    user: &User,
    a: &Automation,
) -> Result<Covers, ApiError> {
    match validate::check_needs(a, member_bits(db, access, user).await?).is_empty() {
        true => Ok(Covers(())),
        false => Err(ApiError::perm(NEEDS, "needs")),
    }
}

/// What a saved automation may name: the server's text and voice channels, its categories, its
/// roles with their bits, and the caller's member bits and viewable channels.
async fn refs_of(db: &Db, access: &ServerAccess, user: &User) -> Result<Refs, ApiError> {
    let channels: Vec<(i64, String)> =
        sqlx::query("SELECT id, kind FROM channels WHERE server = $1")
            .bind(access.name())
            .fetch_all(db)
            .await?
            .iter()
            .map(|r| Ok((r.try_get(0)?, r.try_get(1)?)))
            .collect::<sqlx::Result<_>>()?;
    let of = |kind: &str| -> BTreeSet<Id> {
        channels
            .iter()
            .filter(|(_, k)| k == kind)
            .map(|(id, _)| Id::Num(*id))
            .collect()
    };
    let categories: BTreeSet<Id> =
        sqlx::query("SELECT id FROM channel_categories WHERE server = $1")
            .bind(access.name())
            .fetch_all(db)
            .await?
            .iter()
            .map(|r| Ok(Id::Num(r.try_get(0)?)))
            .collect::<sqlx::Result<_>>()?;
    let roles: BTreeMap<Id, Mask> = sqlx::query("SELECT id, perms FROM roles WHERE server = $1")
        .bind(access.name())
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| Ok((Id::Num(r.try_get(0)?), r.try_get::<i64, _>(1)? as Mask)))
        .collect::<sqlx::Result<_>>()?;
    let rights = access.channel_rights(db).await?;
    Ok(Refs {
        text_channels: of("text"),
        voice_channels: of("voice"),
        categories,
        roles,
        owner_bits: member_bits(db, access, user).await?,
        views: channels
            .iter()
            .filter(|(id, _)| rights.shows(*id))
            .map(|(id, _)| Id::Num(*id))
            .collect(),
    })
}

fn problem(path: &str, reason: impl Serialize) -> Problem {
    Problem {
        path: path.to_string(),
        reason: serde_json::to_value(reason)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
    }
}

/// An automation the shared save check took, with what the server keeps of it. Only `check`
/// makes one.
struct Checked {
    body: Automation,
    events: i64,
    guard: bool,
}

/// The shared save check (`validate::check_save` with the instance's limits), and the instance's
/// profanity filter on the name, as for role names.
async fn check(
    state: &AppState,
    access: &ServerAccess,
    user: &User,
    body: Automation,
) -> Result<Checked, ApiError> {
    let db = &state.db;
    let caps = state.limits.automation_caps();
    let refs = refs_of(db, access, user).await?;
    let compiled = validate::check_save(&body, Saving::Hosted(&caps), &refs);
    let mut problems: Vec<Problem> = match &compiled {
        Ok(_) => Vec::new(),
        Err(list) => list.iter().map(|p| problem(&p.path, p.reason)).collect(),
    };
    if compiled.is_ok() {
        for (i, action) in body.actions.iter().enumerate() {
            if let ActionKind::WebhookOut { hook } = &action.kind {
                let valid = match hook {
                    Id::Num(id) => crate::db::webhooks::enabled_owner(
                        &mut *db.acquire().await?,
                        access.name(),
                        *id,
                    )
                    .await?
                    .is_some(),
                    _ => false,
                };
                if !valid {
                    problems.push(problem(
                        &format!("actions.{i}.hook"),
                        "unknown_outgoing_webhook",
                    ));
                }
            }
        }
    }
    if Settings::cached(db)
        .await
        .blocks(ProfanityTarget::RoleNames, &body.name)
    {
        problems.push(Problem {
            path: "name".into(),
            reason: "blocked".into(),
        });
    }
    match (compiled, problems.is_empty()) {
        (Ok(c), true) => Ok(Checked {
            events: i64::from(c.event),
            guard: c.guard,
            body,
        }),
        (_, _) => Err(ApiError::problems(
            "Fix the problems in the automation",
            "body",
            problems,
        )),
    }
}

fn kit_of(a: &Automation) -> Option<&'static str> {
    a.kit.as_ref().map(|k| k.name())
}

/// Bumps the server's version on the write's transaction.
async fn bump(conn: &mut sqlx::AnyConnection, server: &str) -> Result<i64, ApiError> {
    Ok(sqlx::query("UPDATE servers SET automations_version = automations_version + 1 WHERE name = $1 RETURNING automations_version")
        .bind(server)
        .fetch_one(conn)
        .await?
        .try_get(0)?)
}

/// The parts of a change the audit log keeps.
fn summary(before: &Automation, after: &Automation) -> Details {
    Details::new()
        .change("name", before.name.as_str(), after.name.as_str())
        .change("enabled", before.enabled, after.enabled)
        .change("locked", before.options.locked, after.options.locked)
        .change("trigger", before.trigger.name(), after.trigger.name())
        .change(
            "actions",
            before
                .actions
                .iter()
                .map(|x| x.kind.name())
                .collect::<Vec<_>>(),
            after
                .actions
                .iter()
                .map(|x| x.kind.name())
                .collect::<Vec<_>>(),
        )
}

/// List a server's automations
///
/// Returns every automation of the server with its status, owner and runs, and the server's
/// Pause all switch and version. A server has at most `AUTOMATIONS_PER_SERVER` automations, so
/// the list is not paged. Channels and roles in each body stay ids, also those the caller can't
/// view. Requires Manage automations. Answers 404 while the site has automations off. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/automations", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses((status = 200, description = "The server's automations", body = ServerAutomations),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or automations are off on this site", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn list_automations(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<ServerAutomations>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let automations = all_of(db, &on, manage.server()).await?;
    let (paused, version) = state_of(db, manage.server()).await?;
    let mut conn = db.acquire().await?;
    let role_memory = crate::automations::memory::owner_of(&mut conn, manage.server()).await?;
    Ok(Json(ServerAutomations {
        automations: automations.into_iter().map(|s| s.row).collect(),
        paused,
        version,
        role_memory,
    }))
}

/// Read an automation
///
/// Returns one automation of the server. Requires Manage automations. Answers 404 for an
/// automation the server doesn't have, and while the site has automations off. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/automations/{id}", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id")),
    responses((status = 200, description = "The automation", body = ServerAutomation),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn get_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<ServerAutomation>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    Ok(Json(one_of(db, &on, manage.server(), id).await?.row))
}

/// One run of an automation.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AutomationRun {
    /// Its id, newest highest.
    pub id: i64,
    /// Unix seconds.
    pub at: i64,
    /// `ok`, `skipped`, `paused`, `failed` or `expired`.
    pub outcome: String,
    /// What it did: `job` (`event`, `schedule`, ...), `event` (the event's key), `why` it was
    /// skipped, the actions `done` by `aid`, those `skipped` (`aid`, `why`, `target`), `errors`,
    /// why it `paused`, each condition's result (`conditions`: `type`, `met` `yes`, `no` or
    /// `unread`) and the first action left for `later`.
    #[schema(value_type = Object)]
    pub detail: serde_json::Value,
}

/// A page of an automation's runs.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct AutomationRuns {
    /// Newest first.
    pub runs: Vec<AutomationRun>,
    /// The `before` of the next page; `null` at the end.
    pub next: Option<i64>,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct RunsQuery {
    /// Runs older than this id; left out for the newest.
    pub before: Option<i64>,
    /// At most this many, 1 to 50 (50 by default).
    pub limit: Option<i64>,
}

const RUNS_PAGE: i64 = 50;

/// List an automation's runs
///
/// What the automation did each time it ran or was skipped, newest first, 50 at a time. The
/// last 100 runs are kept, for `AUTOMATION_RUNS_KEEP_DAYS` days. Requires Manage automations.
/// Answers 404 for an automation the server doesn't have, and while the site has automations
/// off. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/automations/{id}/runs", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id"),
           RunsQuery),
    responses((status = 200, description = "A page of its runs", body = AutomationRuns),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn list_runs(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
    axum::extract::Query(q): axum::extract::Query<RunsQuery>,
) -> Result<Json<AutomationRuns>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    one_of(db, &on, manage.server(), id).await?;
    let RunsQuery { before, limit } = q;
    let limit = limit.unwrap_or(RUNS_PAGE).clamp(1, RUNS_PAGE);
    let rows = sqlx::query("SELECT id, at, outcome, detail FROM automation_runs WHERE automation_id = $1 AND id < $2 ORDER BY id DESC LIMIT $3")
        .bind(id)
        .bind(before.unwrap_or(i64::MAX))
        .bind(limit + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > limit;
    let mut runs = Vec::with_capacity(rows.len());
    let mut expanded = std::collections::HashSet::new();
    for r in rows.iter().take(limit as usize) {
        let detail: String = r.try_get(3)?;
        let mut detail: serde_json::Value = serde_json::from_str(&detail).unwrap_or_default();
        if let Some(slots) = detail.get("cards").and_then(|c| c.as_array()) {
            let mut items = Vec::new();
            for slot in slots
                .iter()
                .filter_map(|v| v.as_i64())
                .filter(|v| expanded.insert(*v))
            {
                if let Some(row) = sqlx::query(
                    "SELECT count, ids FROM automation_cards WHERE automation_id=$1 AND id=$2",
                )
                .bind(id)
                .bind(slot)
                .fetch_optional(db)
                .await?
                {
                    let ids = serde_json::from_str::<Vec<String>>(&row.try_get::<String, _>(1)?)
                        .unwrap_or_default();
                    items.push(serde_json::json!({"slot":slot, "count":row.try_get::<i64,_>(0)?, "ids": ids}));
                }
            }
            if !items.is_empty() {
                detail["gathered"] = items.into();
            }
        }
        runs.push(AutomationRun {
            id: r.try_get(0)?,
            at: r.try_get(1)?,
            outcome: r.try_get(2)?,
            detail,
        });
    }
    let next = more.then(|| runs.last().map(|r| r.id)).flatten();
    Ok(Json(AutomationRuns { runs, next }))
}

/// An automation and an event to try it on.
#[derive(Deserialize, ToSchema)]
pub struct TryReq {
    /// The automation as it would be saved.
    #[schema(value_type = Object)]
    pub body: Automation,
    /// The event: `kind` (a trigger's name), `at` (unix seconds) and what its trigger and
    /// conditions read, such as `channel`, `member` (`name`), `content` (`text`), `emoji` or
    /// `role`. A member of the server has their roles and dates read as they are now; anyone
    /// else is a name only. `message` is passed over: the message is what `content` says.
    #[schema(value_type = Object)]
    pub event: rchat_automation::eval::Event,
}

/// One condition of a dry run.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DryCondition {
    /// The condition's `type`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `yes`, `no`, or `unread` for what the event doesn't hold.
    pub met: String,
}

/// One action of a dry run.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DryAction {
    /// The action's `aid`.
    pub aid: String,
    /// The action's `type`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Seconds after the run began.
    pub after: u32,
    /// The permissions you lack for it, by name; empty when you may run it.
    pub lacking: Vec<String>,
}

/// What an automation would do on an event.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DryRunBody {
    /// Whether it would run.
    pub fires: bool,
    /// Whether its trigger takes the event.
    pub trigger: bool,
    /// Each condition's result, in order; empty when the trigger stopped it first.
    pub conditions: Vec<DryCondition>,
    /// Each action in order when it would run; none otherwise.
    pub actions: Vec<DryAction>,
}

/// Try an automation
///
/// What an automation would do on an event, with nothing done: whether its trigger takes the
/// event, each condition's result, and each action with the permissions you lack for it, as the
/// automation's owner. The automation is checked as on save. Rate, duplicate and cooldown
/// conditions read only the event itself. Nothing is stored, sent or audited. Requires Manage
/// automations. Answers 404 while the site has automations off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/automations/test", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = TryReq,
    responses((status = 200, description = "What it would do", body = DryRunBody),
              (status = 400, description = "Problems with the automation, listed in `reason.problems`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or automations are off on this site", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn try_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<TryReq>,
) -> Result<Json<DryRunBody>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let TryReq { body, event } = req;
    let checked = check(&state, &access, &user, body).await?;
    let compiled = validate::validate(&checked.body, &state.limits.automation_caps())
        .map_err(|_| ApiError::invalid("Fix the problems in the automation", "body"))?;
    let ran = crate::automations::exec::dry_run(
        &state,
        manage.server(),
        &user.username,
        &checked.body,
        &compiled,
        event,
    )
    .await?;
    let rchat_automation::dry::DryRun { verdict, actions } = ran;
    Ok(Json(DryRunBody {
        fires: verdict.fires,
        trigger: verdict.trigger,
        conditions: verdict
            .conditions
            .into_iter()
            .map(|c| DryCondition {
                kind: c.name,
                met: met_name(c.met).to_string(),
            })
            .collect(),
        actions: actions
            .into_iter()
            .map(|a| DryAction {
                aid: a.aid,
                kind: a.kind,
                after: a.after,
                lacking: a.lacking,
            })
            .collect(),
    }))
}

fn met_name(m: rchat_automation::eval::Met) -> &'static str {
    match m {
        rchat_automation::eval::Met::Yes => "yes",
        rchat_automation::eval::Met::No => "no",
        rchat_automation::eval::Met::Unread => "unread",
    }
}

/// Create an automation
///
/// Saves a new automation. Every channel it names must be one of the server's that you can
/// view, every role one of its roles other than @everyone, and you must hold every permission
/// its actions need: you become its owner and it runs with your rights. Voice rooms
/// and feeds are refused. A staff action rate rule can only be managed by the server creator
/// or, when there is none, members with Delete server. A webhook action sends trigger metadata to an enabled
/// outgoing webhook subscribed to `automation.action` on this server. Counters use the server's bounded
/// counter quota. A locked automation
/// (`options.locked`) can be saved only by the server's creator, or with no creator by Delete
/// server holders. The name goes through the instance's profanity filter. Problems come back
/// together in `reason.problems`. At most `AUTOMATIONS_PER_SERVER` per server. Requires Manage
/// automations. Audited; emits `automations_changed`. Answers 404 while the site has
/// automations off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/automations", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = NewAutomation,
    responses((status = 200, description = "The saved automation", body = ServerAutomation),
              (status = 400, description = "Problems with the automation, listed in `reason.problems`, or the server has `AUTOMATIONS_PER_SERVER` automations (reason `limit`), or `These patterns are too slow` (the server's guards would take too long to check each message), with the slowest pattern in `reason.detail`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, `Only the server creator can change this`, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or automations are off on this site", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn create_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<NewAutomation>,
) -> Result<Json<ServerAutomation>, ApiError> {
    Box::pin(create(state, user, name, req.body)).await
}

async fn create(
    state: AppState,
    user: User,
    name: String,
    body: Automation,
) -> Result<Json<ServerAutomation>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let creator = creator_if(db, &access, &user, &[body.options.locked, body.safety()]).await?;
    let checked = check(&state, &access, &user, body).await?;
    crate::automations::guard::check_save(&state, manage.server(), None, &checked.body).await?;
    let saved = insert(&state, &on, &manage, creator.as_ref(), checked).await?;
    Ok(Json(saved))
}

async fn insert(
    state: &AppState,
    on: &On<'_, Switch>,
    manage: &grants::Granted<'_, grants::ManageAutomations>,
    _creator: Option<&Creator>,
    checked: Checked,
) -> Result<ServerAutomation, ApiError> {
    let server = manage.server();
    let actor = manage.actor();
    let now = state.clock.unix();
    let Checked {
        body,
        events,
        guard,
    } = checked;
    let json = serde_json::to_string(&body).map_err(ApiError::internal)?;
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let max = state.limits.automations_per_server;
    let count: i64 = sqlx::query("SELECT COUNT(*) FROM automations WHERE server = $1")
        .bind(server)
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
    if count >= max {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!("A server can have at most {max} automations"),
            &rchat_settings::items::AUTOMATIONS_PER_SERVER,
        ));
    }
    check_counter_cap(state, &mut tx, server, None, &body).await?;
    let id: i64 = sqlx::query("INSERT INTO automations(server, name, enabled, kit, body, events, guard, owner, status, created_by, created_at, updated_by, updated_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8, 'ok', $8, $9, $8, $9) RETURNING id")
        .bind(server)
        .bind(&body.name)
        .bind(i64::from(body.enabled))
        .bind(kit_of(&body))
        .bind(&json)
        .bind(events)
        .bind(i64::from(guard))
        .bind(actor.named())
        .bind(now)
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
    if guard {
        crate::automations::guard::timed(&mut tx, server).await?;
    }
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, actor, Action::AutomationCreate)
            .automation(id, &body.name)
            .details(
                Details::new()
                    .set("trigger", body.trigger.name())
                    .set("enabled", body.enabled)
                    .set("locked", body.options.locked),
            ),
    )
    .await?;
    let saved = one_of(&mut *tx, on, server, id).await?.row;
    tx.commit().await?;
    changed(state, server, version);
    Ok(saved)
}

/// Change an automation
///
/// Turns an automation on or off (`enabled`), or replaces it (`body`), which makes you its
/// owner. Turning one on or off needs every permission its actions need; a new body is checked
/// as on create. A locked automation can be changed only by the server's creator, or with no
/// creator by Delete server holders, and only they may lock or unlock one. Requires Manage
/// automations. Audited; emits `automations_changed`. Answers 404 while the site has
/// automations off. Strict rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/servers/{name}/automations/{id}", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id")),
    request_body = AutomationChange,
    responses((status = 200, description = "The automation", body = ServerAutomation),
              (status = 400, description = "Problems with the automation, listed in `reason.problems`, or `These patterns are too slow` (the server's guards would take too long to check each message), with the slowest pattern in `reason.detail`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations or a permission the automation uses, `Only the server creator can change this`, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 409, description = "The automation changed during this request", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn update_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<AutomationChange>,
) -> Result<Json<ServerAutomation>, ApiError> {
    Box::pin(update(state, user, name, id, req)).await
}

/// What a change does.
enum Change {
    Body(Box<Checked>),
    Enabled(bool, Covers),
}

async fn update(
    state: AppState,
    user: User,
    name: String,
    id: i64,
    req: AutomationChange,
) -> Result<Json<ServerAutomation>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let was = one_of(db, &on, manage.server(), id).await?;
    let change = match req {
        AutomationChange {
            body: Some(body), ..
        } => {
            let creator = creator_if(
                db,
                &access,
                &user,
                &[was.creator_only(), body.options.locked, body.safety()],
            )
            .await?;
            let checked = check(&state, &access, &user, body).await?;
            crate::automations::guard::check_save(&state, manage.server(), Some(id), &checked.body)
                .await?;
            (Change::Body(Box::new(checked)), creator)
        }
        AutomationChange {
            body: None,
            enabled: Some(enabled),
        } => {
            let creator = creator_if(db, &access, &user, &[was.creator_only()]).await?;
            let covers = covers(db, &access, &user, &was.row.body).await?;
            let on = Automation {
                enabled,
                ..was.row.body.clone()
            };
            crate::automations::guard::check_save(&state, manage.server(), Some(id), &on).await?;
            (Change::Enabled(enabled, covers), creator)
        }
        AutomationChange {
            body: None,
            enabled: None,
        } => return Ok(Json(was.row)),
    };
    let (change, creator) = change;
    let saved = write(&state, &on, &manage, creator.as_ref(), was, change).await?;
    Ok(Json(saved))
}

async fn write(
    state: &AppState,
    on: &On<'_, Switch>,
    manage: &grants::Granted<'_, grants::ManageAutomations>,
    _creator: Option<&Creator>,
    was: Stored,
    change: Change,
) -> Result<ServerAutomation, ApiError> {
    let server = manage.server();
    let actor = manage.actor();
    let now = state.clock.unix();
    let id = was.row.id;
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    was.unchanged(&mut tx, on, server).await?;
    let before = was.row.body;
    let after = match change {
        Change::Body(checked) => {
            let Checked {
                body,
                events,
                guard,
            } = *checked;
            check_counter_cap(state, &mut tx, server, Some(id), &body).await?;
            let json = serde_json::to_string(&body).map_err(ApiError::internal)?;
            sqlx::query("UPDATE automations SET name = $3, enabled = $4, kit = $5, body = $6, events = $7, guard = $8, owner = $9, status = 'ok', status_detail = NULL, updated_by = $9, updated_at = $10 WHERE server = $1 AND id = $2")
                .bind(server)
                .bind(id)
                .bind(&body.name)
                .bind(i64::from(body.enabled))
                .bind(kit_of(&body))
                .bind(&json)
                .bind(events)
                .bind(i64::from(guard))
                .bind(actor.named())
                .bind(now)
                .execute(&mut *tx)
                .await?;
            body
        }
        Change::Enabled(enabled, Covers(())) => {
            let body = Automation {
                enabled,
                ..before.clone()
            };
            let json = serde_json::to_string(&body).map_err(ApiError::internal)?;
            sqlx::query("UPDATE automations SET enabled = $3, body = $4, updated_by = $5, updated_at = $6 WHERE server = $1 AND id = $2")
                .bind(server)
                .bind(id)
                .bind(i64::from(enabled))
                .bind(&json)
                .bind(actor.named())
                .bind(now)
                .execute(&mut *tx)
                .await?;
            body
        }
    };
    if after.enabled && after.trigger.is_guard() {
        crate::automations::guard::timed(&mut tx, server).await?;
    }
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, actor, Action::AutomationUpdate)
            .automation(id, &after.name)
            .details(summary(&before, &after)),
    )
    .await?;
    let saved = one_of(&mut *tx, on, server, id).await?.row;
    tx.commit().await?;
    changed(state, server, version);
    Ok(saved)
}

/// Delete an automation
///
/// Removes an automation. Needs every permission its actions need. A locked automation can be
/// deleted only by the server's creator, or with no creator by Delete server holders. Requires
/// Manage automations. Audited; emits `automations_changed`. Answers 404 while the site has
/// automations off. Strict rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/servers/{name}/automations/{id}", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id")),
    responses((status = 200, description = "Deleted", body = OkResp),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations or a permission the automation uses, `Only the server creator can change this`, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 409, description = "The automation changed during this request", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn delete_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    Box::pin(delete(state, user, name, id)).await
}

async fn delete(
    state: AppState,
    user: User,
    name: String,
    id: i64,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let was = one_of(db, &on, manage.server(), id).await?;
    let creator = creator_if(db, &access, &user, &[was.creator_only()]).await?;
    let covers = covers(db, &access, &user, &was.row.body).await?;
    remove(&state, &on, &manage, creator.as_ref(), &covers, was).await?;
    Ok(ok())
}

async fn remove(
    state: &AppState,
    on: &On<'_, Switch>,
    manage: &grants::Granted<'_, grants::ManageAutomations>,
    _creator: Option<&Creator>,
    _covers: &Covers,
    was: Stored,
) -> Result<(), ApiError> {
    let server = manage.server();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    was.unchanged(&mut tx, on, server).await?;
    let gone = sqlx::query("DELETE FROM automations WHERE server = $1 AND id = $2")
        .bind(server)
        .bind(was.row.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if gone == 0 {
        return Err(missing(crate::api::access::Missing::Automation));
    }
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, manage.actor(), Action::AutomationDelete)
            .automation(was.row.id, &was.row.name)
            .details(Details::new().set("trigger", was.row.body.trigger.name())),
    )
    .await?;
    tx.commit().await?;
    changed(state, server, version);
    Ok(())
}

/// Take over an automation
///
/// Makes you the automation's owner, so it runs with your rights, and clears a pause for a
/// missing right. Needs every permission its actions need. A locked automation can be taken over
/// only by the server's creator, or with no creator by Delete server holders. Requires Manage
/// automations. Audited; emits `automations_changed`. Answers 404 while the site has
/// automations off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/automations/{id}/takeover", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id")),
    responses((status = 200, description = "The automation", body = ServerAutomation),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations or a permission the automation uses, `Only the server creator can change this`, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 409, description = "The automation changed during this request", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn take_over_automation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<ServerAutomation>, ApiError> {
    Box::pin(take_over(state, user, name, id)).await
}

async fn take_over(
    state: AppState,
    user: User,
    name: String,
    id: i64,
) -> Result<Json<ServerAutomation>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let was = one_of(db, &on, manage.server(), id).await?;
    let creator = creator_if(db, &access, &user, &[was.creator_only()]).await?;
    let covers = covers(db, &access, &user, &was.row.body).await?;
    let saved = own(&state, &on, &manage, creator.as_ref(), &covers, was).await?;
    Ok(Json(saved))
}

/// Post a role panel or giveaway
///
/// Posts a giveaway with its own entry deadline, or the automation's role panel in the channel its `post_panel` action names, its buttons or
/// menu from the panel, as the automation, and takes away the panel it posted there before. Needs
/// Manage automations and every permission the automation uses, and an automation that is on
/// with a giveaway or role panel; a locked one only for the server's creator, or with no creator Delete
/// server holders. The post counts against the automation's posting buckets. Answers 404 while
/// the site has automations off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/automations/{id}/post", tag = "Servers", operation_id = "post_role_panel",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = i64, Path, description = "Automation id")),
    responses((status = 200, description = "Posted, or queued when it took longer", body = OkResp),
              (status = 400, description = "`This automation has no role panel to post`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations or a permission the automation uses, `Only the server creator can change this`, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, `Unknown automation`, or automations are off on this site", body = ApiErrorBody),
              (status = 409, description = "The automation changed during this request", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn post_role_panel(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let was = one_of(db, &on, manage.server(), id).await?;
    let creator = creator_if(db, &access, &user, &[was.creator_only()]).await?;
    let covers = covers(db, &access, &user, &was.row.body).await?;
    Box::pin(queue_panel(
        &state,
        &on,
        &manage,
        creator.as_ref(),
        &covers,
        was,
    ))
    .await?;
    Ok(ok())
}

/// Queues the post of `was`'s role panel in the `Panel` phase and runs it at once, as the
/// decisions that the caller manages automations, may change it and holds what it uses allow.
async fn queue_panel(
    state: &AppState,
    on: &On<'_, Switch>,
    manage: &grants::Granted<'_, grants::ManageAutomations>,
    _creator: Option<&Creator>,
    _covers: &Covers,
    was: Stored,
) -> Result<(), ApiError> {
    let body = &was.row.body;
    let id = was.row.id;
    let panel = matches!(
        body.kit,
        Some(rchat_automation::model::Kit::RolePanel { .. })
    ) && body.actions.iter().any(|a| {
        matches!(
            a.kind,
            rchat_automation::model::ActionKind::PostPanel { .. }
        )
    });
    let giveaway = matches!(
        body.kit,
        Some(rchat_automation::model::Kit::Giveaway { .. })
    ) && body
        .actions
        .iter()
        .any(|a| matches!(a.kind, rchat_automation::model::ActionKind::PostGiveaway));
    if (!panel && !giveaway) || !was.row.enabled {
        return Err(ApiError::invalid(
            "This automation has no role panel to post",
            "id",
        ));
    }
    let server = manage.server();
    let mut conn = state.db.begin().await?;
    lock_server(&mut conn, server).await?;
    was.unchanged(&mut conn, on, server).await?;
    let now = crate::db::db_now(&mut conn).await?;
    if matches!(&body.kit, Some(rchat_automation::model::Kit::Giveaway { ends_at, .. }) if *ends_at <= now)
    {
        return Err(ApiError::invalid("Choose a future end time", "kit.ends_at"));
    }
    let key = format!("panel:{id}:{}", state.clock.unix_ms());
    let ev = rchat_automation::eval::Event {
        kind: "panel".into(),
        at: now,
        ..rchat_automation::eval::Event::default()
    };
    let payload = serde_json::json!({
        "key": key,
        "guard": crate::automations::exec::Phase::PANEL,
        "event": ev,
    });
    let job = crate::automations::queue::insert_id(
        &mut conn,
        &crate::automations::queue::NewJob {
            server: Some(server),
            username: None,
            automation: Some(id),
            kind: crate::automations::queue::Kind::Event,
            payload: &payload,
            cause: &crate::automations::queue::Cause::none(),
            due_at: now,
            dedupe: Some(&format!("{id}:{key}")),
        },
        now,
    )
    .await?;
    conn.commit().await?;
    crate::automations::press::settle_jobs(state, job.as_slice()).await;
    Ok(())
}

async fn own(
    state: &AppState,
    on: &On<'_, Switch>,
    manage: &grants::Granted<'_, grants::ManageAutomations>,
    _creator: Option<&Creator>,
    _covers: &Covers,
    was: Stored,
) -> Result<ServerAutomation, ApiError> {
    let server = manage.server();
    let actor = manage.actor();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    was.unchanged(&mut tx, on, server).await?;
    sqlx::query("UPDATE automations SET owner = $3, status = 'ok', status_detail = NULL, updated_by = $3, updated_at = $4 WHERE server = $1 AND id = $2")
        .bind(server)
        .bind(was.row.id)
        .bind(actor.named())
        .bind(state.clock.unix())
        .execute(&mut *tx)
        .await?;
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, actor, Action::AutomationTakeover)
            .automation(was.row.id, &was.row.name)
            .details(Details::new().change("owner", was.row.owner.as_deref(), actor.named())),
    )
    .await?;
    let saved = one_of(&mut *tx, on, server, was.row.id).await?.row;
    tx.commit().await?;
    changed(state, server, version);
    Ok(saved)
}

/// Pause all automations
///
/// Pauses or resumes every automation of the server at once. Locked automations keep running
/// while it is on. Requires Manage automations. Audited; emits `automations_changed`. Answers
/// 404 while the site has automations off. Strict rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/servers/{name}/automations/paused", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = PauseAutomations,
    responses((status = 200, description = "The server's automations", body = ServerAutomations),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or automations are off on this site", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn pause_automations(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<PauseAutomations>,
) -> Result<Json<ServerAutomations>, ApiError> {
    Box::pin(pause(state, user, name, req.paused)).await
}

async fn pause(
    state: AppState,
    user: User,
    name: String,
    paused: bool,
) -> Result<Json<ServerAutomations>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let server = manage.server();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let (was, _) = state_of(&mut *tx, server).await?;
    sqlx::query("UPDATE servers SET automations_paused = $2 WHERE name = $1")
        .bind(server)
        .bind(i64::from(paused))
        .execute(&mut *tx)
        .await?;
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, manage.actor(), Action::AutomationPauseAll)
            .details(Details::new().change("paused", was, paused)),
    )
    .await?;
    let automations = all_of(&mut *tx, &on, server).await?;
    let role_memory = crate::automations::memory::owner_of(&mut tx, server).await?;
    tx.commit().await?;
    changed(&state, server, version);
    Ok(Json(ServerAutomations {
        automations: automations.into_iter().map(|s| s.row).collect(),
        paused,
        version,
        role_memory,
    }))
}

/// Whether to give back roles when people rejoin.
#[derive(Deserialize, ToSchema)]
pub struct RoleMemoryReq {
    /// On: you become its owner.
    pub on: bool,
}

/// Give back roles when people rejoin
///
/// Turns role memory on or off. While it is on, the roles of a member whose membership ends are
/// kept 30 days; when they are let in again they get back those you may still give that a member
/// may get by their own act (no permissions beyond Mention everyone), so moderator roles are never
/// handed back on their own. You become its owner. Requires Manage automations and Manage admins.
/// Audited; emits `automations_changed`. Answers 404 while the site has automations off. Strict
/// rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/servers/{name}/role_memory", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = RoleMemoryReq,
    responses((status = 200, description = "The server's automations", body = ServerAutomations),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations or Manage admins, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or automations are off on this site", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn set_role_memory(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<RoleMemoryReq>,
) -> Result<Json<ServerAutomations>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    let _admins = access.grant::<grants::ManageAdmins>(db).await?;
    let server = manage.server();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let was = crate::automations::memory::owner_of(&mut tx, server).await?;
    let owner = req.on.then(|| user.username.clone());
    sqlx::query("UPDATE servers SET role_memory_by = $2 WHERE name = $1")
        .bind(server)
        .bind(owner.as_deref())
        .execute(&mut *tx)
        .await?;
    let version = bump(&mut tx, server).await?;
    audit::record(
        &mut tx,
        Entry::new(server, manage.actor(), Action::RoleMemory).details(Details::new().change(
            "on",
            was.is_some(),
            req.on,
        )),
    )
    .await?;
    let (paused, _) = state_of(&mut *tx, server).await?;
    let automations = all_of(&mut *tx, &on, server).await?;
    tx.commit().await?;
    changed(&state, server, version);
    Ok(Json(ServerAutomations {
        automations: automations.into_iter().map(|s| s.row).collect(),
        paused,
        version,
        role_memory: owner,
    }))
}
