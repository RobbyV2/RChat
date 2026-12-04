//! The starboard and sticky kits. A starboard reposts a message of its source channels into its
//! channel once enough members reacted with its emoji, as a post of the automation that names the
//! count and links the message; later counts edit that post, at most every `STAR_EDIT_EVERY`
//! seconds. Messages of the starboard channel, automations' posts, end-to-end encrypted messages
//! and messages the owner can't read are never reposted. A sticky posts its text again at the
//! bottom of its channel once `every` messages came after its last post and `min_seconds` passed,
//! at most every `STICKY_EVERY` seconds a channel, and deletes the post before.

use rchat_automation::eval::Id;
use rchat_automation::model::Kit;
use sqlx::Row;

use super::posts::{Into, Parts, num, owner, post};
use super::{Acted, Run, Skip};
use crate::api::ApiError;
use crate::api::access::{Proof, resolve_message};
use crate::api::messages::begin_message_write;
use crate::api::seal::{store_parts, stored_parts};
use crate::crypt::body::Opened;
use crate::ws::{Updated, WsEvent};
use rchat_content::follows::Writer;

/// How often a starboard post's count changes, in seconds.
pub const STAR_EDIT_EVERY: i64 = 10;
/// How often a sticky posts again in one channel, in seconds.
pub const STICKY_EVERY: i64 = 30;

/// The link to message `id` of `channel` in `server`, on the instance's public address when it
/// has one.
fn link(run: &Run<'_>, channel: i64, id: i64) -> String {
    let base = run
        .state
        .instance
        .public_url
        .as_ref()
        .map(|u| u.as_str().trim_end_matches('/').to_string())
        .unwrap_or_default();
    format!("{base}/s/{}/{channel}/{id}/", run.server)
}

/// Reposts the event's message to the starboard once it has enough of its emoji.
pub(super) async fn repost(run: &Run<'_>, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Starboard {
        emoji,
        threshold,
        channel,
        self_star,
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(board) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(Id::Num(source)) = run.ev.and_then(|e| e.message.clone()) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let Some(row) = sqlx::query("SELECT m.channel_id, m.author, m.thread_root_id, EXISTS(SELECT 1 FROM e2ee_bodies e WHERE e.message_id = m.id) FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.id = $1 AND c.server = $2")
        .bind(source)
        .bind(run.server)
        .fetch_optional(db)
        .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let (from, author, root): (i64, String, Option<i64>) =
        (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
    let sealed = row.try_get::<bool, _>(3).unwrap_or(false)
        || row.try_get::<i64, _>(3).is_ok_and(|n| n != 0);
    if from == board || author.starts_with("@auto:") || sealed || root.is_some() {
        return Ok(Acted::Skipped(Skip::Trigger));
    }
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if resolve_message(db, source, Some(&user), &Proof::none())
        .await
        .is_err()
    {
        return Ok(Acted::Skipped(Skip::Unseen));
    }
    let count: i64 = sqlx::query("SELECT COUNT(*) FROM reactions WHERE message_id = $1 AND emoji = $2 AND ($3 OR username <> $4)")
        .bind(source)
        .bind(emoji)
        .bind(*self_star)
        .bind(&author)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let href = link(run, from, source);
    let text = format!("{emoji} {count} {href}");
    let poster = format!("@auto:{}", run.acts.id());
    match reposted(run, board, &poster, &href).await? {
        None if count < i64::from(*threshold) => Ok(Acted::Skipped(Skip::Conditions)),
        None => {
            let to = Into {
                channel: board,
                thread: None,
                reply: None,
            };
            Box::pin(post(run, aid, to, Parts::text(&text), false)).await
        }
        Some((_, was)) if was == text => Ok(Acted::Skipped(Skip::Already)),
        Some((id, _)) => Box::pin(recount(run, board, id, &text)).await,
    }
}

/// How many of the automation's newest posts in its starboard channel it looks through for the
/// repost of a message.
const LOOK_BACK: i64 = 200;

/// The automation's post in `board` that reposted the message at `href`, with its text, among its
/// newest `LOOK_BACK` posts there, read as stored (sealed or not).
async fn reposted(
    run: &Run<'_>,
    board: i64,
    poster: &str,
    href: &str,
) -> Result<Option<(i64, String)>, ApiError> {
    let db = &run.state.db;
    let ids: Vec<i64> = sqlx::query(
        "SELECT id FROM messages WHERE channel_id = $1 AND author = $2 ORDER BY id DESC LIMIT $3",
    )
    .bind(board)
    .bind(poster)
    .bind(LOOK_BACK)
    .fetch_all(db)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<sqlx::Result<_>>()?;
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let tail = format!(" {href}");
    for id in ids {
        if let Some((_, _, Opened { parts, unreadable })) =
            stored_parts(ring.clone(), &mut conn, id).await?
            && !unreadable
            && parts.content.ends_with(&tail)
        {
            return Ok(Some((id, parts.content)));
        }
    }
    Ok(None)
}

/// Puts `text` in the starboard post `id`, at most every `STAR_EDIT_EVERY` seconds, stored as the
/// channel stores its messages.
async fn recount(run: &Run<'_>, board: i64, id: i64, text: &str) -> Result<Acted, ApiError> {
    let db = &run.state.db;
    let at = run.state.clock.unix();
    let mut conn = db.acquire().await?;
    let key = format!("star:{id}:{}", at.div_euclid(STAR_EDIT_EVERY));
    if super::super::queue::effect(&mut conn, &key, at)
        .await?
        .is_none()
    {
        return Ok(Acted::Skipped(Skip::Rate));
    }
    drop(conn);
    let (mut tx, _, writer) =
        begin_message_write(db, Some(board), None, Writer::Member, false).await?;
    let Some((
        _,
        author,
        Opened {
            mut parts,
            unreadable,
        },
    )) = stored_parts(crate::db::ring(db), &mut tx, id).await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if unreadable {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    parts.content = text.to_string();
    store_parts(&mut tx, writer.as_ref(), id, &author, &parts).await?;
    sqlx::query("UPDATE messages SET edited_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    run.state.hub.broadcast(WsEvent::MessageUpdated {
        server: Some(run.server.to_string()),
        channel_id: Some(board),
        update: Updated::stub(id, None, Some(at)),
        dm_users: Vec::new(),
    });
    Ok(Acted::Done)
}

/// Posts the sticky's text again at the bottom of its channel when enough came after it.
pub(super) async fn sticky(run: &Run<'_>, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Sticky {
        channel,
        text,
        every,
        min_seconds,
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(ch) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let poster = format!("@auto:{}", run.acts.id());
    let db = &run.state.db;
    let last = sqlx::query("SELECT id, created_at FROM messages WHERE channel_id = $1 AND author = $2 AND thread_root_id IS NULL ORDER BY id DESC LIMIT 1")
        .bind(ch)
        .bind(&poster)
        .fetch_optional(db)
        .await?;
    let (after, since) = match &last {
        Some(r) => (r.try_get::<i64, _>(0)?, r.try_get::<i64, _>(1)?),
        None => (0, 0),
    };
    let came: i64 = sqlx::query("SELECT COUNT(*) FROM messages WHERE channel_id = $1 AND id > $2 AND thread_root_id IS NULL AND author <> $3")
        .bind(ch)
        .bind(after)
        .bind(&poster)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let at = run.state.clock.unix();
    if last.is_some() && (came < i64::from(*every) || at - since < i64::from(*min_seconds)) {
        return Ok(Acted::Skipped(Skip::Conditions));
    }
    let mut conn = db.acquire().await?;
    let key = format!("sticky:{ch}:{}", at.div_euclid(STICKY_EVERY));
    if super::super::queue::effect(&mut conn, &key, at)
        .await?
        .is_none()
    {
        return Ok(Acted::Skipped(Skip::Rate));
    }
    drop(conn);
    let to = Into {
        channel: ch,
        thread: None,
        reply: None,
    };
    let acted = Box::pin(post(run, aid, to, Parts::text(text), false)).await?;
    if !matches!(acted, Acted::Done) || last.is_none() {
        return Ok(acted);
    }
    let gone = sqlx::query("DELETE FROM messages WHERE id = $1 AND author = $2")
        .bind(after)
        .bind(&poster)
        .execute(db)
        .await?
        .rows_affected();
    if gone > 0 {
        run.state.hub.broadcast(WsEvent::MessageDeleted {
            server: Some(run.server.to_string()),
            channel_id: Some(ch),
            dm_id: None,
            dm_users: None,
            id: after,
            thread_root_id: None,
            notice: Some(false),
        });
    }
    Ok(Acted::Done)
}
