//! Forum metadata is part of the transaction that creates the actual message.
//! Check the accepted content again, including rewrites, before it is published.
use super::{config, interactions::hot};
use crate::{
    api::{
        ApiError,
        access::{ResolvedChannel, not_found, perms::held},
    },
    db::{Db, User},
};
use sqlx::{AnyConnection, Row};

pub(crate) struct Opening {
    pub title: String,
    pub kind: String,
    pub tags: Vec<i64>,
    pub closed: bool,
    pub(super) shared_from: Option<super::relocate::Source>,
}

pub(crate) struct Write {
    channel: i64,
    root: Option<i64>,
    post: Option<Opening>,
    moderator: bool,
    bypass: bool,
    version: i64,
}

pub(crate) async fn prepare(
    db: &Db,
    channel: &ResolvedChannel,
    user: &User,
    root: Option<i64>,
    post: Option<Opening>,
) -> Result<Write, ApiError> {
    let settings = config::load(db, channel.id()).await?;
    if root.is_none() {
        let (kind, tags) = post
            .as_ref()
            .map_or((settings.default_type.as_str(), &[][..]), |p| {
                (p.kind.as_str(), p.tags.as_slice())
            });
        config::opening_gate(db, channel, user, kind, tags).await?;
    }
    Ok(Write {
        channel: channel.id(),
        root,
        post,
        version: settings.version,
        moderator: config::is_moderator(db, channel, user).await?,
        bypass: channel
            .member_rights(db)
            .await?
            .holds(held::BYPASS_SLOWMODE),
    })
}

pub(super) async fn needs(
    conn: &mut AnyConnection,
    id: i64,
    kind: &str,
    text: &str,
    poll: bool,
    moderator: bool,
) -> Result<(), ApiError> {
    match kind {
        "announcement" if !moderator => {
            return Err(ApiError::perm(
                "Only moderators can post announcements",
                "moderator",
            ));
        }
        "link" if crate::api::embeds::extract_urls(text).is_empty() => {
            return Err(ApiError::invalid("A link post needs a link", "content"));
        }
        "question" if text.trim().is_empty() => {
            return Err(ApiError::invalid("A question needs text", "content"));
        }
        "poll" if !poll => return Err(ApiError::invalid("A poll post needs a poll", "poll")),
        "media" => {
            let valid = sqlx::query("SELECT 1 FROM messages m LEFT JOIN media a ON a.id=m.media_id
                WHERE m.id=$1 AND m.media_removed=0 AND (COALESCE(a.mime,m.media_mime) LIKE 'image/%' OR COALESCE(a.mime,m.media_mime) LIKE 'video/%')")
                .bind(id).fetch_optional(conn).await?;
            if valid.is_none() {
                return Err(ApiError::invalid(
                    "A media post needs an image or video",
                    "media_id",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

impl Write {
    pub(crate) async fn record(
        &self,
        conn: &mut AnyConnection,
        user: &User,
        id: i64,
        at: i64,
        content: &str,
        poll: bool,
    ) -> Result<(), ApiError> {
        let settings = config::stored(conn, self.channel).await?;
        let (root, follow) = if let Some(root) = self.root {
            if !self.moderator && settings.close_solved_after > 0 {
                let sql = format!(
                    "SELECT 1 FROM forum_posts p JOIN messages m ON m.id=p.answer_id
                    AND m.channel_id=p.channel_id AND m.thread_root_id=p.message_id
                    WHERE p.message_id=$1 AND p.channel_id=$2 AND p.last_activity_at<$3 AND {}",
                    crate::db::LIVE_MESSAGE
                );
                if sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(root)
                    .bind(self.channel)
                    .bind(at.saturating_sub(settings.close_solved_after))
                    .fetch_optional(&mut *conn)
                    .await?
                    .is_some()
                {
                    return Err(ApiError::perm("This post is closed", "closed"));
                }
            }
            let row = sqlx::query(
                "UPDATE forum_posts SET reply_count=reply_count+1,
                last_reply_id=CASE WHEN last_reply_id<$1 THEN $1 ELSE last_reply_id END,
                last_activity_at=CASE WHEN last_activity_at<$2 THEN $2 ELSE last_activity_at END,
                archived_at=NULL, archived_by=NULL WHERE message_id=$3 AND channel_id=$4
                RETURNING closed_at, locked_at, slowmode_seconds, author",
            )
            .bind(id)
            .bind(at)
            .bind(root)
            .bind(self.channel)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(not_found)?;
            if !self.moderator {
                if row.try_get::<Option<i64>, _>(1)?.is_some() {
                    return Err(ApiError::perm("This post is locked", "locked"));
                }
                if row.try_get::<Option<i64>, _>(0)?.is_some() {
                    return Err(ApiError::perm("This post is closed", "closed"));
                }
            }
            let slow: i64 = row.try_get(2)?;
            let auto = settings.auto_follow && row.try_get::<String, _>(3)? != user.username;
            let last = if auto || (slow > 0 && !self.bypass) {
                sqlx::query_scalar::<_,i64>("SELECT created_at FROM messages WHERE thread_root_id=$1 AND author=$2 AND id<>$3 ORDER BY id DESC LIMIT 1")
                    .bind(root).bind(&user.username).bind(id).fetch_optional(&mut *conn).await?
            } else {
                None
            };
            if !self.bypass
                && slow > 0
                && let Some(wait) = last.map(|prev| prev + slow - at).filter(|t| *t > 0)
            {
                return Err(ApiError::slowmode(wait.unsigned_abs()));
            }
            (root, auto && last.is_none())
        } else {
            if self.version != settings.version {
                return Err(ApiError::conflict(
                    axum::http::StatusCode::CONFLICT,
                    "Forum settings changed. Reload and try again",
                ));
            }
            let derived;
            let post = if let Some(post) = &self.post {
                post
            } else {
                derived = Opening {
                    kind: settings.default_type.clone(),
                    tags: vec![],
                    closed: false,
                    shared_from: None,
                    title: content
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                        .unwrap_or("Untitled post")
                        .chars()
                        .take(150)
                        .collect(),
                };
                &derived
            };
            if let Some(source) = &post.shared_from {
                source.check(conn, user, self.channel).await?;
            }
            needs(conn, id, &post.kind, content, poll, self.moderator).await?;
            let closed = post.kind == "announcement" && post.closed;
            sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,post_type,created_at,last_activity_at,slowmode_seconds,hot,closed_at,closed_by)
                VALUES($1,$2,$3,$4,$5,$6,$6,$7,$8,$9,$10)")
                .bind(id).bind(self.channel).bind(&user.username).bind(&post.title).bind(&post.kind).bind(at)
                .bind(settings.reply_slowmode).bind(hot(0,at)).bind(closed.then_some(at)).bind(closed.then_some(user.username.as_str())).execute(&mut *conn).await?;
            for tag in &post.tags {
                let added = sqlx::query("INSERT INTO forum_post_tags(message_id,tag_id)
                    SELECT $1,id FROM forum_tags WHERE id=$2 AND channel_id=$3 AND (moderated=0 OR $4=1)")
                    .bind(id).bind(*tag).bind(self.channel).bind(i64::from(self.moderator)).execute(&mut *conn).await?;
                if added.rows_affected() == 0 {
                    return Err(ApiError::invalid("Choose an available tag", "tags"));
                }
            }
            (id, settings.auto_follow)
        };
        if follow {
            sqlx::query("INSERT INTO thread_follows(username, root_id, level, created_at) VALUES($1,$2,'all',$3)
                ON CONFLICT(username,root_id) DO NOTHING")
                .bind(&user.username).bind(root).bind(at.max(user.created_at)).execute(conn).await?;
        }
        Ok(())
    }
}
