//! A parked post can outlive its original upload. The hosted delete trigger
//! can also release a longer retention period. Never use a matching hash on a
//! different message, or turn an expired upload into a fresh download.
use super::*;

pub(in crate::fed::rooms) async fn restored(
    tx: &mut AnyConnection,
    room: &str,
    event: &str,
    id: i64,
) -> Result<(), ApiError> {
    let row = sqlx::query(
        "SELECT l.room,l.event,l.wire,l.author AS ik,l.dev AS dk,l.ch,a.sha256,
           m.media_id,m.media_filename,m.media_removed,m.media_spoiler,m.media_alt,m.media_expires_at,
           d.size,d.uploaded_at,d.ttl,b.hashes
         FROM fed_room_log l JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
         JOIN messages m ON m.id=l.message AND m.channel_id=k.channel
         LEFT JOIN fed_room_files a ON a.room=l.room AND a.event=l.event AND a.message=m.id
         LEFT JOIN media d ON d.id=a.media AND d.id=m.media_id AND d.uploader=m.author
           AND d.filename=m.media_filename AND d.e2ee=0 AND d.seal_key IS NULL AND d.name_sealed IS NULL
           AND d.disappear_at IS NULL AND COALESCE(d.plain_object,0)=0
         LEFT JOIN fed_room_file_blocks b ON b.media=d.id AND b.sha256=a.sha256
         WHERE l.room=$1 AND l.event=$2 AND l.message=$3 AND l.layer='c' AND m.media_kind='server'
           AND m.body IS NULL AND m.e2ee=0")
        .bind(room).bind(event).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    let linked = row.try_get::<Option<String>, _>("sha256")?.is_some();
    if !linked {
        if row.try_get::<Option<String>, _>("media_id")?.is_some() {
            return Err(invalid());
        }
        return Ok(());
    }
    if row.try_get::<i64, _>("media_removed")? == 2 {
        return Ok(());
    }
    let file = Attachment::signed(&row)?;
    if let Some(blocks) = row.try_get::<Option<Vec<u8>>, _>("hashes")?
        && file.matches(&blocks)
        && file.size as i64 == row.try_get::<i64, _>("size")?
        && file.name == row.try_get::<String, _>("media_filename")?
        && file.spoiler == (row.try_get::<i64, _>("media_spoiler")? != 0)
        && file.alt == row.try_get::<Option<String>, _>("media_alt")?
        && row.try_get::<i64, _>("media_removed")? == 0
    {
        let deadline = upload_expiry::deadline(row.try_get("uploaded_at")?, row.try_get("ttl")?)
            .into_iter()
            .chain(row.try_get::<Option<i64>, _>("media_expires_at")?)
            .min();
        if deadline.is_none_or(|at| at > db::now()) {
            sqlx::query("UPDATE messages SET media_expires_at=$2 WHERE id=$1")
                .bind(id)
                .bind(deadline)
                .execute(tx)
                .await?;
            return Ok(());
        }
    }
    sqlx::query("UPDATE messages SET media_id=NULL,media_filename=$2,media_removed=1,media_size=NULL,
        media_spoiler=0,media_alt=NULL,media_mime=NULL,media_sha256=NULL,media_expires_at=NULL WHERE id=$1")
        .bind(id).bind(UNAVAILABLE).execute(tx).await?;
    Ok(())
}
