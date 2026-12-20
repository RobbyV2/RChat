//! Public leaderboard rows, per-member visibility and the manager's counter view.

use axum::Json;
use axum::extract::{Path, Query, State};
use rchat_automation::{counters, levels};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::server;
use crate::api::access::grants;
use crate::api::access::members::{Roster, SERVER_HIDDEN, refusal};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, ok};
use crate::api::{SettingsExt as _, cursor_int, decode_cursor, encode_cursor};
use crate::state::AppState;
use rchat_settings::features::Automations as Switch;

/// One member's standing for a public counter.
#[derive(Debug, Serialize, ToSchema)]
pub struct LeaderboardEntry {
    /// Account name of the ranked member.
    pub username: String,
    /// Current value of the counter.
    pub value: i64,
    /// Position starting at one, with ties ordered by username.
    pub rank: i64,
    /// Only XP has levels.
    pub level: Option<u32>,
}

/// A page of public standings and the requesting member's position.
#[derive(Debug, Serialize, ToSchema)]
pub struct Leaderboard {
    /// Counter used for this ranking.
    pub counter: String,
    /// Available public counters, including the requested one.
    pub counters: Vec<String>,
    /// Up to 50 visible members in rank order.
    pub entries: Vec<LeaderboardEntry>,
    /// The caller's rank even when off this page, or the rank they would have if shown.
    pub me: Option<LeaderboardEntry>,
    /// Whether the requesting member has hidden their own standings.
    pub hidden: bool,
    /// Cursor for the next page, absent on the last page.
    pub next: Option<String>,
}

#[derive(Default, Deserialize, utoipa::IntoParams)]
pub struct LeaderboardQuery {
    /// Public counter to rank, default xp.
    pub counter: Option<String>,
    /// The preceding page's next cursor.
    pub cursor: Option<String>,
}

/// The caller's visibility on all leaderboards in this server.
#[derive(Deserialize, ToSchema)]
pub struct LeaderboardHidden {
    /// True to omit this member from public standings.
    pub hidden: bool,
}

/// A member's current automation counter, visible to automation managers.
#[derive(Debug, Serialize, ToSchema)]
pub struct MemberCounter {
    /// Name assigned to the counter by an automation.
    pub name: String,
    /// Current count after expired strikes have been removed.
    pub value: i64,
}

/// List a server leaderboard
///
/// Admitted members who can view the member list see up to 50 visible members. Equal values
/// are ordered by username. Warnings and strikes are restricted to the manager's view.
#[utoipa::path(get, path = "/api/v1/servers/{name}/leaderboard", tag = "Servers",
    params(("name" = String, Path, description = "Server name"), LeaderboardQuery),
    responses((status = 200, description = "A page of ranked members", body = Leaderboard),
              (status = 400, description = "Invalid cursor or counter", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Member list hidden", body = ApiErrorBody),
              (status = 404, description = "No access or automations are off", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_leaderboard(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(q): Query<LeaderboardQuery>,
) -> Result<Json<Leaderboard>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    access.member()?;
    let settings = Settings::cached(db).await;
    access.switches(&settings).on::<Switch>()?;
    let list = match access.member_list(db, &settings).await? {
        Roster::Shown(list) => list,
        Roster::Hidden(why) => {
            return Err(refusal(why, access.lite())
                .unwrap_or_else(|| ApiError::perm(SERVER_HIDDEN, "ViewMembers")));
        }
    };
    let server = list.server();
    let counter = q.counter.unwrap_or_else(|| "xp".into());
    if counter.is_empty()
        || counter.len() > 32
        || !counter
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || matches!(counter.as_str(), "warnings" | "strikes")
    {
        return Err(ApiError::invalid("Invalid public counter", "counter"));
    }
    let cursor = match q.cursor {
        Some(raw) => {
            let parts = decode_cursor(&raw, 2)?;
            let at = cursor_int(&parts[1])?;
            if parts[0] != counter || !(0..=i64::MAX - 51).contains(&at) {
                return Err(ApiError::invalid("Invalid cursor", "cursor"));
            }
            at
        }
        None => 0,
    };
    let own = sqlx::query("SELECT m.leaderboard_hidden, c.value FROM members m LEFT JOIN automation_counters c ON c.server=m.server AND c.target=m.username AND c.name=$3 WHERE m.server=$1 AND m.username=$2 AND m.gate=0")
        .bind(server).bind(&user.username).bind(&counter).fetch_optional(db).await?.ok_or_else(|| access.gone())?;
    let hidden = own.try_get::<i64, _>(0)? != 0;
    let entry = |username, value, rank| LeaderboardEntry {
        username,
        value,
        rank,
        level: (counter == "xp").then(|| levels::level(value)),
    };
    let me = if let Some(value) = own.try_get::<Option<i64>, _>(1)? {
        let ahead: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM automation_counters c JOIN members m ON m.server=c.server AND m.username=c.target WHERE c.server=$1 AND c.name=$2 AND m.gate=0 AND m.leaderboard_hidden=0 AND (c.value>$3 OR (c.value=$3 AND c.target<$4))")
            .bind(server).bind(&counter).bind(value).bind(&user.username).fetch_one(db).await?;
        Some(entry(user.username.clone(), value, ahead + 1))
    } else {
        None
    };
    let rows = sqlx::query("SELECT c.target, c.value FROM automation_counters c JOIN members m ON m.server=c.server AND m.username=c.target WHERE c.server=$1 AND c.name=$2 AND m.gate=0 AND m.leaderboard_hidden=0 ORDER BY c.value DESC, c.target LIMIT 51 OFFSET $3")
        .bind(server).bind(&counter).bind(cursor).fetch_all(db).await?;
    let mut entries = Vec::new();
    for (i, row) in rows.iter().take(50).enumerate() {
        entries.push(entry(
            row.try_get(0)?,
            row.try_get(1)?,
            cursor + i as i64 + 1,
        ));
    }
    let next = (rows.len() > 50).then(|| encode_cursor(&[&counter, &(cursor + 50).to_string()]));
    let mut counters = sqlx::query_scalar::<_, String>("SELECT DISTINCT c.name FROM automation_counters c JOIN members m ON m.server=c.server AND m.username=c.target WHERE c.server=$1 AND m.gate=0 AND m.leaderboard_hidden=0 AND c.name NOT IN ('warnings','strikes') ORDER BY c.name")
        .bind(server).fetch_all(db).await?;
    if !counters.contains(&counter) {
        counters.push(counter.clone());
    }
    Ok(Json(Leaderboard {
        counter,
        counters,
        entries,
        me,
        hidden,
        next,
    }))
}

/// Hide or show yourself on every leaderboard in this server
///
/// A member can choose visibility before earning their first point.
#[utoipa::path(put, path = "/api/v1/servers/{name}/leaderboard/hidden", tag = "Servers",
    params(("name" = String, Path, description = "Server name")), request_body = LeaderboardHidden,
    responses((status = 200, description = "Visibility updated", body = OkResp),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 404, description = "No access or automations are off", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn set_leaderboard_hidden(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(input): Json<LeaderboardHidden>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    access.member()?;
    access
        .switches(&Settings::cached(db).await)
        .on::<Switch>()?;
    let result = sqlx::query(
        "UPDATE members SET leaderboard_hidden=$1 WHERE server=$2 AND username=$3 AND gate=0",
    )
    .bind(i64::from(input.hidden))
    .bind(access.name())
    .bind(&user.username)
    .execute(db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(access.gone());
    }
    Ok(ok())
}

/// Read a member's automation counters
///
/// Requires Manage automations. Includes private moderation counters.
#[utoipa::path(get, path = "/api/v1/servers/{name}/members/{username}/counters", tag = "Servers",
    params(("name" = String, Path, description = "Server name"), ("username" = String, Path, description = "Member username")),
    responses((status = 200, description = "The member's counters", body = [MemberCounter]),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations", body = ApiErrorBody),
              (status = 404, description = "No access or automations are off", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn member_counters(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
) -> Result<Json<Vec<MemberCounter>>, ApiError> {
    let db = &state.db;
    let access = server(&state, &user, &name).await?;
    access
        .switches(&Settings::cached(db).await)
        .on::<Switch>()?;
    let manage = access.grant::<grants::ManageAutomations>(db).await?;
    if !access.member_in(db, &username).await? {
        return Err(access.gone());
    }
    let now = crate::db::now();
    let mut values = Vec::new();
    for row in sqlx::query("SELECT name, value, window_hits FROM automation_counters WHERE server=$1 AND target=$2 ORDER BY name")
        .bind(manage.server()).bind(&username).fetch_all(db).await? {
        let name = row.try_get::<String,_>(0)?;
        let hits: Vec<i64> = serde_json::from_str(&row.try_get::<String, _>(2)?).unwrap_or_default();
        let value = counters::current(&name, row.try_get(1)?, &hits, now);
        values.push(MemberCounter { name, value });
    }
    Ok(Json(values))
}
