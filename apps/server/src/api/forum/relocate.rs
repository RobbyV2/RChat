//! A move keeps the opening and reply ids. A share is an ordinary forward with
//! a fresh, independently editable forum post around it.
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{config, delivery, edit, interactions, listing, posts::PostSummary};
use crate::{
    api::{
        ApiError, Authed,
        access::{
            HistoryFloor, Proof, ResolvedChannel, ResolvedMessage, not_found, resolve_message,
        },
        audit,
        messages::{self, SendReq},
        seal,
    },
    db::{self, ChannelKind, Db, User},
    state::AppState,
};

const FORUM_MOVE_MAX_REPLIES: i64 = 10_000;

/// Move an opening post and its replies to another forum on the same server.
#[derive(Deserialize, ToSchema)]
pub struct ForumMove {
    /// Another forum on the same server.
    pub channel_id: i64,
}

/// Share a visible post by forwarding its opening into a new forum post.
#[derive(Deserialize, ToSchema)]
pub struct ForumShare {
    /// The forum that will hold the forward.
    pub channel_id: i64,
    /// Defaults to the title of the original opening post.
    pub title: Option<String>,
    /// Defaults to the destination's default post type.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Only tags from the destination forum are accepted.
    #[serde(default)]
    pub tags: Vec<i64>,
}

/// The place the reader actually opened. Both writes check it again on
/// their own connection, after waiting for any competing move.
pub(super) struct Source {
    post: i64,
    channel: i64,
}

impl Source {
    pub(super) async fn check(
        &self,
        conn: &mut AnyConnection,
        user: &User,
        to: i64,
    ) -> Result<(), ApiError> {
        // Lock the opening before its forum row, in the same order as wiki edits.
        let lock = if conn.backend_name() == "PostgreSQL" {
            " FOR SHARE OF m,c,d,a,b"
        } else {
            ""
        };
        let sql = format!(
            "SELECT 1 FROM messages m
             JOIN forum_posts p ON p.message_id=m.id AND p.channel_id=m.channel_id
             JOIN channels c ON c.id=m.channel_id JOIN channels d ON d.id=$3
             JOIN members a ON a.server=c.server AND a.username=$4
             JOIN members b ON b.server=d.server AND b.username=$4
             WHERE m.id=$1 AND m.channel_id=$2 AND m.thread_root_id IS NULL
               AND p.op_deleted_at IS NULL AND m.e2ee=0 AND m.body IS NULL AND m.expires_at IS NULL
               AND c.subkind='forum' AND d.subkind='forum' AND (c.sensitive=0 OR d.sensitive<>0)
               AND NOT EXISTS (SELECT 1 FROM e2ee_spaces e WHERE e.server IN (c.server,d.server) AND e.state='on')
               AND {}{lock}", db::LIVE_MESSAGE
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.post)
            .bind(self.channel)
            .bind(to)
            .bind(&user.username)
            .fetch_optional(conn)
            .await?
            .ok_or_else(not_found)?;
        Ok(())
    }
}

async fn places(
    db: &Db,
    user: &User,
    id: i64,
    to: i64,
) -> Result<(ResolvedMessage, ResolvedChannel), ApiError> {
    let root = resolve_message(db, id, Some(user), &Proof::none()).await?;
    let from = root
        .channel()
        .filter(|ch| {
            ch.kind() == ChannelKind::Forum
                && root.scope().thread_root_id().is_none()
                && root.scope().expires_at().is_none()
        })
        .ok_or_else(not_found)?;
    from.server().member()?;
    let target = config::forum_channel(db, to, user).await?;
    target.server().member()?;
    from.timeout_gate(db).await?;
    target.timeout_gate(db).await?;
    root.plain()?;
    if from.id() == to {
        return Err(ApiError::invalid("Choose another forum", "channel_id"));
    }
    if from.sensitive() && !target.sensitive() {
        return Err(ApiError::perm(
            "Choose a forum marked sensitive",
            "sensitive",
        ));
    }
    if sqlx::query("SELECT 1 FROM e2ee_spaces WHERE server IN ($1,$2) AND state='on' LIMIT 1")
        .bind(from.server().key())
        .bind(target.server().key())
        .fetch_optional(db)
        .await?
        .is_some()
    {
        return Err(ApiError::perm("Unavailable in encrypted spaces", "e2ee"));
    }
    Ok((root, target))
}

/// Forward just the opening message. The normal sender enforces both forwarding
/// switches, destination posting and tag rules, media policy and slow mode.
#[utoipa::path(post, path="/api/v1/posts/{id}/share", operation_id="forum_post_share", tag="Forums",
    summary="Share a forum post", description="Forward the opening message as a new post in another forum. Replies stay with the original.",
    params(("id"=i64,Path,description="Opening message id")), request_body=ForumShare,
    responses((status=200,description="New post",body=PostSummary)),security(("bearer"=[])))]
pub async fn share(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumShare>,
) -> Result<Json<PostSummary>, ApiError> {
    // Neither a public read nor an instance staff override grants membership.
    let user = user.plain();
    let db = &state.db;
    let (root, target) = places(db, &user, id, req.channel_id).await?;
    let from = root.channel().ok_or_else(not_found)?;
    let source_title = sqlx::query_scalar::<_, String>(
        "SELECT p.title FROM forum_posts p JOIN messages m ON m.id=p.message_id AND m.channel_id=p.channel_id
         WHERE p.message_id=$1 AND p.channel_id=$2 AND p.op_deleted_at IS NULL AND m.body IS NULL",
    )
    .bind(root.key())
    .bind(from.key())
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let title = req.title.unwrap_or(source_title).trim().to_owned();
    edit::title_ok(db, &title).await?;
    let kind = match req.kind {
        Some(kind) => kind,
        None => config::load(db, target.id()).await?.default_type,
    };
    let opening = delivery::Opening {
        title,
        kind,
        tags: req.tags,
        closed: false,
        shared_from: Some(Source {
            post: id,
            channel: from.id(),
        }),
    };
    let mut req = SendReq::text(String::new(), None);
    req.forward_of = Some(id);
    let copy = messages::send_forum_post(&state, &user, target.id(), req, opening).await?;
    Ok(Json(
        listing::summary(db, &target, copy.id, state.clock.unix()).await?,
    ))
}

/// Move a whole thread between two forums moderated by the caller.
#[utoipa::path(post, path="/api/v1/posts/{id}/move", operation_id="forum_post_move", tag="Forums",
    summary="Move a forum post", description="Moderators of both forums can move a post and its replies on the same server. Forum tags, pins and FAQ placement are removed.",
    params(("id"=i64,Path,description="Opening message id")), request_body=ForumMove,
    responses((status=200,description="Moved post",body=PostSummary),
        (status=409,description="This thread cannot be moved")),security(("bearer"=[])))]
pub async fn move_post(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumMove>,
) -> Result<Json<PostSummary>, ApiError> {
    let user = user.plain();
    let db = &state.db;
    let (root, target) = places(db, &user, id, req.channel_id).await?;
    let from = root.channel().ok_or_else(not_found)?;
    if from.server().name() != target.server().name() {
        return Err(ApiError::invalid(
            "Choose a forum on this server",
            "channel_id",
        ));
    }
    for channel in [from, &target] {
        if !config::is_moderator(db, channel, &user).await? {
            return Err(ApiError::perm("You must moderate both forums", "moderator"));
        }
    }
    if !target
        .history_floor(db)
        .await?
        .admits(root.scope().created_at(), root.scope().author())
    {
        return Err(not_found());
    }
    let history = from.history_floor(db).await?;
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, from.server().name()).await?;
    Source {
        post: id,
        channel: from.id(),
    }
    .check(&mut tx, &user, target.id())
    .await?;
    let (text_only, _, floors) =
        seal::channel_place(&mut tx, db::is_sqlite(db), target.id()).await?;
    if floors.floor().is_some() {
        return Err(conflict("Cannot move posts in encrypted storage"));
    }
    transfer(&mut tx, &root, from, &target, text_only, &history).await?;
    let old = audit::channel_ref(&mut *tx, from.id())
        .await?
        .ok_or_else(not_found)?;
    let new = audit::channel_ref(&mut *tx, target.id())
        .await?
        .ok_or_else(not_found)?;
    let entry = audit::message_entry(
        from.server().name(),
        &from.server().channel_actor(false),
        audit::Action::PostMove,
        id,
        root.scope().author(),
        &new,
    )
    .details(audit::Details::new().channel(&new).mention(&old).change(
        "channel",
        old.value(),
        new.value(),
    ));
    audit::record(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(Json(
        listing::summary(db, &target, id, state.clock.unix()).await?,
    ))
}

fn conflict(message: &str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, message)
}

async fn transfer(
    conn: &mut AnyConnection,
    root: &ResolvedMessage,
    from: &ResolvedChannel,
    target: &ResolvedChannel,
    text_only: bool,
    history: &HistoryFloor,
) -> Result<(), ApiError> {
    // Take the same row lock as delivery::Write::record. A concurrent reply
    // either commits before the count or fails its old-channel predicate.
    let row = sqlx::query(
        "UPDATE forum_posts SET channel_id=$1,moved_from=$2,
        pin_position=NULL,faq_position=NULL,faq_question=NULL
        WHERE message_id=$3 AND channel_id=$2 AND op_deleted_at IS NULL
        RETURNING reply_count,ups,downs,created_at",
    )
    .bind(target.key())
    .bind(from.key())
    .bind(root.key())
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    // Bound the scan even when the cached count predates a counter repair.
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM
        (SELECT id FROM messages WHERE thread_root_id=$1 LIMIT $2) replies",
    )
    .bind(root.key())
    .bind(FORUM_MOVE_MAX_REPLIES + 1)
    .fetch_one(&mut *conn)
    .await?;
    if count.max(row.try_get(0)?) > FORUM_MOVE_MAX_REPLIES {
        return Err(conflict(
            "A post with more than 10000 replies cannot be moved",
        ));
    }
    let config = config::stored(conn, target.id()).await?;
    let downs = if matches!(config.votes, config::ForumVotes::Updown) {
        row.try_get::<i64, _>(2)?
    } else {
        0
    };
    let score = row.try_get::<i64, _>(1)? - downs;
    sqlx::query("UPDATE forum_posts SET score=$1,hot=$2 WHERE message_id=$3")
        .bind(score)
        .bind(interactions::hot(score, row.try_get(3)?))
        .bind(root.key())
        .execute(&mut *conn)
        .await?;

    // Sealed bodies bind the channel id. Timed or already published messages
    // also have channel-specific delivery rules. Never leave half a thread behind.
    // The channel unread watermark is MAX(top-level message id) at read time.
    let update = sqlx::query("UPDATE messages SET channel_id=$1,pinned_at=NULL,pinned_by=NULL
        WHERE channel_id=$2 AND (id=$3 OR thread_root_id=$3)
          AND e2ee=0 AND body IS NULL AND expires_at IS NULL
          AND (created_at >= $5 OR author = $6)
          AND ($4=0 OR (media_id IS NULL AND media_filename IS NULL AND kind<>'poll'
            AND webhook_embeds IS NULL AND NOT EXISTS (SELECT 1 FROM poll_snapshots s WHERE s.message_id=messages.id)
            AND NOT EXISTS (SELECT 1 FROM message_embeds e WHERE e.message_id=messages.id)))
          AND NOT EXISTS (SELECT 1 FROM polls p WHERE p.message_id=messages.id AND p.body IS NOT NULL)
          AND NOT EXISTS (SELECT 1 FROM poll_snapshots s WHERE s.message_id=messages.id AND s.body IS NOT NULL)
          AND NOT EXISTS (SELECT 1 FROM poll_options o WHERE o.message_id=messages.id AND o.body IS NOT NULL)
          AND NOT EXISTS (SELECT 1 FROM published_messages p WHERE p.message_id=messages.id)")
        .bind(target.key()).bind(from.key()).bind(root.key()).bind(i64::from(text_only));
    let moved = history.bind(update).execute(&mut *conn).await?;
    if moved.rows_affected() != (count + 1) as u64 {
        return Err(conflict(
            "This thread contains messages that cannot be moved",
        ));
    }
    // Remove old channel pin links and quotes that would point outside their
    // original channel. Thread-internal reply_to links keep working.
    sqlx::query(
        "UPDATE messages SET pin_message_id=NULL WHERE channel_id=$1 AND pin_message_id IN
         (SELECT id FROM messages WHERE id=$2 OR thread_root_id=$2)",
    )
    .bind(from.key())
    .bind(root.key())
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE messages SET reply_to=NULL,reply_mention=0
        WHERE (channel_id=$1 AND reply_to=$2 AND thread_root_id IS NULL) OR (id=$2 AND reply_to IS NOT NULL)")
        .bind(from.key()).bind(root.key()).execute(&mut *conn).await?;
    sqlx::query("DELETE FROM forum_post_tags WHERE message_id=$1")
        .bind(root.key())
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE pings SET scope=$1 WHERE scope=$2 AND message_id IN
        (SELECT id FROM messages WHERE id=$3 OR thread_root_id=$3)",
    )
    .bind(format!("c{}", target.id()))
    .bind(format!("c{}", from.id()))
    .bind(root.key())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE group_pings SET channel_id=$1 WHERE channel_id=$2 AND message_id IN
        (SELECT id FROM messages WHERE id=$3 OR thread_root_id=$3)",
    )
    .bind(target.key())
    .bind(from.key())
    .bind(root.key())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
