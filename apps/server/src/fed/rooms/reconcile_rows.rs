//! SQL projection for a verified change in display. The log owns message
//! bodies. Only a row that this module parked is eligible for restoration.
use super::*;

#[derive(Serialize, Deserialize)]
struct Entry {
    author: String,
    created: i64,
    edited: Option<i64>,
    thread: Option<i64>,
    reply: Option<i64>,
    mention: i64,
    previews: i64,
    embeds_hidden: i64,
    search_root: Option<i64>,
    groups: Option<String>,
    media: Option<String>,
    filename: Option<String>,
    removed: i64,
    spoiler: i64,
    media_kind: String,
    hoster: Option<String>,
    expires: Option<i64>,
    size: Option<i64>,
    mime: Option<String>,
    sha256: Option<String>,
    alt: Option<String>,
}

pub(super) async fn park(
    tx: &mut AnyConnection,
    room: &Room,
    post: &Post,
) -> Result<Option<Notice>, ApiError> {
    let row = sqlx::query(
        "SELECT m.author,m.content,m.created_at,m.edited_at,m.thread_root_id,m.reply_to,m.reply_mention,
          m.no_previews,m.embeds_hidden,m.search_root_at,m.group_mentions,
          m.media_id,m.media_filename,m.media_removed,m.media_spoiler,m.media_kind,
          m.media_hoster,m.media_expires_at,m.media_size,m.media_mime,m.media_sha256,m.media_alt
         FROM messages m JOIN channels c ON c.id=m.channel_id
         WHERE m.id=$1 AND m.channel_id=$2 AND c.server=$3 AND m.dm_id IS NULL AND m.kind='user'
          AND m.e2ee=0 AND m.body IS NULL AND m.expires_at IS NULL AND m.webhook_id IS NULL
          AND m.fwd_author IS NULL",
    )
    .bind(post.id)
    .bind(post.channel)
    .bind(&room.server)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        // An absent post may have been independently deleted. Never create
        // a restoration ticket for a row which was not actually present.
        if sqlx::query("SELECT 1 FROM messages WHERE id=$1")
            .bind(post.id)
            .fetch_optional(tx)
            .await?
            .is_some()
        {
            return Err(invalid());
        }
        return Ok(None);
    };
    let entry = Entry {
        author: row.try_get("author")?,
        created: row.try_get("created_at")?,
        edited: row.try_get("edited_at")?,
        thread: row.try_get("thread_root_id")?,
        reply: row.try_get("reply_to")?,
        mention: row.try_get("reply_mention")?,
        previews: row.try_get("no_previews")?,
        embeds_hidden: row.try_get("embeds_hidden")?,
        search_root: row.try_get("search_root_at")?,
        groups: row.try_get("group_mentions")?,
        media: row.try_get("media_id")?,
        filename: row.try_get("media_filename")?,
        removed: row.try_get("media_removed")?,
        spoiler: row.try_get("media_spoiler")?,
        media_kind: row.try_get("media_kind")?,
        hoster: row.try_get("media_hoster")?,
        expires: row.try_get("media_expires_at")?,
        size: row.try_get("media_size")?,
        mime: row.try_get("media_mime")?,
        sha256: row.try_get("media_sha256")?,
        alt: row.try_get("media_alt")?,
    };
    if entry.thread != post.thread || row.try_get::<String, _>("content")? != post.before.text {
        return Err(invalid());
    }
    let bytes = serde_json::to_vec(&entry).map_err(ApiError::internal)?;
    sqlx::query(
        "INSERT INTO fed_room_parked(room,event,message,channel,entry) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(&room.id)
    .bind(&post.event)
    .bind(post.id)
    .bind(post.channel)
    .bind(bytes)
    .execute(&mut *tx)
    .await?;
    // Children must have been parked first. A cascade must not consume
    // any reply from outside the verified batch.
    let deleted = sqlx::query(
        "DELETE FROM messages WHERE id=$1 AND channel_id=$2 AND author=$3 AND content=$4
         AND NOT EXISTS(SELECT 1 FROM messages child WHERE child.thread_root_id=$1)",
    )
    .bind(post.id)
    .bind(post.channel)
    .bind(&entry.author)
    .bind(&post.before.text)
    .execute(tx)
    .await?;
    if deleted.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok(Some(Notice::new(post, Kind::Removed)))
}

pub(super) async fn restore(
    tx: &mut AnyConnection,
    room: &Room,
    post: &Post,
) -> Result<Option<Notice>, ApiError> {
    let stored: Option<(Vec<u8>,String)> = sqlx::query_as(
        "SELECT p.entry,i.member FROM fed_room_parked p JOIN fed_room_log l
          ON l.room=p.room AND l.event=p.event AND l.message=p.message
         JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author AND i.dk=l.dev
         JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch AND k.channel=p.channel
         JOIN channels c ON c.id=p.channel AND c.server=$5
         WHERE p.room=$1 AND p.event=$2 AND p.message=$3 AND p.channel=$4
           AND ((i.uid IS NOT NULL AND EXISTS(SELECT 1 FROM users u WHERE u.uid=i.uid AND u.username=i.member
             AND u.password_hash<>'!purging')) OR (i.uid IS NULL AND EXISTS(SELECT 1 FROM fed_people f
             WHERE f.host=i.door AND f.name=i.member AND f.gone_at IS NULL)
             AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=i.member)))",
    ).bind(&room.id).bind(&post.event).bind(post.id).bind(post.channel).bind(&room.server)
        .fetch_optional(&mut *tx).await?;
    let Some((bytes, author)) = stored else {
        return Ok(None);
    };
    let e: Entry = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if e.thread != post.thread || author != e.author {
        return Err(invalid());
    }
    if let Some(root) = e.thread
        && sqlx::query(
            "SELECT 1 FROM messages WHERE id=$1 AND channel_id=$2 AND thread_root_id IS NULL",
        )
        .bind(root)
        .bind(post.channel)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let edited = post.after.at.or_else(|| {
        (post.before.text == post.after.text)
            .then_some(e.edited)
            .flatten()
    });
    // The original insert already allocated this id. PostgreSQL declares
    // messages.id GENERATED ALWAYS, while SQLite accepts the id directly.
    let override_id = if tx.backend_name() == "PostgreSQL" {
        "OVERRIDING SYSTEM VALUE"
    } else {
        ""
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO messages(id,channel_id,author,created_at,content,edited_at,thread_root_id,reply_to,reply_mention,
            no_previews,embeds_hidden,search_root_at,group_mentions,
            media_id,media_filename,media_removed,media_spoiler,media_kind,media_hoster,media_expires_at,
            media_size,media_mime,media_sha256,media_alt) {override_id}
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24)"
    ))).bind(post.id).bind(post.channel).bind(e.author).bind(e.created).bind(&post.after.text).bind(edited)
        .bind(e.thread).bind(e.reply).bind(e.mention).bind(e.previews).bind(e.embeds_hidden)
        .bind(e.search_root).bind(e.groups)
        .bind(e.media).bind(e.filename).bind(e.removed).bind(e.spoiler).bind(e.media_kind).bind(e.hoster)
        .bind(e.expires).bind(e.size).bind(e.mime).bind(e.sha256).bind(e.alt).execute(&mut *tx).await?;
    files::restored(tx, &room.id, &post.event, post.id).await?;
    choices(tx, room, post).await?;
    sqlx::query("DELETE FROM fed_room_parked WHERE room=$1 AND event=$2 AND message=$3")
        .bind(&room.id)
        .bind(&post.event)
        .bind(post.id)
        .execute(tx)
        .await?;
    Ok(Some(Notice::new(post, Kind::Restored)))
}

/// Only replay a choice that both the evaluator and the durable,
/// already admitted interaction register name. A parked message can
/// outlive an unpin, a removed reaction or the actor's original account.
async fn choices(tx: &mut AnyConnection, room: &Room, post: &Post) -> Result<(), ApiError> {
    let rows: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT v.event,v.emoji,i.member,v.stamp,i.joined FROM fed_room_choices v
         JOIN fed_room_log l ON l.room=v.room AND l.event=v.event AND l.layer='c'
         JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author AND i.dk=l.dev
         WHERE v.room=$1 AND v.target=$2 AND (v.actor=i.ik OR (v.actor='' AND v.emoji=''))",
    )
    .bind(&room.id)
    .bind(&post.event)
    .fetch_all(&mut *tx)
    .await?;
    for (event, emoji, name, stamp, joined) in rows {
        let on = post.after.choices.contains(&event) && joined == 1;
        if !on && !post.before.choices.contains(&event) {
            continue;
        }
        if emoji.is_empty() {
            sqlx::query(
                "UPDATE messages SET pinned_at=$2,pinned_by=$3,pin_message_id=NULL WHERE id=$1",
            )
            .bind(post.id)
            .bind(on.then_some(stamp))
            .bind(on.then_some(name))
            .execute(&mut *tx)
            .await?;
        } else if on {
            sqlx::query(
                "INSERT INTO reactions(message_id,username,emoji,created_at)
                         VALUES($1,$2,$3,$4) ON CONFLICT(message_id,username,emoji) DO NOTHING",
            )
            .bind(post.id)
            .bind(&name)
            .bind(&emoji)
            .bind(stamp)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("DELETE FROM reactions WHERE message_id=$1 AND username=$2 AND emoji=$3")
                .bind(post.id)
                .bind(&name)
                .bind(&emoji)
                .execute(&mut *tx)
                .await?;
        }
    }
    Ok(())
}

pub(super) async fn edit(
    tx: &mut AnyConnection,
    room: &Room,
    post: &Post,
) -> Result<Option<Notice>, ApiError> {
    let text_changed = post.before.text != post.after.text || post.before.at != post.after.at;
    let update = sqlx::query(
        "UPDATE messages SET content=$3,edited_at=CASE WHEN $7=1 THEN $4 ELSE edited_at END WHERE id=$1 AND channel_id=$2
          AND content=$5 AND kind='user' AND e2ee=0 AND body IS NULL
          AND EXISTS(SELECT 1 FROM channels WHERE id=$2 AND server=$6)",
    )
    .bind(post.id)
    .bind(post.channel)
    .bind(&post.after.text)
    .bind(post.after.at)
    .bind(&post.before.text)
    .bind(&room.server)
    .bind(i64::from(text_changed))
    .execute(&mut *tx)
    .await?;
    if update.rows_affected() == 0 {
        if sqlx::query("SELECT 1 FROM messages WHERE id=$1")
            .bind(post.id)
            .fetch_optional(tx)
            .await?
            .is_some()
        {
            return Err(invalid());
        }
        return Ok(None);
    }
    if text_changed {
        sqlx::query("DELETE FROM message_embeds WHERE message_id=$1")
            .bind(post.id)
            .execute(&mut *tx)
            .await?;
    }
    if post.before.choices != post.after.choices {
        choices(tx, room, post).await?;
    }
    Ok(Some(Notice::new(post, Kind::Edited)))
}
