use super::{config, delivery, listing, posts::PostSummary};
use crate::{
    api::{
        ApiError, Authed, ProfanityTarget,
        access::{Proof, not_found, resolve_message},
        check_profanity,
        messages::{Quotes, load_message},
    },
    db::{self, ChannelKind, Db},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde::Deserialize;
use sqlx::Row;
use utoipa::ToSchema;

/// Changes to the editable fields of an existing forum opening.
#[derive(Deserialize, ToSchema)]
pub struct ForumPostEdit {
    /// Single-line opening title.
    pub title: Option<String>,
    /// Complete tag selection, including unchanged moderator tags.
    pub tags: Option<Vec<i64>>,
    /// Change to another enabled type. Leaving question clears the answer.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Let members who can reply edit the opening text.
    pub wiki: Option<bool>,
    /// Moderators may set a post-specific reply delay from 0 to 21600 seconds.
    pub slowmode_seconds: Option<i64>,
}

pub(super) async fn title_ok(db: &Db, title: &str) -> Result<(), ApiError> {
    if title.trim().is_empty() || title.chars().count() > 150 || title.chars().any(char::is_control)
    {
        return Err(ApiError::invalid(
            "Title must be 1 to 150 characters on one line",
            "title",
        ));
    }
    check_profanity(db, ProfanityTarget::Messages, title).await
}

#[utoipa::path(patch,path="/api/v1/posts/{id}", operation_id="forum_post_edit", tag="Forums",
    summary="Edit a forum post", description="Update the title, type, tags or wiki setting as the post author or moderator, or set reply slow mode as a moderator.",
    params(("id"=i64,Path,description="Opening message id")), request_body=ForumPostEdit,
    responses((status=200,description="Updated post",body=PostSummary)),security(("bearer"=[])))]
pub async fn patch(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumPostEdit>,
) -> Result<Json<PostSummary>, ApiError> {
    let db = &state.db;
    let root = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    let channel = root
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum && root.scope().thread_root_id().is_none())
        .ok_or_else(not_found)?;
    channel.timeout_gate(db).await?;
    let moderator = config::is_moderator(db, channel, &user).await?;
    if !moderator && (root.scope().author() != user.username || req.slowmode_seconds.is_some()) {
        return Err(ApiError::perm("You cannot change this post", "moderator"));
    }
    if let Some(title) = &req.title {
        title_ok(db, title.trim()).await?;
    }
    if req.wiki.is_some() {
        root.plain()?;
    }
    if req
        .slowmode_seconds
        .is_some_and(|s| !(0..=21600).contains(&s))
    {
        return Err(ApiError::invalid(
            "Reply slow mode is out of range",
            "slowmode_seconds",
        ));
    }
    let opening = if req.kind.is_some() {
        Some(
            load_message(db, id, Quotes::Skip)
                .await?
                .ok_or_else(not_found)?,
        )
    } else {
        None
    };
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, channel.server().name()).await?;
    db::messages::lock(db, &mut tx, root.key()).await?;
    let current = sqlx::query(
        "SELECT p.locked_at,p.post_type,p.op_deleted_at,m.fwd_source_id FROM forum_posts p
         JOIN messages m ON m.id=p.message_id AND m.channel_id=p.channel_id
         WHERE p.message_id=$1 AND p.channel_id=$2",
    )
    .bind(root.key())
    .bind(channel.key())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if req.wiki == Some(true)
        && (current.try_get::<Option<i64>, _>(2)?.is_some()
            || current.try_get::<Option<i64>, _>(3)?.is_some()
            || !matches!(root.scope().kind(), "user" | "poll"))
    {
        return Err(ApiError::invalid("This opening cannot be edited", "wiki"));
    }
    let toggle_only =
        req.wiki.is_some() && req.title.is_none() && req.tags.is_none() && req.kind.is_none();
    if !moderator && !toggle_only && current.try_get::<Option<i64>, _>(0)?.is_some() {
        return Err(ApiError::perm("This post is locked", "locked"));
    }
    let config = config::stored(&mut tx, channel.id()).await?;
    if let (Some(kind), Some(opening)) = (&req.kind, &opening) {
        if !config.types.iter().any(|t| t.kind == *kind) {
            return Err(ApiError::invalid(
                "This post type is off in this forum",
                "type",
            ));
        }
        delivery::needs(
            &mut tx,
            id,
            kind,
            &opening.content,
            opening.kind == "poll",
            moderator,
        )
        .await?;
    }
    if let Some(tags) = req.tags {
        if tags.len() > 5 || (config.require_tag && tags.is_empty()) {
            return Err(ApiError::invalid(
                "Choose the required tags, up to five",
                "tags",
            ));
        }
        let rows = sqlx::query(
            "SELECT t.id,t.moderated,p.tag_id FROM forum_tags t
            LEFT JOIN forum_post_tags p ON p.tag_id=t.id AND p.message_id=$1 WHERE t.channel_id=$2",
        )
        .bind(root.key())
        .bind(channel.key())
        .fetch_all(&mut *tx)
        .await?;
        let mut matched = 0;
        for row in rows {
            let picked = tags.contains(&row.try_get(0)?);
            if picked {
                matched += 1;
            }
            if !moderator
                && row.try_get::<i64, _>(1)? != 0
                && picked != row.try_get::<Option<i64>, _>(2)?.is_some()
            {
                return Err(ApiError::perm("Only moderators can use this tag", "tags"));
            }
        }
        if matched != tags.len() {
            return Err(ApiError::invalid("Choose each existing tag once", "tags"));
        }
        sqlx::query("DELETE FROM forum_post_tags WHERE message_id=$1")
            .bind(root.key())
            .execute(&mut *tx)
            .await?;
        for tag in tags {
            sqlx::query("INSERT INTO forum_post_tags(message_id,tag_id) VALUES($1,$2)")
                .bind(root.key())
                .bind(tag)
                .execute(&mut *tx)
                .await?;
        }
    }
    let kind = req.kind.unwrap_or(current.try_get(1)?);
    let now = state.clock.unix();
    if let Some(title) = &req.title {
        super::wiki::record(
            db,
            &mut tx,
            &root,
            &user,
            super::wiki::Change::Title {
                title: title.trim(),
                enable: req.wiki == Some(true),
            },
            now,
        )
        .await?;
    }
    sqlx::query("UPDATE forum_posts SET title=COALESCE($1,title), title_edited_at=CASE WHEN $1 IS NULL OR $1=title THEN title_edited_at ELSE $2 END,
        post_type=$3, answer_id=CASE WHEN $3='question' THEN answer_id ELSE NULL END, answered_by=CASE WHEN $3='question' THEN answered_by ELSE NULL END,
        slowmode_seconds=COALESCE($4,slowmode_seconds),wiki=COALESCE($5,wiki) WHERE message_id=$6 AND channel_id=$7")
        .bind(req.title.as_deref().map(str::trim)).bind(now).bind(kind).bind(req.slowmode_seconds)
        .bind(req.wiki.map(i64::from)).bind(root.key()).bind(channel.key())
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(listing::summary(db, channel, id, now).await?))
}
