use super::*;

/// Check a room-local binding. The suffix covers a departed member whose
/// identity has since been retired. Only complete authorities match.
pub(crate) async fn member_visible(db: &Db, server: &str, username: &str) -> sqlx::Result<bool> {
    let hidden = sqlx::query(
        "SELECT 1 FROM room_hidden h JOIN fed_rooms r ON r.room=h.room
        WHERE r.server=$1 AND h.kind='host' AND (EXISTS(SELECT 1 FROM fed_room_identities i
          WHERE i.room=h.room AND i.member=$2 AND i.door=h.target)
          OR substr($2,length($2)-length(h.target))='@'||h.target) LIMIT 1",
    )
    .bind(server)
    .bind(username)
    .fetch_optional(&db::writer(db))
    .await?;
    Ok(hidden.is_none())
}

/// A projection may keep processing the signed log even when this event is
/// suppressed for all local readers, including site administrators.
pub(crate) async fn event_visible(
    conn: &mut AnyConnection,
    room: &str,
    event: &str,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(concat!(
        "SELECT 1 FROM fed_room_log l LEFT JOIN messages m ON m.id=l.message
        WHERE l.room=$1 AND l.event=$2 AND ",
        crate::db::room_message_visible!("m"),
        "
        AND NOT EXISTS(SELECT 1 FROM room_hidden h WHERE h.room=l.room AND (
            (h.kind='event' AND h.target=l.event) OR
            (h.kind='host' AND EXISTS(SELECT 1 FROM fed_room_identities i
                WHERE i.room=l.room AND i.ik=l.author AND i.door=h.target))))"
    ))
    .bind(room)
    .bind(event)
    .fetch_optional(conn)
    .await?
    .is_some())
}

pub(crate) async fn file_visible(
    conn: &mut AnyConnection,
    room: &str,
    event: &str,
) -> sqlx::Result<bool> {
    if !event_visible(conn, room, event).await? {
        return Ok(false);
    }
    Ok(sqlx::query("SELECT 1 FROM fed_room_files f JOIN messages m ON m.id=f.message WHERE f.room=$1 AND f.event=$2
        AND NOT EXISTS(SELECT 1 FROM room_hidden h WHERE h.room=f.room AND h.kind='file' AND h.target=f.sha256)")
        .bind(room).bind(event).fetch_optional(conn).await?.is_some())
}

/// Local uploads may be read by the uploader before their first message.
/// A room file is never an orphan upload, even if its carrier is unavailable.
pub(crate) async fn media_visible(db: &Db, media: &str, orphan: bool) -> sqlx::Result<bool> {
    media_visible_on(&mut *db::writer(db).acquire().await?, media, orphan).await
}

pub(crate) async fn media_visible_on(
    tx: &mut AnyConnection,
    media: &str,
    orphan: bool,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(concat!("SELECT 1 FROM fed_room_files f LEFT JOIN messages m ON m.id=f.message WHERE f.media=$1
        AND ($2=1 OR m.media_id IS NULL OR m.media_id<>f.media OR NOT ",crate::db::room_message_visible!("m"),"
         OR EXISTS(SELECT 1 FROM room_hidden h WHERE h.room=f.room AND h.kind='file' AND h.target=f.sha256))
        LIMIT 1"))
        .bind(media).bind(i64::from(orphan)).fetch_optional(tx).await?.is_none())
}
