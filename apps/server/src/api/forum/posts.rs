use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::{Proof, not_found, resolve_message};
use crate::api::forum::config::{forum_channel, is_moderator, load, readable_channel};
use crate::api::forum::listing::{page, summary};
use crate::api::messages::{self, SendReq};
use crate::api::{ApiError, Authed, MaybeAuthed};
use crate::db::{ChannelKind, LIVE_MESSAGE, User};
use crate::state::AppState;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(description = "A summary of one hosted forum post.")]
pub struct PostSummary {
    /// Message id of the forum post.
    pub id: i64,
    /// Forum channel containing the post.
    pub channel_id: i64,
    /// Post title.
    pub title: String,
    /// Configured post type identifier.
    #[serde(rename = "type")]
    pub post_type: String,
    /// Username of the post author.
    pub author: String,
    /// Unix timestamp when the post was created.
    pub created_at: i64,
    /// Unix timestamp of the latest activity.
    pub last_activity_at: i64,
    /// Number of replies attached to the post.
    pub reply_count: i64,
    /// Number of up-votes.
    pub ups: i64,
    /// Number of down-votes.
    pub downs: i64,
    /// Tag ids attached to the post.
    pub tags: Vec<i64>,
    /// Calculated vote score.
    pub score: i64,
    /// Whether the post is closed.
    pub closed: bool,
    /// Whether replies are locked.
    pub locked: bool,
    /// Whether the post has been archived.
    pub archived: bool,
    /// Pin position, or null when the post is not pinned.
    pub pinned: Option<i64>,
    /// FAQ position, or null when the post is not an FAQ.
    pub faq: Option<i64>,
    /// Whether the post has a solved answer.
    pub solved: bool,
    /// Message id of the accepted answer, when one exists.
    pub answer_id: Option<i64>,
    /// Whether the post is a wiki.
    pub wiki: bool,
    /// Whether the original post was deleted.
    pub op_deleted: bool,
    /// The optional label for this entry in the FAQ.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub faq_question: Option<String>,
    /// Reply delay for this thread in seconds.
    #[schema(required = false)]
    pub slowmode_seconds: i64,
    /// Whether the author may undo their own close.
    #[schema(required = false)]
    pub closed_by_author: bool,
    /// The viewer's own vote, absent for guests.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub mine: Option<i64>,
    /// The requesting account's follow level, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub following: Option<String>,
    /// The viewer has unread replies in this post.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub unread: Option<bool>,
    /// The post was created after the viewer last read the forum.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub new: Option<bool>,
}

pub(super) const SUMMARY_COLUMNS: &str = "p.message_id, p.channel_id, p.title, p.post_type, p.author, p.created_at, p.last_activity_at, p.reply_count, p.ups, p.downs, p.score, p.closed_at, p.locked_at, p.archived_at, p.pin_position, p.faq_position, a.id, p.wiki, p.op_deleted_at, p.faq_question, p.slowmode_seconds, p.closed_by";

impl PostSummary {
    pub(super) fn from_row(
        row: &sqlx::any::AnyRow,
        tags: Vec<i64>,
        config: &super::config::ForumConfig,
        now: i64,
    ) -> sqlx::Result<Self> {
        let activity: i64 = row.try_get(6)?;
        let answer_id: Option<i64> = row.try_get(16)?;
        let idle = |delay: i64| delay > 0 && activity < now.saturating_sub(delay);
        let ups = if matches!(config.votes, super::config::ForumVotes::Off) {
            0
        } else {
            row.try_get::<i64, _>(8)?
        };
        let downs = if matches!(config.votes, super::config::ForumVotes::Updown) {
            row.try_get::<i64, _>(9)?
        } else {
            0
        };
        Ok(Self {
            id: row.try_get(0)?,
            channel_id: row.try_get(1)?,
            title: row.try_get(2)?,
            post_type: row.try_get(3)?,
            author: row.try_get(4)?,
            created_at: row.try_get(5)?,
            last_activity_at: activity,
            reply_count: row.try_get(7)?,
            ups,
            downs,
            score: ups - downs,
            closed: row.try_get::<Option<i64>, _>(11)?.is_some()
                || (answer_id.is_some() && idle(config.close_solved_after)),
            locked: row.try_get::<Option<i64>, _>(12)?.is_some(),
            archived: row.try_get::<Option<i64>, _>(13)?.is_some() || idle(config.archive_after),
            pinned: row.try_get(14)?,
            faq: row.try_get(15)?,
            solved: answer_id.is_some(),
            answer_id,
            tags,
            wiki: row.try_get::<i64, _>(17)? != 0,
            op_deleted: row.try_get::<Option<i64>, _>(18)?.is_some(),
            faq_question: row.try_get(19)?,
            slowmode_seconds: row.try_get(20)?,
            closed_by_author: row.try_get::<Option<String>, _>(21)?.as_deref()
                == Some(row.try_get::<String, _>(4)?.as_str()),
            mine: None,
            following: None,
            unread: None,
            new: None,
        })
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(description = "A page of hosted forum post summaries.")]
pub struct PostPage {
    /// The current viewer can moderate this forum. Absent on older instances.
    #[schema(required = false)]
    pub moderator: bool,
    /// The viewer may start a post under both the channel and the forum posting policy.
    /// Older instances do not report this permission.
    #[schema(required = false)]
    pub can_post: bool,
    /// Whether the caller may change forum configuration.
    #[schema(required = false)]
    pub can_manage: bool,
    /// Whether the caller may vote on another member's message.
    #[schema(required = false)]
    pub can_vote: bool,
    /// Available votes on openings and replies.
    #[schema(required = false)]
    pub votes: super::config::ForumVotes,
    /// Pinned posts returned on this page.
    pub pinned: Vec<PostSummary>,
    /// Unpinned posts returned on this page.
    pub posts: Vec<PostSummary>,
    /// Cursor for the next page, or null when there is no next page.
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, IntoParams, ToSchema)]
#[schema(description = "Filters and ordering for a forum post page.")]
pub struct PostQuery {
    /// Continue the previous page with the same order and filters.
    pub cursor: Option<String>,
    /// Request just this opening post in this channel, for the thread panel.
    pub post_id: Option<i64>,
    /// Sort order such as `new`, `replies`, `top` or `hot`.
    pub sort: Option<String>,
    /// Status filter such as `active`, `open`, `closed`, `locked`, `faq` or `archived`.
    pub status: Option<String>,
    #[serde(rename = "type")]
    /// Configured post type to match.
    pub post_type: Option<String>,
    /// Author username to match.
    pub author: Option<String>,
    /// Show only posts followed by this account.
    pub following: Option<bool>,
    /// Case-insensitive title search term.
    pub q: Option<String>,
    /// Comma-separated tag ids to match.
    pub tags: Option<String>,
    /// Tag matching mode, `any` or `all`.
    #[serde(rename = "match")]
    pub match_mode: Option<String>,
    /// Optional top-score time window.
    pub window: Option<String>,
    /// Maximum number of posts to return.
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(description = "The title, type and body used to create a hosted forum post.")]
pub struct CreatePost {
    /// Optional post title.
    pub title: Option<String>,
    /// Optional configured post type identifier.
    #[serde(rename = "type")]
    pub post_type: Option<String>,
    #[serde(default)]
    /// Tag ids to attach to the post.
    pub tags: Vec<i64>,
    /// Plain-text or Markdown post content.
    pub content: String,
    /// Attachment previously uploaded by this account.
    pub media_id: Option<String>,
    /// Hide the attachment until revealed.
    pub media_spoiler: Option<bool>,
    /// Poll definition for poll posts.
    pub poll: Option<crate::api::polls::PollReq>,
    /// Moderators may close announcements at creation.
    pub allow_replies: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(description = "State changes for a hosted forum post.")]
pub struct ForumStatePatch {
    /// Open or close the post. Closing is available to the author and moderators.
    pub closed: Option<bool>,
    /// Lock or unlock replies. Only forum moderators may change this field.
    pub locked: Option<bool>,
    /// Archive or restore the post. Restoring is available to the author and moderators.
    pub archived: Option<bool>,
    /// Pin position, or null to remove the pin. Only moderators may pin.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    pub pin_position: Option<Option<i64>>,
    /// FAQ position and optional short question, or null to remove the FAQ entry.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    pub faq: Option<Option<FaqPatch>>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(description = "FAQ placement and question text for a hosted forum post.")]
pub struct FaqPatch {
    /// Zero-based FAQ position.
    pub position: i64,
    /// Optional question shown with the FAQ entry.
    pub question: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/channels/{id}/posts", operation_id = "forum_posts_list", summary = "List forum posts", description = "List the hosted forum posts visible in a forum channel.", tag = "Forums", params(("id" = i64, Path, description = "Forum channel id"), PostQuery), responses((status = 200, description = "A page of forum post summaries", body = PostPage)), security((), ("bearer" = [])))]
pub async fn list(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Query(query): Query<PostQuery>,
) -> Result<Json<PostPage>, ApiError> {
    let channel = readable_channel(
        &state.db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    Ok(Json(
        page(
            &state.db,
            &channel,
            user.as_ref(),
            &query,
            state.clock.unix(),
        )
        .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/channels/{id}/posts", operation_id = "forum_posts_create", summary = "Create a forum post", description = "Create a hosted forum post in a forum channel visible to the signed-in user.", tag = "Forums", params(("id" = i64, Path, description = "Forum channel id")), request_body = CreatePost, responses((status = 200, description = "The newly created forum post", body = PostSummary)), security(("bearer" = [])))]
pub async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<CreatePost>,
) -> Result<Json<PostSummary>, ApiError> {
    let channel = forum_channel(&state.db, id, &user).await?;
    let title = req.title.unwrap_or_default().trim().to_string();
    if title.is_empty() || title.chars().count() > 150 {
        return Err(ApiError::invalid(
            "Post title must be 1 to 150 characters",
            "title",
        ));
    }
    let configured = load(&state.db, id).await?;
    let post_type = req
        .post_type
        .unwrap_or_else(|| configured.default_type.clone());
    if !matches!(
        post_type.as_str(),
        "discussion" | "question" | "announcement" | "poll" | "media" | "link"
    ) {
        return Err(ApiError::invalid("Unknown post type", "type"));
    }
    super::edit::title_ok(&state.db, &title).await?;
    let mut message = SendReq::text(req.content, None);
    message.media_id = req.media_id;
    message.media_spoiler = req.media_spoiler;
    message.poll = req.poll;
    let opening = super::delivery::Opening {
        title,
        kind: post_type,
        tags: req.tags,
        closed: req.allow_replies == Some(false),
        shared_from: None,
    };
    let message = messages::send_forum_post(&state, &user, id, message, opening).await?;
    Ok(Json(
        summary(&state.db, &channel, message.id, state.clock.unix()).await?,
    ))
}

#[utoipa::path(
    patch,
    path = "/api/v1/posts/{id}/state",
    operation_id = "forum_post_state",
    summary = "Change forum post state",
    description = "Close, lock, archive, pin or add a hosted forum post to the FAQ.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum post message id")),
    request_body = ForumStatePatch,
    responses((status = 200, description = "The updated forum post", body = PostSummary)),
    security(("bearer" = []))
)]
pub async fn state(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumStatePatch>,
) -> Result<Json<PostSummary>, ApiError> {
    let root = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let channel = root
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum)
        .ok_or_else(not_found)?;
    channel.timeout_gate(&state.db).await?;
    let channel_id = channel.id();
    let moderator = is_moderator(&state.db, channel, &user).await?;
    let owner = root.scope().author() == user.username;
    if let Some(Some(faq)) = &req.faq
        && let Some(q) = &faq.question
        && !q.trim().is_empty()
    {
        super::edit::title_ok(&state.db, q.trim()).await?;
    }
    let mut tx = crate::db::begin_write(&state.db).await?;
    crate::db::lock_server(&mut tx, channel.server().name()).await?;
    let row = sqlx::query(
        "SELECT locked_by, archived_by, closed_at, closed_by, locked_at, archived_at, pin_position, faq_position, faq_question FROM forum_posts WHERE message_id = $1 AND channel_id=$2",
    )
    .bind(id)
    .bind(channel.key())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if (req.locked.is_some() || req.pin_position.is_some() || req.faq.is_some()) && !moderator {
        return Err(ApiError::perm(
            "Only moderators can change this post state",
            "moderator",
        ));
    }
    if (req.closed.is_some() || req.archived.is_some()) && !owner && !moderator {
        return Err(ApiError::perm(
            "Only the author or a moderator can change this post state",
            "author",
        ));
    }
    let now = state.clock.unix();
    let mut locked_by: Option<String> = row.try_get(0)?;
    let mut archived_by: Option<String> = row.try_get(1)?;
    let mut closed_at: Option<i64> = row.try_get(2)?;
    let mut closed_by: Option<String> = row.try_get(3)?;
    let mut locked_at: Option<i64> = row.try_get(4)?;
    let mut archived_at: Option<i64> = row.try_get(5)?;
    let mut pin_position: Option<i64> = row.try_get(6)?;
    let mut faq_position: Option<i64> = row.try_get(7)?;
    let mut faq_question: Option<String> = row.try_get(8)?;
    // Reopening an automatically closed question starts a fresh inactivity
    // period. Only a moderator can do it, as no author closed that post.
    if req.closed == Some(false) && closed_at.is_none() {
        let delay = super::config::stored(&mut tx, channel_id)
            .await?
            .close_solved_after;
        if delay > 0 {
            let due=sqlx::query("SELECT 1 FROM forum_posts WHERE message_id=$1 AND channel_id=$2 AND answer_id IS NOT NULL AND last_activity_at<$3")
                .bind(id).bind(channel.key()).bind(now.saturating_sub(delay)).fetch_optional(&mut *tx).await?.is_some();
            if due {
                if !moderator {
                    return Err(ApiError::perm(
                        "Only moderators can reopen this post",
                        "moderator",
                    ));
                }
                sqlx::query("UPDATE forum_posts SET last_activity_at=$1 WHERE message_id=$2 AND channel_id=$3").bind(now).bind(id).bind(channel.key()).execute(&mut *tx).await?;
            }
        }
    }
    if let Some(closed) = req.closed
        && closed != closed_at.is_some()
    {
        if locked_at.is_some() && !moderator {
            return Err(ApiError::perm("This post is locked", "locked"));
        }
        if closed {
            closed_at = Some(now);
            closed_by = Some(user.username.clone());
        } else if moderator || closed_by.as_deref() == Some(&user.username) {
            closed_at = None;
            closed_by = None;
        } else {
            return Err(ApiError::perm(
                "Only the author who closed the post can reopen it",
                "author",
            ));
        }
    }
    if let Some(locked) = req.locked
        && locked != locked_at.is_some()
    {
        locked_at = locked.then_some(now);
        locked_by = locked.then(|| user.username.clone());
    }
    if let Some(archived) = req.archived
        && archived != archived_at.is_some()
    {
        archived_at = archived.then_some(now);
        archived_by = archived.then(|| user.username.clone());
    }
    if let Some(pin) = req.pin_position {
        if let Some(position) = pin {
            if !(0..5).contains(&position) {
                return Err(ApiError::invalid(
                    "Choose a pin position from 0 to 4",
                    "pin_position",
                ));
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM forum_posts WHERE channel_id = $1 AND pin_position IS NOT NULL AND message_id <> $2",
            )
            .bind(channel_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if count >= 5 {
                return Err(ApiError::conflict(
                    axum::http::StatusCode::CONFLICT,
                    "This forum has 5 pinned posts",
                ));
            }
            pin_position = Some(position);
        } else {
            pin_position = None;
        }
    }
    if let Some(faq) = req.faq {
        if let Some(faq) = faq {
            if !(0..50).contains(&faq.position)
                || faq
                    .question
                    .as_deref()
                    .is_some_and(|q| q.chars().count() > 150)
            {
                return Err(ApiError::invalid(
                    "FAQ position or question is invalid",
                    "faq",
                ));
            }
            if faq_position.is_none() {
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM forum_posts WHERE channel_id=$1 AND faq_position IS NOT NULL",
                ).bind(channel.key()).fetch_one(&mut *tx).await?;
                if count >= 50 {
                    return Err(ApiError::conflict(
                        axum::http::StatusCode::CONFLICT,
                        "This FAQ is full",
                    ));
                }
            }
            faq_position = Some(faq.position);
            faq_question = faq
                .question
                .map(|q| q.trim().to_owned())
                .filter(|q| !q.is_empty());
        } else {
            faq_position = None;
            faq_question = None;
        }
    }
    sqlx::query(
        "UPDATE forum_posts SET closed_at=$1, closed_by=$2, locked_at=$3, locked_by=$9, archived_at=$4, archived_by=$10, pin_position=$5, faq_position=$6, faq_question=$7 WHERE message_id=$8",
    )
    .bind(closed_at)
    .bind(closed_by)
    .bind(locked_at)
    .bind(archived_at)
    .bind(pin_position)
    .bind(faq_position)
    .bind(faq_question)
    .bind(id)
    .bind(locked_by)
    .bind(archived_by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        summary(&state.db, channel, id, state.clock.unix()).await?,
    ))
}

/// A reply to accept on the selected question.
#[derive(Deserialize, ToSchema)]
pub struct AnswerReq {
    /// Message id of a reply in this question's thread.
    pub message_id: i64,
}

#[utoipa::path(put, path = "/api/v1/posts/{id}/answer", operation_id = "forum_answer",
    summary = "Accept a forum answer", description = "The question author or a moderator can select or replace the accepted reply.",
    tag = "Forums", params(("id" = i64, Path, description = "Question message id")),
    request_body = AnswerReq,
    responses((status = 200, description = "Updated question", body = PostSummary)),
    security(("bearer" = [])))]
pub async fn answer(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<AnswerReq>,
) -> Result<Json<PostSummary>, ApiError> {
    set_answer(&state, &user, id, Some(req.message_id)).await
}

#[utoipa::path(delete, path = "/api/v1/posts/{id}/answer", operation_id = "forum_clear_answer",
    summary = "Clear a forum answer", description = "The question author or a moderator can mark a question unanswered.",
    tag = "Forums", params(("id" = i64, Path, description = "Question message id")),
    responses((status = 200, description = "Updated question", body = PostSummary)),
    security(("bearer" = [])))]
pub async fn clear_answer(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<PostSummary>, ApiError> {
    set_answer(&state, &user, id, None).await
}

async fn set_answer(
    state: &AppState,
    user: &User,
    id: i64,
    reply: Option<i64>,
) -> Result<Json<PostSummary>, ApiError> {
    let db = &state.db;
    let root = resolve_message(db, id, Some(user), &Proof::none()).await?;
    let channel = root
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum)
        .ok_or_else(not_found)?;
    channel.timeout_gate(db).await?;
    if root.scope().author() != user.username && !is_moderator(db, channel, user).await? {
        return Err(ApiError::perm(
            "Only the author or a moderator can accept an answer",
            "author",
        ));
    }
    if summary(db, channel, id, state.clock.unix())
        .await?
        .post_type
        != "question"
    {
        return Err(ApiError::invalid("Only questions have answers", "type"));
    }
    let wrong_reply = || ApiError::invalid("That reply is not in this post", "message_id");
    if let Some(reply) = reply {
        let message = resolve_message(db, reply, Some(user), &Proof::none()).await?;
        if message.scope().thread_root_id() != Some(id)
            || message.scope().channel_id() != Some(channel.id())
        {
            return Err(wrong_reply());
        }
    }
    let sql = format!(
        "UPDATE forum_posts SET answer_id=$1, answered_by=$2
         WHERE message_id=$3 AND channel_id=$4 AND post_type='question'
         AND ($1 IS NULL OR EXISTS (
            SELECT 1 FROM messages m WHERE m.id=$1 AND m.thread_root_id=$3 AND m.channel_id=$4 AND {LIVE_MESSAGE}
         ))"
    );
    let changed = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(reply)
        .bind(reply.map(|_| user.username.as_str()))
        .bind(id)
        .bind(channel.key())
        .execute(db)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(wrong_reply());
    }
    Ok(Json(summary(db, channel, id, state.clock.unix()).await?))
}
