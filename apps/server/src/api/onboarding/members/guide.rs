//! Sidebar choices and the guide are personal preferences. They never grant channel access.
use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use rchat_automation::model::Id;
use rchat_automation::onboarding::{Answers, Gate, Onboarding, TodoKind, Welcome, answer_roles};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{Kept, MyOnboarding, config_of, json, member_in, mine, parsed, stored_gate};
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::lock_server;
use crate::state::AppState;

/// Whether the sidebar shows every channel the member can view or only their picks.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMode {
    #[default]
    All,
    Picked,
}

/// Apply explicit choices last, including removals of defaults and answer channels.
/// Recomputing the starting set lets later answers and server edits take effect.
pub(super) async fn picked(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    config: &Onboarding,
    answers: &Answers,
) -> sqlx::Result<Vec<i64>> {
    if !config.enabled {
        return Ok(Vec::new());
    }
    let mut ids = BTreeSet::new();
    let mut add = |channels: &[Id]| {
        for id in channels {
            if let Id::Num(id) = id {
                ids.insert(*id);
            }
        }
    };
    add(&config.default_channels);
    for q in &config.questions {
        if let Some(chosen) = answers.get(&q.id) {
            for option in q.options.iter().filter(|o| chosen.contains(&o.id)) {
                add(&option.channels);
            }
        }
    }
    for row in sqlx::query(
        "SELECT channel_id, shown FROM member_channels WHERE server = $1 AND username = $2",
    )
    .bind(server)
    .bind(username)
    .fetch_all(&mut *conn)
    .await?
    {
        let id: i64 = row.try_get(0)?;
        if row.try_get::<i64, _>(1)? == 0 {
            ids.remove(&id);
        } else {
            ids.insert(id);
        }
    }
    Ok(ids.into_iter().collect())
}

pub(super) fn welcome_due(c: &Onboarding, gate: Gate, kept: &Kept) -> bool {
    c.enabled
        && gate == Gate::In
        && !kept.grandfathered
        && kept.welcome_seen_at.is_none()
        && c.welcome != Welcome::default()
}

/// Only custom to-dos can be checked by the member. The rest follow their activity.
pub(super) async fn completed(
    conn: &mut AnyConnection,
    username: &str,
    config: &Onboarding,
    kept: &Kept,
) -> sqlx::Result<Vec<String>> {
    let mut done = Vec::new();
    for todo in &config.welcome.todos {
        let met = match (&todo.kind, &todo.channel) {
            (TodoKind::Custom, _) => kept.todos.contains(&todo.id),
            (TodoKind::PickRoles, _) => !answer_roles(config, &kept.answers).is_empty(),
            (TodoKind::ReadChannel, Some(Id::Num(id))) => {
                sqlx::query("SELECT 1 FROM read_state WHERE username = $1 AND scope = $2 AND last_read > 0")
                    .bind(username).bind(format!("c{id}")).fetch_optional(&mut *conn).await?.is_some()
            }
            (TodoKind::PostIn, Some(Id::Num(id))) => {
                sqlx::query("SELECT 1 FROM messages WHERE channel_id = $1 AND author = $2 AND kind = 'user' LIMIT 1")
                    .bind(*id).bind(username).fetch_optional(&mut *conn).await?.is_some()
            }
            _ => false,
        };
        if met {
            done.push(todo.id.clone());
        }
    }
    Ok(done)
}

/// Body of `PUT /servers/{name}/onboarding/channels`.
#[derive(Deserialize, ToSchema)]
pub struct ChannelPicks {
    /// Show all channels or use the picked list.
    pub mode: ChannelMode,
    /// Viewable channel ids to add.
    #[serde(default)]
    pub show: Vec<i64>,
    /// Viewable channel ids to remove, including defaults.
    #[serde(default)]
    pub hide: Vec<i64>,
}

enum Change {
    Channels(ChannelPicks),
    Welcome,
    Todo(String),
}

/// Save a member's channel list
///
/// Changes the sidebar mode and adds or removes channels from the picked list. An id outside
/// the caller's view is refused like an unknown id. Showing all channels preserves the picks.
/// Members only. General rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/servers/{name}/onboarding/channels", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = ChannelPicks,
    responses((status = 200, description = "Updated sidebar choices", body = MyOnboarding),
              (status = 400, description = "Unknown channel or conflicting choices", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not admitted", body = ApiErrorBody),
              (status = 404, description = "No access to the server or onboarding", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn pick_channels(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<ChannelPicks>,
) -> Result<Json<MyOnboarding>, ApiError> {
    update(&state, &user, &name, Change::Channels(req)).await
}

/// Record the first view of the server guide
///
/// The client calls this when the member opens the welcome screen. Further views keep the
/// original time. Members only. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/welcome", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses((status = 200, description = "Current guide progress", body = MyOnboarding),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not admitted", body = ApiErrorBody),
              (status = 404, description = "No access to the server or onboarding", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn see_welcome(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<MyOnboarding>, ApiError> {
    update(&state, &user, &name, Change::Welcome).await
}

/// Complete a custom guide to-do
///
/// Marks a custom item done once. The built-in items come from the member's activity and
/// cannot be marked manually. Members only. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/todos/{id}", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("id" = String, Path, description = "Custom to-do id in the current guide")),
    responses((status = 200, description = "Updated guide progress", body = MyOnboarding),
              (status = 400, description = "No such custom to-do", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not admitted", body = ApiErrorBody),
              (status = 404, description = "No access to the server or onboarding", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn complete_todo(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<MyOnboarding>, ApiError> {
    update(&state, &user, &name, Change::Todo(id)).await
}

async fn update(
    state: &AppState,
    user: &crate::db::User,
    name: &str,
    change: Change,
) -> Result<Json<MyOnboarding>, ApiError> {
    let db = &state.db;
    let (access, _) = member_in(state, user, name).await?;
    let server = access.name();
    let username = &user.username;
    let now = state.clock.unix();
    if let Change::Channels(req) = &change {
        let rights = access.channel_rights(db).await?;
        let mut seen = BTreeSet::new();
        for id in req.show.iter().chain(&req.hide) {
            if !rights.shows(*id) {
                return Err(ApiError::invalid("Unknown channel", "channels"));
            }
            if !seen.insert(id) {
                return Err(ApiError::invalid("Choose each channel once", "channels"));
            }
        }
    }
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let Some((config, _)) = config_of(&mut tx, server).await? else {
        return Err(crate::api::access::not_found());
    };
    if stored_gate(&mut tx, server, username).await? != Gate::In {
        return Err(ApiError::perm("Finish joining this server first", "member"));
    }
    sqlx::query("INSERT INTO member_onboarding(server, username, grandfathered, created_at) VALUES($1, $2, 1, $3) ON CONFLICT(server, username) DO NOTHING")
        .bind(server).bind(username).bind(now).execute(&mut *tx).await?;
    match change {
        Change::Channels(req) => {
            let mode = match req.mode {
                ChannelMode::All => "all",
                ChannelMode::Picked => "picked",
            };
            sqlx::query("UPDATE member_onboarding SET channel_mode = $3 WHERE server = $1 AND username = $2")
                .bind(server).bind(username).bind(mode).execute(&mut *tx).await?;
            for (ids, shown) in [(req.show, 1i64), (req.hide, 0i64)] {
                for id in ids {
                    sqlx::query("INSERT INTO member_channels(server, username, channel_id, shown) VALUES($1, $2, $3, $4) ON CONFLICT(server, username, channel_id) DO UPDATE SET shown = excluded.shown")
                        .bind(server).bind(username).bind(id).bind(shown).execute(&mut *tx).await?;
                }
            }
        }
        Change::Welcome => {
            sqlx::query("UPDATE member_onboarding SET welcome_seen_at = COALESCE(welcome_seen_at, $3) WHERE server = $1 AND username = $2")
                .bind(server).bind(username).bind(now).execute(&mut *tx).await?;
        }
        Change::Todo(id) => {
            let custom = |id: &str| {
                config
                    .welcome
                    .todos
                    .iter()
                    .any(|t| t.id == id && t.kind == TodoKind::Custom)
            };
            if !custom(&id) {
                return Err(ApiError::invalid("Unknown custom to-do", "id"));
            }
            let stored = sqlx::query_scalar(
                "SELECT todos FROM member_onboarding WHERE server = $1 AND username = $2",
            )
            .bind(server)
            .bind(username)
            .fetch_one(&mut *tx)
            .await?;
            let mut done: Vec<String> = parsed(Some(stored)).unwrap_or_default();
            done.retain(|key| custom(key));
            if !done.contains(&id) {
                done.push(id);
            }
            sqlx::query(
                "UPDATE member_onboarding SET todos = $3 WHERE server = $1 AND username = $2",
            )
            .bind(server)
            .bind(username)
            .bind(json(&done))
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    mine(db, &access, &config, username, now).await.map(Json)
}
