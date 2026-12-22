use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::not_found;
use crate::api::forum::config::{forum_channel, load};
use crate::api::messages::{self, SendReq};
use crate::api::{ApiError, Authed};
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
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(description = "A page of hosted forum post summaries.")]
pub struct PostPage {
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
    /// Sort order such as `new`, `replies`, `top` or `hot`.
    pub sort: Option<String>,
    /// Status filter such as `active`, `open`, `closed`, `locked` or `archived`.
    pub status: Option<String>,
    #[serde(rename = "type")]
    /// Configured post type to match.
    pub post_type: Option<String>,
    /// Author username to match.
    pub author: Option<String>,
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
    pub pin_position: Option<Option<i64>>,
    /// FAQ position and optional short question, or null to remove the FAQ entry.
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

async fn rows(
    db: &crate::db::Db,
    channel_id: i64,
    query: &PostQuery,
) -> Result<Vec<PostSummary>, ApiError> {
    let mut args: Vec<String> = Vec::new();
    let mut filters = vec!["channel_id = $1".to_string()];
    let mut next = 2;
    let bind_text = |value: &Option<String>,
                     filters: &mut Vec<String>,
                     args: &mut Vec<String>,
                     next: &mut usize,
                     column: &str,
                     op: &str| {
        if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            filters.push(format!("{column} {op} ${next}"));
            args.push(value.to_string());
            *next += 1;
        }
    };
    bind_text(
        &query.post_type,
        &mut filters,
        &mut args,
        &mut next,
        "post_type",
        "=",
    );
    bind_text(
        &query.author,
        &mut filters,
        &mut args,
        &mut next,
        "author",
        "=",
    );
    if let Some(term) = query.q.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        filters.push(format!("(LOWER(title) LIKE '%' || LOWER(${next}) || '%' OR EXISTS (SELECT 1 FROM messages m WHERE m.id = forum_posts.message_id AND LOWER(m.content) LIKE '%' || LOWER(${next}) || '%'))"));
        args.push(term.to_string());
        next += 1;
    }
    let tag_ids: Vec<i64> = query
        .tags
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter_map(|id| id.trim().parse().ok())
        .take(5)
        .collect();
    if !tag_ids.is_empty() {
        let ids = tag_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if query.match_mode.as_deref() == Some("all") {
            filters.push(format!(
                "(SELECT COUNT(DISTINCT tag_id) FROM forum_post_tags WHERE message_id = forum_posts.message_id AND tag_id IN ({ids})) = {}",
                tag_ids.len()
            ));
        } else {
            filters.push(format!(
                "EXISTS (SELECT 1 FROM forum_post_tags WHERE message_id = forum_posts.message_id AND tag_id IN ({ids}))"
            ));
        }
    }
    match query.status.as_deref().unwrap_or("active") {
        "all" => {}
        "open" => filters.push("closed_at IS NULL AND locked_at IS NULL".into()),
        "closed" => filters.push("closed_at IS NOT NULL".into()),
        "locked" => filters.push("locked_at IS NOT NULL".into()),
        "solved" => filters.push("answer_id IS NOT NULL".into()),
        "unsolved" => filters.push("post_type = 'question' AND answer_id IS NULL".into()),
        "no_replies" => filters.push("reply_count = 0".into()),
        "archived" => filters.push("archived_at IS NOT NULL".into()),
        _ => filters.push("(archived_at IS NULL OR pin_position IS NOT NULL)".into()),
    }
    let order = match query.sort.as_deref() {
        Some("new") => "created_at DESC, message_id DESC",
        Some("replies") => "reply_count DESC, message_id DESC",
        Some("top") => "score DESC, message_id DESC",
        Some("hot") => "hot DESC, message_id DESC",
        _ => "last_activity_at DESC, message_id DESC",
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 50);
    let sql = format!(
        "SELECT message_id, channel_id, title, post_type, author, created_at, last_activity_at, reply_count, ups, downs, score, closed_at, locked_at, archived_at, pin_position, faq_position, answer_id, wiki, op_deleted_at FROM forum_posts WHERE {} ORDER BY COALESCE(pin_position, 2147483647), {} LIMIT ${next}",
        filters.join(" AND "),
        order
    );
    let mut request = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(channel_id);
    for arg in args {
        request = request.bind(arg);
    }
    let rows = request.bind(limit).fetch_all(db).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: i64 = row.try_get(0)?;
        let tags = sqlx::query_scalar::<_, i64>(
            "SELECT tag_id FROM forum_post_tags WHERE message_id = $1 ORDER BY tag_id",
        )
        .bind(id)
        .fetch_all(db)
        .await?;
        out.push(PostSummary {
            id,
            channel_id: row.try_get(1)?,
            title: row.try_get(2)?,
            post_type: row.try_get(3)?,
            author: row.try_get(4)?,
            created_at: row.try_get(5)?,
            last_activity_at: row.try_get(6)?,
            reply_count: row.try_get(7)?,
            ups: row.try_get(8)?,
            downs: row.try_get(9)?,
            score: row.try_get(10)?,
            closed: row.try_get::<Option<i64>, _>(11)?.is_some(),
            locked: row.try_get::<Option<i64>, _>(12)?.is_some(),
            archived: row.try_get::<Option<i64>, _>(13)?.is_some(),
            pinned: row.try_get(14)?,
            faq: row.try_get(15)?,
            solved: row.try_get::<Option<i64>, _>(16)?.is_some(),
            answer_id: row.try_get(16)?,
            tags,
            wiki: row.try_get::<i64, _>(17)? != 0,
            op_deleted: row.try_get::<Option<i64>, _>(18)?.is_some(),
        });
    }
    Ok(out)
}

#[utoipa::path(get, path = "/api/v1/channels/{id}/posts", operation_id = "forum_posts_list", summary = "List forum posts", description = "List the hosted forum posts visible in a forum channel.", tag = "Forums", params(("id" = i64, Path, description = "Forum channel id"), PostQuery), responses((status = 200, description = "A page of forum post summaries", body = PostPage)), security(("bearer" = [])))]
pub async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<PostQuery>,
) -> Result<Json<PostPage>, ApiError> {
    forum_channel(&state.db, id, &user).await?;
    let posts = rows(&state.db, id, &query).await?;
    let pinned = posts
        .iter()
        .filter(|post| post.pinned.is_some())
        .cloned()
        .collect();
    let posts = posts
        .into_iter()
        .filter(|post| post.pinned.is_none())
        .collect();
    Ok(Json(PostPage {
        pinned,
        posts,
        next_cursor: None,
    }))
}

#[utoipa::path(post, path = "/api/v1/channels/{id}/posts", operation_id = "forum_posts_create", summary = "Create a forum post", description = "Create a hosted forum post in a forum channel visible to the signed-in user.", tag = "Forums", params(("id" = i64, Path, description = "Forum channel id")), request_body = CreatePost, responses((status = 200, description = "The newly created forum post", body = PostSummary)), security(("bearer" = [])))]
pub async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<CreatePost>,
) -> Result<Json<PostSummary>, ApiError> {
    let _channel = forum_channel(&state.db, id, &user).await?;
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
    let content = if title.is_empty() {
        req.content
    } else if req.content.is_empty() {
        title.clone()
    } else {
        format!("{title}\n\n{}", req.content)
    };
    let message = messages::send_forum_post(
        &state,
        &user,
        id,
        SendReq::text(content, None),
        &post_type,
        &req.tags,
    )
    .await?;
    // `messages::send_to` indexes every top-level forum message so old clients and
    // webhooks get the same post row.  Update that row with the fields selected by
    // this endpoint instead of attempting a second insert.
    sqlx::query("INSERT INTO forum_posts(message_id, channel_id, author, title, post_type, created_at, last_activity_at) VALUES($1,$2,$3,$4,$5,$6,$6) ON CONFLICT(message_id) DO UPDATE SET title = excluded.title, post_type = excluded.post_type")
        .bind(message.id).bind(id).bind(&user.username).bind(&title).bind(&post_type).bind(message.created_at)
        .execute(&state.db).await?;
    for tag in req.tags {
        sqlx::query("INSERT INTO forum_post_tags(message_id, tag_id) VALUES($1, $2)")
            .bind(message.id)
            .bind(tag)
            .execute(&state.db)
            .await?;
    }
    rows(&state.db, id, &PostQuery::default())
        .await?
        .into_iter()
        .find(|post| post.id == message.id)
        .map(Json)
        .ok_or_else(not_found)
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
    let row = sqlx::query(
        "SELECT channel_id, author, closed_at, closed_by, locked_at, archived_at, pin_position, faq_position, faq_question FROM forum_posts WHERE message_id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let channel_id: i64 = row.try_get(0)?;
    let channel = forum_channel(&state.db, channel_id, &user).await?;
    let moderator = crate::api::forum::config::is_moderator(&state.db, &channel, &user).await?;
    let author: String = row.try_get(1)?;
    let owner = author == user.username;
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
    let now = crate::db::now();
    let mut closed_at: Option<i64> = row.try_get(2)?;
    let mut closed_by: Option<String> = row.try_get(3)?;
    let mut locked_at: Option<i64> = row.try_get(4)?;
    let mut archived_at: Option<i64> = row.try_get(5)?;
    let mut pin_position: Option<i64> = row.try_get(6)?;
    let mut faq_position: Option<i64> = row.try_get(7)?;
    let mut faq_question: Option<String> = row.try_get(8)?;
    if let Some(closed) = req.closed {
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
    if let Some(locked) = req.locked {
        if locked {
            locked_at = Some(now);
        } else {
            locked_at = None;
        }
    }
    if let Some(archived) = req.archived {
        archived_at = archived.then_some(now);
    }
    if let Some(pin) = req.pin_position {
        if let Some(position) = pin {
            if position < 0 {
                return Err(ApiError::invalid(
                    "Pin position must be non-negative",
                    "pin_position",
                ));
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM forum_posts WHERE channel_id = $1 AND pin_position IS NOT NULL AND message_id <> $2",
            )
            .bind(channel_id)
            .bind(id)
            .fetch_one(&state.db)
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
            if faq.position < 0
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
            faq_position = Some(faq.position);
            faq_question = faq.question;
        } else {
            faq_position = None;
            faq_question = None;
        }
    }
    sqlx::query(
        "UPDATE forum_posts SET closed_at=$1, closed_by=$2, locked_at=$3, locked_by=CASE WHEN $3 IS NULL THEN NULL ELSE COALESCE(locked_by,$9) END, archived_at=$4, archived_by=CASE WHEN $4 IS NULL THEN NULL ELSE $9 END, pin_position=$5, faq_position=$6, faq_question=$7 WHERE message_id=$8",
    )
    .bind(closed_at)
    .bind(closed_by)
    .bind(locked_at)
    .bind(archived_at)
    .bind(pin_position)
    .bind(faq_position)
    .bind(faq_question)
    .bind(id)
    .bind(&user.username)
    .execute(&state.db)
    .await?;
    rows(
        &state.db,
        channel_id,
        &PostQuery {
            status: Some("all".into()),
            ..PostQuery::default()
        },
    )
    .await?
    .into_iter()
    .find(|post| post.id == id)
    .map(Json)
    .ok_or_else(not_found)
}
