//! An embedded forum is a read-only projection of exactly one authorized channel.
//! Like room discovery, both list and detail recheck the ticket and viewing label.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::{Opened, WidgetViewer, check_revision, check_room_revision, header as field, opened};
use crate::{
    api::{
        ApiError,
        access::{HistoryFloor, Proof, ResolvedChannel, not_found},
        bridge::Question,
        cursor_int, decode_cursor, encode_cursor,
        messages::{COLS, Quotes, rows_messages},
        rooms::{DOWN, ID_MAX, NAME_MAX, asked, clip},
    },
    db::{ChannelKind, Db, LIVE_MESSAGE, User},
    e2ee::content::Reader,
    state::AppState,
};

const PAGE: usize = 20;
const CURSOR_MAX: usize = 256;

#[derive(Default, Deserialize, IntoParams)]
pub struct WidgetForumQuery {
    /// Omit to list posts. Supply a returned post id for its body and replies.
    post: Option<String>,
    /// Continue the same list or post using the previous page's next_cursor.
    cursor: Option<String>,
}

/// One readable opening post in a forum widget.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct WidgetForumPost {
    /// The hosted message number or P2P event id.
    id: String,
    /// The current title of the post.
    title: String,
    /// Display name of the author in this forum.
    author: String,
    /// Latest activity in Unix seconds.
    last_activity_at: i64,
    /// Number of replies.
    reply_count: i64,
    /// Disappearing post deadline in Unix seconds, if set.
    expires_at: Option<i64>,
}

/// Only the fields a read-only frame displays. Quoted text and private choices stay out.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct WidgetForumMessage {
    /// Opening message or reply id.
    id: String,
    /// Display name of the author.
    author: String,
    /// Text of this message.
    content: String,
    /// Time of posting in Unix seconds.
    created_at: i64,
    /// Disappearing message deadline in Unix seconds, if set.
    expires_at: Option<i64>,
}

/// A forum activity page, or a single post with its opening message and replies.
#[derive(Default, Deserialize, Serialize, ToSchema)]
pub struct WidgetForumPage {
    /// Up to 20 entries in descending activity order, or the selected post.
    posts: Vec<WidgetForumPost>,
    /// Empty for the list. In detail, the opening message followed by up to 20 replies.
    messages: Vec<WidgetForumMessage>,
    /// Continue with this cursor, or null at the end.
    next_cursor: Option<String>,
    /// P2P room id for a local app link. Null for hosted forums.
    // The bridge response is overwritten with the authorized room below.
    room: Option<String>,
}

impl WidgetForumPage {
    // Never share a viewer's data between widget sessions. Even a conditional read
    // has to pass every one of the current access checks before a 304 is possible.
    fn response(&self, headers: &HeaderMap) -> Result<Response, ApiError> {
        let temporary = self.posts.iter().any(|p| p.expires_at.is_some())
            || self.messages.iter().any(|m| m.expires_at.is_some());
        if temporary {
            return Ok((
                [(header::CACHE_CONTROL, "private, no-store")],
                axum::Json(self),
            )
                .into_response());
        }
        let data = serde_json::to_vec(self).map_err(ApiError::internal)?;
        let tag = format!("\"{}\"", hex::encode(Sha256::digest(&data)));
        let cache = [
            (header::CACHE_CONTROL, "private, no-cache"),
            (header::ETAG, tag.as_str()),
            (
                header::VARY,
                "Authorization, X-Widget-Session, X-Widget-Parent, X-Widget-Room-Revision, X-Guest-Grant",
            ),
        ];
        if headers
            .get(header::IF_NONE_MATCH)
            .is_some_and(|v| v.as_bytes() == tag.as_bytes())
        {
            return Ok((StatusCode::NOT_MODIFIED, cache).into_response());
        }
        Ok((cache, [(header::CONTENT_TYPE, "application/json")], data).into_response())
    }
}

/// Read the latest forum posts or one post in a widget.
///
/// Supply X-Widget-Session and X-Widget-Parent as for the view. Each request is checked
/// against the configured channel, current access, history permission and viewing revision.
/// The list includes at most 20 posts. A post includes the opening message and paged replies.
#[utoipa::path(get, path = "/api/v1/widgets/{id}/forums/{channel}/posts", tag = "Widgets",
    params(
        ("id" = String, Path, description = "Widget id"),
        ("channel" = String, Path, description = "The discovered channel_id or P2P room_channel"),
        ("X-Widget-Room-Revision" = Option<String>, Header, description = "Discovered channel id and shared sensitive label as id.0 or id.1"),
        WidgetForumQuery
    ),
    responses(
        (status = 200, description = "Read-only forum page", body = WidgetForumPage),
        (status = 304, description = "The authorized page is unchanged"),
        (status = 400, description = "Invalid cursor"),
        (status = 401, description = "Expired account session"),
        (status = 404, description = "Widget, forum or post unavailable"),
        (status = 412, description = "Room information changed. Repeat discovery."),
        (status = 503, description = "The bridge is unavailable")
    ), security((), ("bearer" = []))
)]
pub(crate) async fn widget_forum_posts(
    State(state): State<AppState>,
    WidgetViewer(user): WidgetViewer,
    Path((id, channel)): Path<(String, String)>,
    headers: HeaderMap,
    Query(q): Query<WidgetForumQuery>,
) -> Result<Response, ApiError> {
    let shown = opened(
        &state,
        &id,
        field(&headers, "x-widget-session")?,
        field(&headers, "x-widget-parent")?,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    if q.post
        .as_ref()
        .is_some_and(|p| p.is_empty() || p.len() > ID_MAX)
    {
        return Err(not_found());
    }
    if q.cursor
        .as_ref()
        .is_some_and(|c| c.is_empty() || c.len() > CURSOR_MAX)
    {
        return Err(ApiError::invalid("Invalid cursor", "cursor"));
    }
    let page = match shown {
        Opened::Server(r) => {
            check_room_revision(&headers, &r.channel)?;
            if r.channel.kind() != ChannelKind::Forum || channel != r.channel.id().to_string() {
                return Err(not_found());
            }
            hosted(&state.db, &r.channel, user.as_ref(), &q).await?
        }
        Opened::Room(r) => {
            check_revision(&headers, &r.viewing_revision())?;
            if r.kind != ChannelKind::Forum || channel != r.frame.ch {
                return Err(not_found());
            }
            let ask = Question::FrameForum {
                frame: &r.frame.frame,
                ch: &r.frame.ch,
                post: q.post.as_deref(),
                cursor: q.cursor.as_deref(),
            };
            let mut page: WidgetForumPage =
                serde_json::from_value(asked(&state, &r.room, ask).await?)
                    .map_err(|_| ApiError::unavailable(DOWN, Some(30)))?;
            let now = state.clock.unix();
            page.posts.truncate(PAGE);
            page.posts.retain(|p| {
                !p.id.is_empty() && p.id.len() <= ID_MAX && p.expires_at.is_none_or(|at| at > now)
            });
            for p in &mut page.posts {
                p.title = clip(std::mem::take(&mut p.title), 150);
                p.author = clip(std::mem::take(&mut p.author), NAME_MAX);
            }
            if let Some(post) = &q.post {
                page.messages.truncate(PAGE + 1);
                if page.posts.len() != 1
                    || page.posts[0].id != *post
                    || page
                        .messages
                        .first()
                        .is_none_or(|m| m.id != *post || m.expires_at.is_some_and(|at| at <= now))
                {
                    return Err(not_found());
                }
                page.messages.retain(|m| {
                    !m.id.is_empty()
                        && m.id.len() <= ID_MAX
                        && m.expires_at.is_none_or(|at| at > now)
                });
                for m in &mut page.messages {
                    m.author = clip(std::mem::take(&mut m.author), NAME_MAX);
                    m.content = clip(std::mem::take(&mut m.content), 16_384);
                }
            } else {
                page.messages.clear();
            }
            page.next_cursor = page
                .next_cursor
                .filter(|c| !c.is_empty() && c.len() <= CURSOR_MAX);
            page.room = Some(r.room.room().to_owned());
            page
        }
    };
    page.response(&headers)
}

async fn hosted(
    db: &Db,
    channel: &ResolvedChannel,
    viewer: Option<&User>,
    q: &WidgetForumQuery,
) -> Result<WidgetForumPage, ApiError> {
    let floor = channel.history_floor(db).await?;
    let readable = HistoryFloor::sql("m.created_at", "m.author", 2);
    let root = q
        .post
        .as_deref()
        .map(|raw| {
            raw.parse::<i64>()
                .ok()
                .filter(|id| *id > 0 && id.to_string() == raw)
                .ok_or_else(not_found)
        })
        .transpose()?;
    let (at, id) = match (&q.cursor, root) {
        (Some(c), None) => {
            let parts = decode_cursor(c, 2)?;
            (cursor_int(&parts[0])?, cursor_int(&parts[1])?)
        }
        _ => (i64::MAX, i64::MAX),
    };
    let bound = if root.is_some() {
        "p.message_id = $4"
    } else {
        "(p.last_activity_at < $4 OR (p.last_activity_at = $4 AND p.message_id < $5))"
    };
    let sql = format!(
        "SELECT p.message_id, p.title, m.author, p.last_activity_at, p.reply_count, m.expires_at
         FROM forum_posts p JOIN messages m ON m.id=p.message_id AND m.channel_id=p.channel_id
         WHERE p.channel_id=$1 AND p.op_deleted_at IS NULL AND m.thread_root_id IS NULL
         AND m.e2ee=0 AND {readable} AND {LIVE_MESSAGE} AND {bound}
         ORDER BY p.last_activity_at DESC, p.message_id DESC LIMIT 21"
    );
    let request = floor.bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(channel.key()));
    let rows = if let Some(root) = root {
        request.bind(root)
    } else {
        request.bind(at).bind(id)
    }
    .fetch_all(db)
    .await?;
    let mut page = WidgetForumPage::default();
    for row in rows.iter().take(PAGE) {
        page.posts.push(WidgetForumPost {
            id: row.try_get::<i64, _>(0)?.to_string(),
            title: row.try_get(1)?,
            author: row.try_get(2)?,
            last_activity_at: row.try_get(3)?,
            reply_count: row.try_get(4)?,
            expires_at: row.try_get(5)?,
        });
    }
    let Some(root) = root else {
        if rows.len() > PAGE
            && let Some(last) = page.posts.last()
        {
            page.next_cursor = Some(encode_cursor(&[
                &last.last_activity_at.to_string(),
                &last.id,
            ]));
        }
        return Ok(page);
    };
    if page.posts.is_empty() {
        return Err(not_found());
    }
    let after = match &q.cursor {
        Some(c) => cursor_int(&decode_cursor(c, 1)?[0])?,
        None => 0,
    };
    let sql = format!(
        "SELECT {COLS} FROM messages m WHERE m.channel_id=$1 AND m.e2ee=0 AND {readable} AND {LIVE_MESSAGE}
         AND ((m.id=$4 AND m.thread_root_id IS NULL) OR (m.thread_root_id=$4 AND m.id>$5))
         ORDER BY m.id LIMIT 22"
    );
    let rows = floor
        .bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(channel.key()))
        .bind(root)
        .bind(after)
        .fetch_all(db)
        .await?;
    let messages = rows_messages(Reader::Viewer(viewer), db, &rows, Quotes::Skip).await?;
    if messages.first().is_none_or(|m| m.id != root) {
        return Err(not_found());
    }
    if messages.len() > PAGE + 1 {
        page.next_cursor = Some(encode_cursor(&[&messages[PAGE].id.to_string()]));
    }
    page.messages = messages
        .into_iter()
        .take(PAGE + 1)
        .map(|m| WidgetForumMessage {
            id: m.id.to_string(),
            author: m.author.display_name,
            content: m.content,
            created_at: m.created_at,
            expires_at: m.expires_at,
        })
        .collect();
    Ok(page)
}
