//! An edit archives the version it replaces. The opening message keeps its
//! original author, so the editor of the live version is tracked separately.
use super::{config, delivery, edit::title_ok, listing, posts::PostSummary};
use crate::{
    api::{
        ApiError, Authed, MaybeAuthed, Message, OkResp,
        access::{Proof, ResolvedChannel, ResolvedMessage, not_found, resolve_message},
        audit, messages, ok, require_guest_ok, seal,
    },
    crypt::copies,
    db::{self, ChannelKind, Db, User},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

const WIKI_REVISIONS_MAX: i64 = 50;
pub(crate) const SEALED: copies::Column = copies::Column {
    table: "post_revision_seals",
    column: "sealed",
};

/// One earlier version of a wiki opening visible to the caller.
#[derive(Debug, Serialize, ToSchema)]
pub struct ForumRevision {
    /// Revision id, also the exclusive cursor for older revisions.
    pub id: i64,
    /// Person who wrote this version. Null after account deletion.
    pub editor: Option<String>,
    /// Title at the time of the edit, if recorded.
    pub title: Option<String>,
    /// Opening text before it was replaced.
    pub content: String,
    /// Time this version was written, in Unix seconds.
    pub created_at: i64,
    /// Only moderators see hidden revisions.
    pub hidden: bool,
    /// Person who wrote the live version, for contributor counts.
    pub current_editor: Option<String>,
}

#[derive(Deserialize, IntoParams)]
pub struct RevisionQuery {
    /// Get revisions older than this revision id.
    pub cursor: Option<i64>,
}

/// An edit to the text of a shared forum opening.
#[derive(Deserialize, ToSchema)]
pub struct ForumWikiEdit {
    /// Replacement opening text. Attachments and embeds are retained.
    pub content: String,
    /// If given, reject a concurrent change to this opening text.
    pub previous: Option<String>,
}

/// The post summary and updated opening after a wiki edit or restoration.
#[derive(Serialize, ToSchema)]
pub struct ForumWikiPost {
    /// Updated post, including its title.
    pub post: PostSummary,
    /// Updated message as visible to the editor.
    pub opening: Message,
}

fn forum(root: &ResolvedMessage) -> Result<&ResolvedChannel, ApiError> {
    root.plain()?
        .channel()
        .filter(|c| c.kind() == ChannelKind::Forum && root.scope().thread_root_id().is_none())
        .ok_or_else(not_found)
}

async fn revisions(
    db: &Db,
    root: &ResolvedMessage,
    moderator: bool,
    cursor: Option<i64>,
    target: Option<i64>,
) -> Result<Vec<ForumRevision>, ApiError> {
    let channel = forum(root)?;
    // The hide timestamp survives deletion of the moderator's account.
    // Filter before opening any sealed bodies and before applying the limit.
    let rows = sqlx::query(
        "SELECT r.id,r.editor,r.title,r.content,r.created_at,r.hidden_at,s.sealed,h.editor
         FROM post_revisions r JOIN forum_posts p ON p.message_id=r.message_id
         LEFT JOIN post_revision_seals s ON s.revision_id=r.id
         LEFT JOIN post_wiki_heads h ON h.message_id=p.message_id
         WHERE p.message_id=$1 AND p.channel_id=$2 AND p.op_deleted_at IS NULL
         AND ($3=1 OR r.hidden_at IS NULL) AND r.id<$4 AND r.id=COALESCE($5,r.id)
         ORDER BY r.id DESC LIMIT 50",
    )
    .bind(root.key())
    .bind(channel.key())
    .bind(i64::from(moderator))
    .bind(cursor.unwrap_or(i64::MAX))
    .bind(target)
    .fetch_all(db)
    .await?;
    let opener = copies::Opener::of_rows(db, &rows, 6).await?;
    rows.into_iter()
        .map(|row| {
            let id: i64 = row.try_get(0)?;
            let (title, content) = match row.try_get::<Option<Vec<u8>>, _>(6)? {
                Some(record) => {
                    let plain = opener
                        .open(SEALED, &id.to_string(), &record)
                        .ok_or_else(|| ApiError::keys("This revision could not be read"))?;
                    serde_json::from_slice(&plain).map_err(ApiError::internal)?
                }
                None => (row.try_get(2)?, row.try_get(3)?),
            };
            Ok(ForumRevision {
                id,
                editor: row.try_get(1)?,
                title,
                content,
                created_at: row.try_get(4)?,
                hidden: row.try_get::<Option<i64>, _>(5)?.is_some(),
                current_editor: row.try_get(7)?,
            })
        })
        .collect()
}

#[utoipa::path(get,path="/api/v1/posts/{id}/revisions", operation_id="forum_revisions", tag="Forums",
    summary="Read a wiki's revision history", description="List up to 50 earlier versions, newest first. Hidden revisions are visible only to forum moderators.",
    params(("id"=i64,Path,description="Opening message id"),RevisionQuery),
    responses((status=200,description="Visible revisions",body=[ForumRevision])),security((),("bearer"=[])))]
pub async fn list(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Query(query): Query<RevisionQuery>,
) -> Result<Json<Vec<ForumRevision>>, ApiError> {
    let db = &state.db;
    require_guest_ok(db, user.as_ref()).await?;
    let root = resolve_message(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    let moderator = match &user {
        Some(user) => config::is_moderator(db, forum(&root)?, user).await?,
        None => false,
    };
    Ok(Json(
        revisions(db, &root, moderator, query.cursor, None).await?,
    ))
}

#[utoipa::path(post,path="/api/v1/posts/{id}/revisions/{rev}/hide",operation_id="forum_revision_hide",tag="Forums",
    summary="Hide a wiki revision", description="Moderators can remove an earlier version from public history. The audit log keeps the revision id without copying its text.",
    params(("id"=i64,Path,description="Opening message id"),("rev"=i64,Path,description="Revision id")),
    responses((status=200,description="Revision hidden",body=OkResp)),security(("bearer"=[])))]
pub async fn hide(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rev)): Path<(i64, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let root = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    let channel = forum(&root)?;
    channel.timeout_gate(db).await?;
    if !config::is_moderator(db, channel, &user).await? {
        return Err(ApiError::perm(
            "Only moderators can hide revisions",
            "moderator",
        ));
    }
    let server = channel.server();
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, server.name()).await?;
    db::messages::lock(db, &mut tx, root.key()).await?;
    let row = sqlx::query(
        "SELECT r.hidden_at FROM post_revisions r JOIN forum_posts p ON p.message_id=r.message_id
        WHERE r.id=$1 AND r.message_id=$2 AND p.channel_id=$3 AND p.op_deleted_at IS NULL",
    )
    .bind(rev)
    .bind(root.key())
    .bind(channel.key())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if row.try_get::<Option<i64>, _>(0)?.is_none() {
        sqlx::query(
            "UPDATE post_revisions SET hidden_at=$1,hidden_by=$2 WHERE id=$3 AND message_id=$4",
        )
        .bind(state.clock.unix())
        .bind(&user.username)
        .bind(rev)
        .bind(root.key())
        .execute(&mut *tx)
        .await?;
        let place = audit::channel_ref(&mut *tx, channel.id())
            .await?
            .ok_or_else(not_found)?;
        let entry = audit::Entry::new(
            server.name(),
            &server.channel_actor(channel.staff_view()),
            audit::Action::PostRevisionHide,
        )
        .target(audit::Target::with_id(
            audit::TargetKind::Message,
            id,
            Some(root.scope().author()),
        ))
        .details(
            audit::Details::new()
                .channel(&place)
                .set("revision_id", rev),
        );
        audit::record(&mut tx, entry).await?;
    }
    tx.commit().await?;
    Ok(ok())
}

/// Only this module can construct a collaborative edit. It authorizes text
/// alone, never changing attachments, embeds or the message's author.
pub(crate) struct Write<'a> {
    pub(crate) root: &'a ResolvedMessage,
    pub(crate) user: &'a User,
    pub(crate) media_removed: i64,
    moderator: bool,
    restore: Option<(i64, Option<String>)>,
    previous: Option<String>,
}

impl Write<'_> {
    pub(crate) fn restoring(&self) -> bool {
        self.restore.is_some()
    }
}

#[utoipa::path(put,path="/api/v1/posts/{id}/wiki",operation_id="forum_wiki_edit",tag="Forums",
    summary="Edit a wiki opening",description="Replace only the opening text as an eligible contributor, keeping the previous version.",
    params(("id"=i64,Path,description="Opening message id")),request_body=ForumWikiEdit,
    responses((status=200,description="Updated wiki",body=ForumWikiPost)),security(("bearer"=[])))]
pub async fn edit(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumWikiEdit>,
) -> Result<Json<ForumWikiPost>, ApiError> {
    write(&state, &user, id, Submission::Edit(req)).await
}

#[utoipa::path(post,path="/api/v1/posts/{id}/revisions/{rev}/restore",operation_id="forum_revision_restore",tag="Forums",
    summary="Restore a wiki revision",description="The original author or a moderator can restore an earlier version as a new edit.",
    params(("id"=i64,Path,description="Opening message id"),("rev"=i64,Path,description="Revision id")),
    responses((status=200,description="Updated wiki",body=ForumWikiPost)),security(("bearer"=[])))]
pub async fn restore(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rev)): Path<(i64, i64)>,
) -> Result<Json<ForumWikiPost>, ApiError> {
    write(&state, &user, id, Submission::Restore(rev)).await
}

enum Submission {
    Edit(ForumWikiEdit),
    Restore(i64),
}

async fn write(
    state: &AppState,
    user: &User,
    id: i64,
    submission: Submission,
) -> Result<Json<ForumWikiPost>, ApiError> {
    let db = &state.db;
    let root = resolve_message(db, id, Some(user), &Proof::none()).await?;
    let channel = forum(&root)?;
    channel.server().require_member()?;
    channel.timeout_gate(db).await?;
    let moderator = config::is_moderator(db, channel, user).await?;
    let owner = root.scope().author() == user.username;
    if !moderator && !owner {
        if matches!(submission, Submission::Restore(_)) {
            return Err(ApiError::perm(
                "Only the author or a moderator can restore revisions",
                "author",
            ));
        }
        let settings =
            crate::api::access_profiles::content::author(db, &user.username, false).await?;
        root.thread_right(db, id, &channel.switches(&settings))
            .await?;
        config::reply_gate(db, channel, user, id).await?;
    } else if !moderator {
        root.edit_right(db).await?;
    }
    let row = sqlx::query(
        "SELECT m.media_removed,p.wiki,p.locked_at FROM messages m
        JOIN forum_posts p ON p.message_id=m.id AND p.channel_id=m.channel_id
        WHERE m.id=$1 AND m.channel_id=$2 AND m.kind IN ('user','poll')
        AND m.fwd_source_id IS NULL AND p.op_deleted_at IS NULL",
    )
    .bind(root.key())
    .bind(channel.key())
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if !moderator && row.try_get::<Option<i64>, _>(2)?.is_some() {
        return Err(ApiError::perm("This post is locked", "locked"));
    }
    let (content, previous, restore) = match submission {
        Submission::Edit(req) => {
            if row.try_get::<i64, _>(1)? == 0 {
                return Err(ApiError::perm("This post is not a wiki", "wiki"));
            }
            (req.content, req.previous, None)
        }
        Submission::Restore(rev) => {
            let revision = revisions(db, &root, moderator, None, Some(rev))
                .await?
                .pop()
                .ok_or_else(not_found)?;
            if let Some(title) = &revision.title {
                title_ok(db, title).await?;
            }
            (revision.content, None, Some((revision.id, revision.title)))
        }
    };
    let change = Write {
        root: &root,
        user,
        moderator,
        media_removed: row.try_get(0)?,
        restore,
        previous,
    };
    let Json(opening) = Box::pin(messages::edit_wiki(state, &change, content)).await?;
    let post = listing::summary(db, channel, id, state.clock.unix()).await?;
    Ok(Json(ForumWikiPost { post, opening }))
}

pub(crate) enum Change<'a> {
    Title {
        title: &'a str,
        enable: bool,
    },
    Body {
        old: &'a str,
        new: &'a str,
        wiki: Option<&'a Write<'a>>,
    },
}

/// The caller holds the opening's message lock through commit. Lock the
/// post too so a concurrent lock, move or Stop wiki cannot pass this check.
pub(crate) async fn record(
    db: &Db,
    conn: &mut AnyConnection,
    root: &ResolvedMessage,
    user: &User,
    change: Change<'_>,
    now: i64,
) -> Result<(), ApiError> {
    let channel = forum(root)?;
    let id = root.scope().id();
    let lock = if db::is_sqlite(db) {
        ""
    } else {
        " FOR NO KEY UPDATE OF p"
    };
    let sql = format!(
        "SELECT p.wiki,p.title,p.post_type,p.locked_at,p.closed_at,
        CASE WHEN h.message_id IS NULL THEN m.author ELSE h.editor END,
        COALESCE(h.created_at,p.title_edited_at,m.edited_at,m.created_at),h.message_id
        FROM forum_posts p JOIN messages m ON m.id=p.message_id AND m.channel_id=p.channel_id
        LEFT JOIN post_wiki_heads h ON h.message_id=p.message_id
        WHERE p.message_id=$1 AND p.channel_id=$2 AND p.op_deleted_at IS NULL{lock}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(root.key())
        .bind(channel.key())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    let active = row.try_get::<i64, _>(0)? != 0;
    let title: String = row.try_get(1)?;
    let archive = match change {
        Change::Title {
            title: next,
            enable,
        } => {
            if next == title {
                return Ok(());
            }
            active || enable
        }
        Change::Body { wiki, .. } => active || wiki.is_some(),
    };
    if archive {
        let ring = db::ring(db);
        let (_, _, opened) = seal::stored_parts(ring.clone(), conn, id)
            .await?
            .ok_or_else(not_found)?;
        if opened.unreadable {
            return Err(ApiError::keys("The opening post could not be read"));
        }
        let content = opened.parts.content;
        if let Change::Body { old, new, wiki } = change {
            if old != content
                || wiki
                    .and_then(|w| w.previous.as_deref())
                    .is_some_and(|p| p != old)
            {
                return Err(ApiError::conflict(
                    StatusCode::CONFLICT,
                    "The opening changed. Reload before editing.",
                ));
            }
            if let Some(write) = wiki {
                if !write.moderator && row.try_get::<Option<i64>, _>(3)?.is_some() {
                    return Err(ApiError::perm("This post is locked", "locked"));
                }
                if !write.moderator
                    && user.username != root.scope().author()
                    && (row.try_get::<Option<i64>, _>(4)?.is_some()
                        || timed_close(conn, channel, id, now).await?)
                {
                    return Err(ApiError::perm("This post is closed", "closed"));
                }
                if let Some((rev, replacement)) = &write.restore {
                    // A moderator may have hidden it or a newer edit pruned it
                    // while filters ran. The hide path takes the same lock.
                    sqlx::query("SELECT id FROM post_revisions WHERE id=$1 AND message_id=$2 AND (hidden_at IS NULL OR $3=1)")
                        .bind(*rev).bind(root.key()).bind(i64::from(write.moderator))
                        .fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
                    if let Some(next) = replacement
                        && next != &title
                    {
                        sqlx::query("UPDATE forum_posts SET title=$1,title_edited_at=$2 WHERE message_id=$3")
                            .bind(next).bind(now).bind(root.key()).execute(&mut *conn).await?;
                    }
                } else if !active {
                    return Err(ApiError::perm("This post is not a wiki", "wiki"));
                }
            }
            let kind: String = row.try_get(2)?;
            // This edits an existing post, so keep its shape without requiring
            // permission to create a fresh announcement.
            delivery::needs(conn, id, &kind, new, root.scope().kind() == "poll", true).await?;
        }
        let sealer =
            seal::copy_sealer_of(&ring, conn, seal::Source::Server(channel.server().name()))
                .await?;
        let rev = sqlx::query_scalar::<_, i64>(
            "INSERT INTO post_revisions(message_id,editor,title,content,created_at) VALUES($1,$2,$3,$4,$5) RETURNING id")
            .bind(root.key()).bind(row.try_get::<Option<String>, _>(5)?)
            .bind(sealer.is_none().then_some(title.as_str()))
            .bind(if sealer.is_none() { content.as_str() } else { "" })
            .bind(row.try_get::<i64, _>(6)?).fetch_one(&mut *conn).await?;
        if let Some(sealer) = sealer {
            let plain = serde_json::to_vec(&(title, content)).map_err(ApiError::internal)?;
            let record = sealer.seal(SEALED, &rev.to_string(), &plain);
            sqlx::query("INSERT INTO post_revision_seals(revision_id,sealed) VALUES($1,$2)")
                .bind(rev)
                .bind(record)
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query(
            "DELETE FROM post_revisions WHERE message_id=$1 AND id <=
            (SELECT id FROM post_revisions WHERE message_id=$1 ORDER BY id DESC LIMIT 1 OFFSET $2)",
        )
        .bind(root.key())
        .bind(WIKI_REVISIONS_MAX)
        .execute(&mut *conn)
        .await?;
    } else if row.try_get::<Option<i64>, _>(7)?.is_none() {
        return Ok(());
    }
    sqlx::query("INSERT INTO post_wiki_heads(message_id,editor,created_at) VALUES($1,$2,$3)
        ON CONFLICT(message_id) DO UPDATE SET editor=excluded.editor,created_at=excluded.created_at")
        .bind(root.key()).bind(&user.username).bind(now).execute(conn).await?;
    Ok(())
}

// A solved post can already be closed even if no sweep has stamped closed_at.
async fn timed_close(
    conn: &mut AnyConnection,
    channel: &ResolvedChannel,
    id: i64,
    now: i64,
) -> Result<bool, ApiError> {
    let delay = config::stored(conn, channel.id()).await?.close_solved_after;
    if delay <= 0 {
        return Ok(false);
    }
    let sql = format!(
        "SELECT 1 FROM forum_posts p JOIN messages m ON m.id=p.answer_id
         AND m.channel_id=p.channel_id AND m.thread_root_id=p.message_id
         WHERE p.message_id=$1 AND p.channel_id=$2 AND p.last_activity_at<$3 AND {}",
        db::LIVE_MESSAGE
    );
    Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(channel.key())
        .bind(now.saturating_sub(delay))
        .fetch_optional(conn)
        .await?
        .is_some())
}

#[cfg(test)]
mod tests;
