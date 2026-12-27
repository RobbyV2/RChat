use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::not_found;
use crate::api::forum::config::forum_channel;
use crate::api::{ApiError, Authed, OkResp};
use crate::db::now;
use crate::state::AppState;

const CHANNEL_MODERATORS_MAX: i64 = 50;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(description = "A user or role granted moderator access to a hosted forum.")]
pub struct ModeratorEntry {
    /// Subject identifier in the form `u:username` or `r:role id`.
    pub subject: String,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct ModeratorSubject {
    pub subject: String,
}

fn valid_subject(subject: &str) -> bool {
    let Some((kind, value)) = subject.split_once(':') else {
        return false;
    };
    matches!(kind, "u" | "r") && !value.is_empty() && value.len() <= 128
}

#[utoipa::path(
    get,
    path = "/api/v1/channels/{id}/moderators",
    operation_id = "forum_moderators_list",
    summary = "List forum moderators",
    description = "List the user and role subjects that moderate a hosted forum.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id")),
    responses((status = 200, description = "The forum moderator subjects", body = [ModeratorEntry])),
    security(("bearer" = []))
)]
pub async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<Vec<ModeratorEntry>>, ApiError> {
    forum_channel(&state.db, id, &user).await?;
    let rows = sqlx::query(
        "SELECT subject FROM channel_moderators WHERE channel_id = $1 ORDER BY subject",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                Ok(ModeratorEntry {
                    subject: row.try_get(0)?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?,
    ))
}

#[utoipa::path(
    put,
    path = "/api/v1/channels/{id}/moderators/{subject}",
    operation_id = "forum_moderators_add",
    summary = "Add a forum moderator",
    description = "Grant a user or role moderator access to a hosted forum.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id"), ("subject" = String, Path, description = "u:username or r:role id")),
    responses((status = 200, description = "The moderator was added", body = OkResp)),
    security(("bearer" = []))
)]
pub async fn add(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, subject)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = forum_channel(&state.db, id, &user).await?;
    if !valid_subject(&subject) {
        return Err(ApiError::invalid("Invalid moderator subject", "subject"));
    }
    channel.manage(&state.db).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_moderators WHERE channel_id = $1 AND subject <> $2",
    )
    .bind(id)
    .bind(&subject)
    .fetch_one(&state.db)
    .await?;
    if count >= CHANNEL_MODERATORS_MAX {
        return Err(ApiError::invalid(
            "This forum has too many moderators",
            "subject",
        ));
    }
    let account_since = if let Some(username) = subject.strip_prefix("u:") {
        if !channel.server().member_in(&state.db, username).await? {
            return Err(not_found());
        }
        let row = sqlx::query("SELECT created_at FROM users WHERE username = $1")
            .bind(username)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(not_found)?;
        Some(row.try_get::<i64, _>(0)?)
    } else {
        let role = subject
            .strip_prefix("r:")
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or_else(|| ApiError::invalid("Invalid moderator subject", "subject"))?;
        sqlx::query("SELECT 1 FROM roles WHERE id = $1 AND server = $2")
            .bind(role)
            .bind(channel.server().name())
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(not_found)?;
        None
    };
    sqlx::query("INSERT INTO channel_moderators(channel_id, subject, account_since, added_by, created_at) VALUES($1,$2,$3,$4,$5) ON CONFLICT(channel_id, subject) DO UPDATE SET account_since = excluded.account_since, added_by = excluded.added_by")
        .bind(id)
        .bind(&subject)
        .bind(account_since)
        .bind(&user.username)
        .bind(now())
        .execute(&state.db)
        .await?;
    Ok(crate::api::ok())
}

#[utoipa::path(
    delete,
    path = "/api/v1/channels/{id}/moderators/{subject}",
    operation_id = "forum_moderators_remove",
    summary = "Remove a forum moderator",
    description = "Remove a user or role from the hosted forum moderator list.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id"), ("subject" = String, Path, description = "u:username or r:role id")),
    responses((status = 200, description = "The moderator was removed", body = OkResp)),
    security(("bearer" = []))
)]
pub async fn remove(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, subject)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = forum_channel(&state.db, id, &user).await?;
    if !valid_subject(&subject) {
        return Err(ApiError::invalid("Invalid moderator subject", "subject"));
    }
    channel.manage(&state.db).await?;
    let changed =
        sqlx::query("DELETE FROM channel_moderators WHERE channel_id = $1 AND subject = $2")
            .bind(id)
            .bind(subject)
            .execute(&state.db)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(not_found());
    }
    Ok(crate::api::ok())
}
