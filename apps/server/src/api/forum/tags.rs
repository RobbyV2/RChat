use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::not_found;
use crate::api::forum::config::forum_channel;
use crate::api::{ApiError, Authed, OkResp};
use crate::db::{Db, now};
use crate::state::AppState;

pub const FORUM_TAGS_MAX: i64 = 50;

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[schema(description = "A tag configured for a hosted forum.")]
pub struct ForumTag {
    /// Stable tag id.
    pub id: i64,
    /// Display name of the tag.
    pub name: String,
    /// Optional emoji displayed with the tag.
    pub emoji: Option<String>,
    /// Optional CSS color for the tag.
    pub color: Option<String>,
    /// Whether moderators must approve use of this tag.
    pub moderated: bool,
    /// Ordering position of the tag in the forum.
    pub position: i64,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(description = "Fields used to create a hosted forum tag.")]
pub struct NewTag {
    /// Tag display name.
    pub name: String,
    /// Optional emoji displayed with the tag.
    pub emoji: Option<String>,
    /// Optional CSS color for the tag.
    pub color: Option<String>,
    #[serde(default)]
    /// Whether moderators must approve use of this tag.
    pub moderated: bool,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(description = "Fields that may be changed on a hosted forum tag.")]
pub struct PatchTag {
    /// Replacement tag display name.
    pub name: Option<String>,
    /// Replacement emoji, or null to clear it.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    pub emoji: Option<Option<String>>,
    /// Replacement CSS color, or null to clear it.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    pub color: Option<Option<String>>,
    /// Replacement moderation requirement.
    pub moderated: Option<bool>,
    /// Replacement ordering position.
    pub position: Option<i64>,
}

pub(crate) async fn tags_for(db: &Db, channel_id: i64) -> Result<Vec<ForumTag>, ApiError> {
    let rows = sqlx::query("SELECT id, name, emoji, color, moderated, position FROM forum_tags WHERE channel_id = $1 ORDER BY position, id")
        .bind(channel_id)
        .fetch_all(db)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ForumTag {
                id: row.try_get(0)?,
                name: row.try_get(1)?,
                emoji: row.try_get(2)?,
                color: row.try_get(3)?,
                moderated: row.try_get::<i64, _>(4)? != 0,
                position: row.try_get(5)?,
            })
        })
        .collect()
}

fn clean_name(name: String) -> Result<String, ApiError> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 24 || name.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "Tag names must be 1 to 24 characters",
            "name",
        ));
    }
    Ok(name)
}

async fn validate(
    db: &Db,
    name: &str,
    emoji: Option<&str>,
    color: Option<&str>,
) -> Result<(), ApiError> {
    if emoji.is_some_and(|s| crate::api::reactions::canonical_emoji(s).is_none()) {
        return Err(ApiError::invalid("Choose one emoji", "emoji"));
    }
    if color.is_some_and(|s| {
        !s.strip_prefix('#')
            .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
    }) {
        return Err(ApiError::invalid(
            "Choose a color in #rrggbb format",
            "color",
        ));
    }
    crate::api::check_profanity(db, crate::api::ProfanityTarget::ChannelNames, name).await
}

#[utoipa::path(
    post,
    path = "/api/v1/channels/{id}/forum/tags",
    operation_id = "forum_tag_create",
    summary = "Create a forum tag",
    description = "Create a tag in a hosted forum managed by the signed-in user.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id")),
    request_body = NewTag,
    responses((status = 200, description = "The created forum tag", body = ForumTag)),
    security(("bearer" = []))
)]
pub async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<NewTag>,
) -> Result<Json<ForumTag>, ApiError> {
    let channel = forum_channel(&state.db, id, &user).await?;
    channel.manage(&state.db).await?;
    let name = clean_name(req.name)?;
    validate(&state.db, &name, req.emoji.as_deref(), req.color.as_deref()).await?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    crate::db::lock_server(&mut tx, channel.server().name()).await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM forum_tags WHERE channel_id = $1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if count >= FORUM_TAGS_MAX {
        return Err(ApiError::limit(
            axum::http::StatusCode::BAD_REQUEST,
            "This forum has too many tags",
            &rchat_settings::items::SERVER_CHANNELS_MAX,
        ));
    }
    let position = count;
    let row = sqlx::query("INSERT INTO forum_tags(channel_id, name, emoji, color, moderated, position, created_at) VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id")
        .bind(id)
        .bind(name.clone())
        .bind(req.emoji.clone())
        .bind(req.color.clone())
        .bind(i64::from(req.moderated))
        .bind(position)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(ForumTag {
        id: row.try_get(0)?,
        name,
        emoji: req.emoji,
        color: req.color,
        moderated: req.moderated,
        position,
    }))
}

#[utoipa::path(
    patch,
    path = "/api/v1/channels/{id}/forum/tags/{tag}",
    operation_id = "forum_tag_patch",
    summary = "Update a forum tag",
    description = "Update a tag in a hosted forum managed by the signed-in user.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id"), ("tag" = i64, Path, description = "Tag id")),
    request_body = PatchTag,
    responses((status = 200, description = "The updated forum tag", body = ForumTag)),
    security(("bearer" = []))
)]
pub async fn patch(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((channel_id, tag_id)): Path<(i64, i64)>,
    Json(req): Json<PatchTag>,
) -> Result<Json<ForumTag>, ApiError> {
    let channel = forum_channel(&state.db, channel_id, &user).await?;
    channel.manage(&state.db).await?;
    let old = sqlx::query("SELECT name, emoji, color, moderated, position FROM forum_tags WHERE id = $1 AND channel_id = $2")
        .bind(tag_id).bind(channel_id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let name: String = req
        .name
        .map(clean_name)
        .transpose()?
        .unwrap_or(old.try_get(0)?);
    let emoji = req.emoji.unwrap_or(old.try_get(1)?);
    let color = req.color.unwrap_or(old.try_get(2)?);
    validate(&state.db, &name, emoji.as_deref(), color.as_deref()).await?;
    let moderated = req.moderated.unwrap_or(old.try_get::<i64, _>(3)? != 0);
    let position = req.position.unwrap_or(old.try_get(4)?).max(0);
    sqlx::query("UPDATE forum_tags SET name=$1, emoji=$2, color=$3, moderated=$4, position=$5 WHERE id=$6 AND channel_id=$7")
        .bind(&name).bind(&emoji).bind(&color).bind(i64::from(moderated)).bind(position).bind(tag_id).bind(channel_id)
        .execute(&state.db).await?;
    Ok(Json(ForumTag {
        id: tag_id,
        name,
        emoji,
        color,
        moderated,
        position,
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/channels/{id}/forum/tags/{tag}",
    operation_id = "forum_tag_delete",
    summary = "Delete a forum tag",
    description = "Delete a tag from a hosted forum managed by the signed-in user.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id"), ("tag" = i64, Path, description = "Tag id")),
    responses((status = 200, description = "The tag was deleted", body = crate::api::OkResp)),
    security(("bearer" = []))
)]
pub async fn delete(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((channel_id, tag_id)): Path<(i64, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = forum_channel(&state.db, channel_id, &user).await?;
    channel.manage(&state.db).await?;
    let changed = sqlx::query("DELETE FROM forum_tags WHERE id = $1 AND channel_id = $2")
        .bind(tag_id)
        .bind(channel_id)
        .execute(&state.db)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(not_found());
    }
    Ok(crate::api::ok())
}
