//! A page walks the sort key and then the id. Pins are a separate first-page
//! query so they neither consume the requested limit nor change the next edge.

use std::collections::HashMap;

use sqlx::Row;

use super::{
    config::{ForumConfig, ForumVotes, can_open, is_moderator, load},
    interactions::FOLLOWING,
    posts::{PostPage, PostQuery, PostSummary, SUMMARY_COLUMNS},
};
use crate::{
    api::{
        ApiError,
        access::{HistoryFloor, ResolvedChannel, not_found},
        cursor_int, decode_cursor, encode_cursor,
    },
    db::{Db, LIVE_MESSAGE, User},
};

/// A stale, expired or unreadable answer must not make a question look solved.
/// The join is also used by the bulk reader, with its own history placeholders.
pub(super) fn answer_join(first: usize) -> String {
    let readable = HistoryFloor::sql("a.created_at", "a.author", first);
    format!(
        "LEFT JOIN (SELECT m.id, m.channel_id, m.thread_root_id, m.created_at, m.author
                    FROM messages m WHERE {LIVE_MESSAGE}) a
         ON p.post_type='question' AND a.id=p.answer_id AND a.thread_root_id=p.message_id
         AND a.channel_id=p.channel_id AND {readable}"
    )
}

struct Order {
    column: &'static str,
    cutoff: Option<i64>,
}

impl Order {
    fn for_query(query: &PostQuery, now: i64) -> Result<Self, ApiError> {
        let mut cutoff = None;
        let column = if query.status.as_deref() == Some("faq") {
            // Negating the position puts low positions first under the same descending cursor.
            "-p.faq_position"
        } else {
            match query.sort.as_deref().unwrap_or("activity") {
                "activity" => "p.last_activity_at",
                "new" => "p.created_at",
                "replies" => "p.reply_count",
                "hot" => "p.hot",
                "top" => {
                    cutoff = match query.window.as_deref().unwrap_or("week") {
                        "day" => Some(now - 86_400),
                        "week" => Some(now - 604_800),
                        "month" => Some(now - 2_592_000),
                        "year" => Some(now - 31_536_000),
                        "all" => None,
                        _ => return Err(ApiError::invalid("Invalid time period", "window")),
                    };
                    "p.score"
                }
                _ => return Err(ApiError::invalid("Invalid post order", "sort")),
            }
        };
        Ok(Self { column, cutoff })
    }

    fn edge(&self, cursor: &str, channel: i64) -> Result<(i64, i64), ApiError> {
        if cursor.len() > 256 {
            return Err(ApiError::invalid("Invalid cursor", "cursor"));
        }
        let parts = decode_cursor(cursor, 4)?;
        if cursor_int(&parts[0])? != channel || parts[1] != self.column {
            return Err(ApiError::invalid("Invalid cursor", "cursor"));
        }
        Ok((cursor_int(&parts[2])?, cursor_int(&parts[3])?))
    }
}

struct Selection {
    filter: String,
    args: Vec<String>,
    order: Order,
    edge: Option<(i64, i64)>,
    faq: bool,
}

impl Selection {
    fn new(
        channel: i64,
        query: &PostQuery,
        viewer: Option<&User>,
        config: &ForumConfig,
        now: i64,
    ) -> Result<Self, ApiError> {
        let order = Order::for_query(query, now)?;
        let edge = query
            .cursor
            .as_deref()
            .map(|c| order.edge(c, channel))
            .transpose()?;
        let mut filters = Vec::new();
        let mut args = Vec::new();
        let mut param = |value: &str| {
            args.push(value.to_owned());
            format!("${}", 3 + args.len())
        };
        if query.following == Some(true) {
            let user = viewer.ok_or_else(not_found)?;
            filters.push(format!("EXISTS (SELECT 1 FROM thread_follows f WHERE f.root_id=p.message_id AND f.username={} AND f.created_at>={} AND {FOLLOWING})", param(&user.username),user.created_at));
        }
        if let Some(id) = query.post_id {
            filters.push(format!("p.message_id = {id}"));
        }
        for (value, column) in [
            (&query.post_type, "p.post_type"),
            (&query.author, "p.author"),
        ] {
            if let Some(text) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                filters.push(format!("{column} = {}", param(text)));
            }
        }
        if let Some(term) = query.q.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            let text = term
                .replace('!', "!!")
                .replace('%', "!%")
                .replace('_', "!_");
            let bind = param(&format!("%{text}%"));
            filters.push(format!("(LOWER(p.title) LIKE LOWER({bind}) ESCAPE '!' OR LOWER(m.content) LIKE LOWER({bind}) ESCAPE '!')"));
        }
        if let Some(tags) = query.tags.as_deref().filter(|s| !s.is_empty()) {
            let mut ids = Vec::new();
            for raw in tags.split(',') {
                let id = raw
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| ApiError::invalid("Unknown tag", "tags"))?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
                if ids.len() > 50 {
                    return Err(ApiError::invalid("Too many tags", "tags"));
                }
            }
            let list = ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let matches = format!(
                "FROM forum_post_tags t WHERE t.message_id=p.message_id AND t.tag_id IN ({list})"
            );
            filters.push(if query.match_mode.as_deref() == Some("all") {
                format!("(SELECT COUNT(*) {matches}) = {}", ids.len())
            } else {
                format!("EXISTS (SELECT 1 {matches})")
            });
        }
        let archive = if config.archive_after > 0 {
            format!(
                "(p.archived_at IS NOT NULL OR p.last_activity_at < {})",
                now - config.archive_after
            )
        } else {
            "p.archived_at IS NOT NULL".to_owned()
        };
        let closed = if config.close_solved_after > 0 {
            format!(
                "(p.closed_at IS NOT NULL OR (a.id IS NOT NULL AND p.last_activity_at < {}))",
                now.saturating_sub(config.close_solved_after)
            )
        } else {
            "p.closed_at IS NOT NULL".to_owned()
        };
        let status = query.status.as_deref().unwrap_or("active");
        filters.push(match status {
            "all" => "1=1".into(),
            "active" => format!("(NOT ({archive}) OR p.pin_position IS NOT NULL)"),
            "open" => format!("NOT ({closed}) AND p.locked_at IS NULL"),
            "closed" => closed,
            "locked" => "p.locked_at IS NOT NULL".into(),
            "solved" => "a.id IS NOT NULL".into(),
            "unsolved" => "p.post_type='question' AND a.id IS NULL".into(),
            "no_replies" => "p.reply_count=0".into(),
            "archived" => archive,
            "faq" => "p.faq_position IS NOT NULL".into(),
            _ => return Err(ApiError::invalid("Unknown post status", "status")),
        });
        Ok(Self {
            filter: filters.join(" AND "),
            args,
            order,
            edge,
            faq: status == "faq",
        })
    }

    async fn rows(
        &self,
        db: &Db,
        channel: &ResolvedChannel,
        floor: &HistoryFloor,
        pins: bool,
        limit: usize,
    ) -> Result<Vec<sqlx::any::AnyRow>, ApiError> {
        let readable = HistoryFloor::sql("m.created_at", "m.author", 2);
        let answer = answer_join(2);
        let column = self.order.column;
        let mut sql = format!(
            "SELECT {SUMMARY_COLUMNS}, {column} FROM forum_posts p
             JOIN messages m ON m.id=p.message_id AND m.channel_id=p.channel_id
             {answer}
             WHERE p.channel_id=$1 AND m.thread_root_id IS NULL AND {readable}
             AND {LIVE_MESSAGE} AND {}",
            self.filter
        );
        if pins {
            sql.push_str(" AND p.pin_position IS NOT NULL ORDER BY p.pin_position, p.message_id DESC LIMIT 5");
        } else {
            if !self.faq {
                sql.push_str(" AND p.pin_position IS NULL");
            }
            if let Some(at) = self.order.cutoff {
                sql.push_str(&format!(" AND p.created_at >= {at}"));
            }
            if let Some((key, id)) = self.edge {
                sql.push_str(&format!(" AND ({column}, p.message_id) < ({key}, {id})"));
            }
            sql.push_str(&format!(
                " ORDER BY {column} DESC, p.message_id DESC LIMIT {limit}"
            ));
        }
        let mut request = floor.bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(channel.key()));
        for arg in &self.args {
            request = request.bind(arg);
        }
        Ok(request.fetch_all(db).await?)
    }
}

pub(super) async fn page(
    db: &Db,
    channel: &ResolvedChannel,
    viewer: Option<&User>,
    query: &PostQuery,
    now: i64,
) -> Result<PostPage, ApiError> {
    let config = load(db, channel.id()).await?;
    let selection = Selection::new(channel.id(), query, viewer, &config, now)?;
    let floor = channel.history_floor(db).await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 50) as usize;
    let pins = if selection.edge.is_none() && !selection.faq {
        selection.rows(db, channel, &floor, true, 5).await?
    } else {
        Vec::new()
    };
    let mut rows = selection
        .rows(db, channel, &floor, false, limit + 1)
        .await?;
    let mut next_cursor = None;
    if rows.len() > limit {
        rows.truncate(limit);
        let last = &rows[limit - 1];
        next_cursor = Some(encode_cursor(&[
            &channel.id().to_string(),
            selection.order.column,
            &last.try_get::<i64, _>(22)?.to_string(),
            &last.try_get::<i64, _>(0)?.to_string(),
        ]));
    }
    let ids = pins
        .iter()
        .chain(&rows)
        .map(|row| row.try_get::<i64, _>(0).map(|id| id.to_string()))
        .collect::<sqlx::Result<Vec<_>>>()?;
    let mut tags = HashMap::<i64, Vec<i64>>::new();
    if !ids.is_empty() {
        let sql = format!(
            "SELECT message_id, tag_id FROM forum_post_tags WHERE message_id IN ({}) ORDER BY tag_id",
            ids.join(",")
        );
        for row in sqlx::query(sqlx::AssertSqlSafe(sql)).fetch_all(db).await? {
            tags.entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
    }
    let mut summaries = |rows: &[sqlx::any::AnyRow]| {
        rows.iter()
            .map(|row| {
                let labels = tags.remove(&row.try_get::<i64, _>(0)?).unwrap_or_default();
                PostSummary::from_row(row, labels, &config, now)
            })
            .collect::<sqlx::Result<Vec<_>>>()
    };
    let mut pinned = summaries(&pins)?;
    let mut posts = summaries(&rows)?;
    let (moderator, can_post, can_vote, can_manage) = if let Some(user) = viewer {
        let moderator = is_moderator(db, channel, user).await?;
        let can_manage = crate::api::allowed(channel.manage(db).await)?.is_some();
        let send = channel.can_send_text(db).await?;
        let can_post = send && can_open(db, channel, user, &config, moderator).await?;
        if !ids.is_empty() {
            let voter = super::interactions::voter(db, channel, user).await?;
            let sql = format!("SELECT p.message_id, v.value, f.level,
                p.last_reply_id, COALESCE(t.last_read,0), COALESCE(c.last_read,0)
                FROM forum_posts p
                LEFT JOIN read_state t ON t.username=$3 AND t.scope='t'||p.message_id
                LEFT JOIN read_state c ON c.username=$3 AND c.scope='c'||p.channel_id
                LEFT JOIN votes v ON v.message_id=p.message_id AND v.voter=$1 AND v.server=$2
                LEFT JOIN thread_follows f ON f.root_id=p.message_id AND f.username=$3 AND f.created_at>=$4 AND {FOLLOWING}
                WHERE p.channel_id=$5 AND p.message_id IN ({})",ids.join(","));
            let mine = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(voter)
                .bind(channel.server().key())
                .bind(&user.username)
                .bind(user.created_at)
                .bind(channel.key())
                .fetch_all(db)
                .await?;
            for row in mine {
                let id: i64 = row.try_get(0)?;
                if let Some(post) = pinned.iter_mut().chain(&mut posts).find(|p| p.id == id) {
                    let vote = row.try_get::<Option<i64>, _>(1)?.unwrap_or_default();
                    post.mine = Some(match config.votes {
                        ForumVotes::Off => 0,
                        ForumVotes::Up => vote.max(0),
                        ForumVotes::Updown => vote,
                    });
                    post.following = row.try_get(2)?;
                    post.unread = Some(row.try_get::<i64, _>(3)? > row.try_get::<i64, _>(4)?);
                    post.new = Some(id > row.try_get::<i64, _>(5)?);
                }
            }
        }
        (
            moderator,
            can_post,
            send && !matches!(config.votes, ForumVotes::Off),
            can_manage,
        )
    } else {
        (false, false, false, false)
    };
    Ok(PostPage {
        pinned,
        posts,
        next_cursor,
        moderator,
        can_post,
        can_vote,
        can_manage,
        votes: config.votes,
    })
}

pub(super) async fn summary(
    db: &Db,
    channel: &ResolvedChannel,
    id: i64,
    now: i64,
) -> Result<PostSummary, ApiError> {
    let query = PostQuery {
        status: Some("all".into()),
        post_id: Some(id),
        ..PostQuery::default()
    };
    let page = page(db, channel, channel.server().viewer(), &query, now).await?;
    page.pinned
        .into_iter()
        .chain(page.posts)
        .next()
        .ok_or_else(not_found)
}
