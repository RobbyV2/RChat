//! A forum exposes counts and the viewer's own choice. A voter key never
//! crosses the database boundary, even when a message has only one vote.
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::{
    config::{self, ForumVotes},
    offline::voter_key,
};
use crate::{
    api::{
        ApiError, Authed, OkResp,
        access::{HistoryFloor, Proof, ResolvedChannel, not_found, resolve_message},
        ok,
    },
    db::{self, ChannelKind, Db, LIVE_MESSAGE, User},
    state::AppState,
};

/// The new vote on a forum post or reply.
#[derive(Deserialize, ToSchema)]
pub struct ForumVoteReq {
    /// One for up, minus one for down. DELETE removes the vote.
    pub value: i64,
}

/// Vote totals and the current reader's own vote on a forum message.
#[derive(Debug, Serialize, ToSchema)]
pub struct ForumTally {
    /// Opening or reply message.
    pub id: i64,
    /// Number of upvotes.
    pub ups: i64,
    /// Number of downvotes.
    pub downs: i64,
    /// Only the caller's choice. Zero when they have not voted.
    pub mine: i64,
}

#[derive(Deserialize, IntoParams)]
pub struct ForumEngagementQuery {
    /// Up to 100 comma-separated reply ids. The opening is always included.
    pub replies: Option<String>,
}

/// How the current reader follows a thread.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct ForumFollow {
    /// Notify on all replies or only on mentions.
    pub level: String,
}

pub(super) async fn voter(db: &Db, channel: &ResolvedChannel, user: &User) -> sqlx::Result<String> {
    Ok(voter_key(
        &db::pepper(db).await?,
        &user.username,
        user.created_at,
        channel.server().name(),
    ))
}

pub(super) fn hot(score: i64, created: i64) -> i64 {
    let age = (created - 1_134_028_003).saturating_mul(2000).div_euclid(9);
    let strength = (score.unsigned_abs().max(1) as f64).log10() * 10_000_000.0;
    age + score.signum() * strength.trunc() as i64
}

pub(super) async fn mode_changed(
    conn: &mut AnyConnection,
    channel: i64,
    mode: ForumVotes,
) -> sqlx::Result<()> {
    let rows = sqlx::query(
        "SELECT message_id,created_at,ups,downs FROM forum_posts WHERE channel_id=$1 AND downs>0",
    )
    .bind(channel)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let downs = if matches!(mode, ForumVotes::Updown) {
            row.try_get::<i64, _>(3)?
        } else {
            0
        };
        let score = row.try_get::<i64, _>(2)? - downs;
        sqlx::query("UPDATE forum_posts SET score=$2, hot=$3 WHERE message_id=$1")
            .bind(row.try_get::<i64, _>(0)?)
            .bind(score)
            .bind(hot(score, row.try_get(1)?))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

// The caller must hold the server write lock. Both materialized copies
// change in the same transaction as the voter's row.
async fn recount(conn: &mut AnyConnection, id: i64) -> sqlx::Result<(i64, i64)> {
    let row = sqlx::query(
        "SELECT COUNT(CASE WHEN value=1 THEN 1 END), COUNT(CASE WHEN value=-1 THEN 1 END)
         FROM votes WHERE message_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    let ups: i64 = row.try_get(0)?;
    let downs: i64 = row.try_get(1)?;
    sqlx::query(
        "INSERT INTO vote_totals(message_id, ups, downs) VALUES($1,$2,$3)
         ON CONFLICT(message_id) DO UPDATE SET ups=excluded.ups, downs=excluded.downs",
    )
    .bind(id)
    .bind(ups)
    .bind(downs)
    .execute(&mut *conn)
    .await?;
    if let Some(created) =
        sqlx::query_scalar::<_, i64>("SELECT created_at FROM forum_posts WHERE message_id=$1")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?
    {
        let score = if downs == 0 {
            ups
        } else {
            let raw = sqlx::query_scalar::<_,String>("SELECT s.config FROM forum_settings s JOIN forum_posts p ON p.channel_id=s.channel_id WHERE p.message_id=$1")
                .bind(id).fetch_optional(&mut *conn).await?;
            if raw
                .and_then(|s| serde_json::from_str::<config::ForumConfig>(&s).ok())
                .is_some_and(|cfg| matches!(cfg.votes, ForumVotes::Updown))
            {
                ups - downs
            } else {
                ups
            }
        };
        sqlx::query(
            "UPDATE forum_posts SET ups=$2, downs=$3, score=$4, hot=$5 WHERE message_id=$1",
        )
        .bind(id)
        .bind(ups)
        .bind(downs)
        .bind(score)
        .bind(hot(score, created))
        .execute(conn)
        .await?;
    }
    Ok((ups, downs))
}

pub(crate) async fn forget(
    db: &Db,
    conn: &mut AnyConnection,
    username: &str,
    server: Option<&str>,
) -> sqlx::Result<()> {
    let Some(since) =
        sqlx::query_scalar::<_, i64>("SELECT created_at FROM users WHERE username=$1")
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(());
    };
    let pepper = db::pepper(db).await?;
    let servers = match server {
        Some(name) => vec![name.to_owned()],
        None => {
            sqlx::query_scalar::<_, String>("SELECT name FROM servers ORDER BY name")
                .fetch_all(&mut *conn)
                .await?
        }
    };
    for name in servers {
        let voter = voter_key(&pepper, username, since, &name);
        let ids = sqlx::query_scalar::<_, i64>(
            "DELETE FROM votes WHERE voter=$1 AND server=$2 RETURNING message_id",
        )
        .bind(voter)
        .bind(name)
        .fetch_all(&mut *conn)
        .await?;
        for id in ids {
            recount(conn, id).await?;
        }
    }
    Ok(())
}

async fn choose(
    state: &AppState,
    user: &User,
    id: i64,
    value: i64,
) -> Result<Json<ForumTally>, ApiError> {
    let db = &state.db;
    let message = resolve_message(db, id, Some(user), &Proof::none()).await?;
    let channel = message
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum)
        .ok_or_else(not_found)?;
    let scope = message.scope();
    let root = scope.thread_root_id().unwrap_or(id);
    if root != id {
        channel.message_scope(db, root).await?;
    }
    if !matches!(scope.kind(), "user" | "poll") || !channel.can_send_text(db).await? {
        return Err(ApiError::perm(
            "You cannot vote in this forum",
            "SendMessages",
        ));
    }
    if scope.author() == user.username {
        return Err(ApiError::invalid(
            "You cannot vote on your own message",
            "value",
        ));
    }
    let server = channel.server().name();
    let key = voter(db, channel, user).await?;
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, server).await?;
    let settings = config::stored(&mut tx, channel.id()).await?;
    if matches!(settings.votes, ForumVotes::Off) {
        return Err(ApiError::invalid("Votes are off in this forum", "value"));
    }
    if value == -1 && !matches!(settings.votes, ForumVotes::Updown) {
        return Err(ApiError::invalid(
            "Downvotes are off in this forum",
            "value",
        ));
    }
    let sql = format!("SELECT 1 FROM messages m JOIN forum_posts p ON p.message_id=$1 AND p.channel_id=m.channel_id
        WHERE m.id=$2 AND m.channel_id=$3 AND COALESCE(m.thread_root_id,m.id)=$1 AND {LIVE_MESSAGE}");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(root)
        .bind(message.key())
        .bind(channel.key())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    if value == 0 {
        sqlx::query("DELETE FROM votes WHERE message_id=$1 AND voter=$2")
            .bind(message.key())
            .bind(&key)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("INSERT INTO votes(message_id,voter,server,value,created_at) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(message_id,voter) DO UPDATE SET value=excluded.value,created_at=excluded.created_at")
            .bind(message.key()).bind(&key).bind(channel.server().key()).bind(value)
            .bind(state.clock.unix()).execute(&mut *tx).await?;
    }
    let (ups, downs) = recount(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(ForumTally {
        id,
        ups,
        downs: if matches!(settings.votes, ForumVotes::Updown) {
            downs
        } else {
            0
        },
        mine: value,
    }))
}

#[utoipa::path(put, path="/api/v1/messages/{id}/vote", operation_id="forum_vote", tag="Forums",
    summary="Vote on a forum post or reply", description="Set or replace your own vote on a readable forum message.",
    params(("id"=i64, Path, description="Forum message id")), request_body=ForumVoteReq,
    responses((status=200,description="Counts and the caller's vote",body=ForumTally)),security(("bearer"=[])))]
pub async fn vote(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumVoteReq>,
) -> Result<Json<ForumTally>, ApiError> {
    if !matches!(req.value, -1 | 1) {
        return Err(ApiError::invalid("Choose 1 or -1", "value"));
    }
    choose(&state, &user, id, req.value).await
}

#[utoipa::path(delete, path="/api/v1/messages/{id}/vote", operation_id="forum_clear_vote", tag="Forums",
    summary="Remove your forum vote", description="Clear your vote without disclosing other voters.",
    params(("id"=i64, Path, description="Forum message id")),
    responses((status=200,description="Updated counts",body=ForumTally)),security(("bearer"=[])))]
pub async fn clear_vote(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<ForumTally>, ApiError> {
    choose(&state, &user, id, 0).await
}

#[utoipa::path(get, path="/api/v1/posts/{id}/engagement", operation_id="forum_engagement", tag="Forums",
    summary="Read forum vote totals", description="Get counts and your vote for the opening and requested visible replies in this post.",
    params(("id"=i64, Path, description="Opening message id"), ForumEngagementQuery),
    responses((status=200,description="Visible messages with vote totals",body=[ForumTally])),security(("bearer"=[])))]
pub async fn engagement(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<ForumEngagementQuery>,
) -> Result<Json<Vec<ForumTally>>, ApiError> {
    let db = &state.db;
    let root = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    let channel = root
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum && root.scope().thread_root_id().is_none())
        .ok_or_else(not_found)?;
    let settings = config::load(db, channel.id()).await?;
    if matches!(settings.votes, ForumVotes::Off) {
        return Ok(Json(vec![]));
    }
    let mut ids = vec![id.to_string()];
    if let Some(raw) = q.replies.filter(|s| !s.is_empty()) {
        for item in raw.split(',') {
            let reply = item
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0 && ids.len() <= 100)
                .ok_or_else(|| ApiError::invalid("Expected at most 100 reply ids", "replies"))?;
            ids.push(reply.to_string());
        }
    }
    let floor = channel.history_floor(db).await?;
    let readable = HistoryFloor::sql("m.created_at", "m.author", 4);
    let sql = format!("SELECT m.id, COALESCE(t.ups,0), COALESCE(t.downs,0), COALESCE(v.value,0)
        FROM messages m JOIN forum_posts p ON p.channel_id=m.channel_id AND p.message_id=$1
        LEFT JOIN vote_totals t ON t.message_id=m.id
        LEFT JOIN votes v ON v.message_id=m.id AND v.voter=$2
        WHERE m.id IN ({}) AND m.channel_id=$3 AND COALESCE(m.thread_root_id,m.id)=$1 AND {readable} AND {LIVE_MESSAGE}
        ORDER BY m.id", ids.join(","));
    let rows = floor
        .bind(
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(root.key())
                .bind(voter(db, channel, &user).await?)
                .bind(channel.key()),
        )
        .fetch_all(db)
        .await?;
    let down = matches!(settings.votes, ForumVotes::Updown);
    let mut tallies = Vec::with_capacity(rows.len());
    for row in rows {
        let mine: i64 = row.try_get(3)?;
        tallies.push(ForumTally {
            id: row.try_get(0)?,
            ups: row.try_get(1)?,
            downs: if down { row.try_get(2)? } else { 0 },
            mine: if down { mine } else { mine.max(0) },
        });
    }
    Ok(Json(tallies))
}

/// Only active follow levels may appear in listings, downloads and notifications.
pub(super) const FOLLOWING: &str = "f.level IN ('all','mentions')";

async fn set_follow(
    state: &AppState,
    user: &User,
    id: i64,
    level: Option<&str>,
) -> Result<(), ApiError> {
    let root = resolve_message(&state.db, id, Some(user), &Proof::none()).await?;
    let channel = root.thread_channel().map_err(|_| not_found())?;
    if !matches!(channel.kind(), ChannelKind::Text | ChannelKind::Forum)
        || !channel.server().is_member()
    {
        return Err(not_found());
    }
    // Deleted replies can make a later reply look like the first. Keep the forum
    // opt-out so automatic following cannot overwrite the reader's choice.
    let level = level.or((channel.kind() == ChannelKind::Forum).then_some("off"));
    if let Some(level) = level {
        let changed = sqlx::query("INSERT INTO thread_follows(username,root_id,level,created_at)
            SELECT $1, m.id, $2, $3 FROM messages m JOIN channels c ON c.id=m.channel_id
            WHERE m.id=$4 AND c.id=$5 AND c.kind='text'
            AND (COALESCE(c.subkind,'')<>'forum' OR EXISTS (
                SELECT 1 FROM forum_posts p WHERE p.message_id=m.id AND p.channel_id=c.id))
            ON CONFLICT(username,root_id) DO UPDATE SET level=excluded.level,created_at=excluded.created_at")
            .bind(&user.username).bind(level).bind(state.clock.unix().max(user.created_at)).bind(root.key()).bind(channel.key()).execute(&state.db).await?;
        if changed.rows_affected() == 0 {
            return Err(not_found());
        }
    } else {
        sqlx::query(
            "DELETE FROM thread_follows WHERE root_id=$1 AND username=$2 AND created_at >= $3",
        )
        .bind(root.key())
        .bind(&user.username)
        .bind(user.created_at)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

#[utoipa::path(put, path="/api/v1/messages/{id}/follow", operation_id="forum_follow", tag="Forums",
    summary="Follow a forum post or thread", description="Set the notification level for your own account.",
    params(("id"=i64, Path, description="Opening message id")), request_body=ForumFollow,
    responses((status=200,description="Your current follow level",body=ForumFollow)),security(("bearer"=[])))]
pub async fn follow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumFollow>,
) -> Result<Json<ForumFollow>, ApiError> {
    if !matches!(req.level.as_str(), "all" | "mentions") {
        return Err(ApiError::invalid("Choose all or mentions", "level"));
    }
    set_follow(&state, &user, id, Some(&req.level)).await?;
    Ok(Json(req))
}

#[utoipa::path(delete, path="/api/v1/messages/{id}/follow", operation_id="forum_unfollow", tag="Forums",
    summary="Stop following a forum post or thread", description="Remove your account's follow setting for this post.",
    params(("id"=i64, Path, description="Opening message id")),
    responses((status=200,description="No longer following",body=OkResp)),security(("bearer"=[])))]
pub async fn unfollow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    set_follow(&state, &user, id, None).await?;
    Ok(ok())
}
