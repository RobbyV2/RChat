//! Notes have one verified author across every local inbox. A second
//! delivery can add a feed reference, never overwrite the stored object.
use super::*;

const PER_AUTHOR: i64 = 1024;
const PER_INBOX: i64 = 2048;

/// Recheck the publication grant under the writer lock after the anonymous
/// read. For a remote target, only a previously verified live Note exists.
pub(super) async fn target(
    tx: &mut AnyConnection,
    item: &Incoming,
    target: &Target,
) -> Result<(), ApiError> {
    if let Some(id) = target.local {
        sqlx::query(
            "SELECT 1 FROM ap_publications p
            JOIN profile_posts n ON n.id=p.post AND n.author_uid=p.uid AND n.author=p.username
            JOIN profile_post_publications g ON g.post_id=n.id AND g.activitypub=1
            WHERE p.post=$1 AND p.username=$2 AND p.uid=$3 AND p.kind IN ('Create','Update')
            AND n.audience='public' AND NOT EXISTS(
                SELECT 1 FROM profile_post_replies r WHERE r.post_id=p.post)",
        )
        .bind(id)
        .bind(&item.username)
        .bind(item.uid)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found)?;
    } else {
        // Take the row lock against concurrent Delete. An Announce must
        // not append a stale reference after the author cleared its feed.
        let result = sqlx::query(
            "UPDATE ap_posts SET updated_at=updated_at
            WHERE id=$1 AND deleted_at IS NULL AND EXISTS(
                SELECT 1 FROM ap_actors a WHERE a.id=ap_posts.actor AND a.host=$2)
            AND NOT EXISTS(SELECT 1 FROM ap_moderation m
                WHERE m.local_uid=$3 AND m.remote=ap_posts.actor)",
        )
        .bind(&target.id)
        .bind(wire::iri(&target.id)?.authority())
        .bind(item.uid)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(not_found());
        }
        if matches!(item.activity.action, Action::Post { .. }) {
            // A reply cannot introduce an unrelated conversation, including
            // a post delivered only to a different local account.
            sqlx::query("SELECT 1 FROM ap_feed f JOIN ap_follows r
                ON r.local_uid=f.local_uid AND r.remote=f.actor AND r.direction='out' AND r.state='accepted'
                WHERE f.local_uid=$1 AND f.post=$2 AND NOT EXISTS(
                    SELECT 1 FROM ap_moderation m WHERE m.local_uid=f.local_uid AND m.remote=f.actor)")
                .bind(item.uid).bind(&target.id).fetch_optional(tx).await?.ok_or_else(not_found)?;
        }
    }
    Ok(())
}

pub(super) async fn feed(
    tx: &mut AnyConnection,
    item: &Incoming,
    id: &str,
    kind: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO ap_feed(local_uid,post,actor,activity,kind,received_at)
        SELECT $1,$2,$3,$4,$5,$6 WHERE NOT EXISTS(
            SELECT 1 FROM ap_feed WHERE local_uid=$1 AND post=$2 AND actor=$3 AND kind=$5)",
    )
    .bind(item.uid)
    .bind(id)
    .bind(&item.peer.id)
    .bind(&item.activity.id)
    .bind(kind)
    .bind(item.now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM ap_feed WHERE local_uid=$1 AND activity IN (
        SELECT activity FROM ap_feed WHERE local_uid=$1 ORDER BY received_at DESC,activity DESC LIMIT 32 OFFSET $2)")
        .bind(item.uid).bind(PER_INBOX).execute(tx).await?;
    Ok(())
}

pub(super) async fn store(
    tx: &mut AnyConnection,
    item: &Incoming,
    note: &Note,
    update: bool,
) -> Result<(), ApiError> {
    relations::follows(tx, item).await?;
    let parent = note.reply.as_ref().map(|p| p.id.as_str());
    let existing = sqlx::query(
        "SELECT actor,body,reply_to,published_at,updated_at,deleted_at FROM ap_posts WHERE id=$1",
    )
    .bind(&note.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = existing {
        if row.try_get::<String, _>(0)? != item.peer.id
            || row.try_get::<Option<i64>, _>(5)?.is_some()
            || row.try_get::<Option<String>, _>(2)?.as_deref() != parent
        {
            return Err(invalid());
        }
        let published: i64 = row.try_get(3)?;
        let version: i64 = row.try_get(4)?;
        if note.published.is_some_and(|p| p != published) {
            return Err(invalid());
        }
        if update {
            let changed = note.updated.ok_or_else(invalid)?;
            sqlx::query("SELECT 1 FROM ap_feed WHERE local_uid=$1 AND post=$2 AND actor=$3 AND kind='Create'")
                .bind(item.uid).bind(&note.id).bind(&item.peer.id)
                .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
            if changed > version {
                sqlx::query(
                    "UPDATE ap_posts SET body=$3,url=$4,updated_at=$5
                    WHERE id=$1 AND actor=$2 AND deleted_at IS NULL AND updated_at<$5",
                )
                .bind(&note.id)
                .bind(&item.peer.id)
                .bind(&note.body)
                .bind(&note.url)
                .bind(changed)
                .execute(tx)
                .await?;
            } else if changed == version && row.try_get::<String, _>(1)? != note.body {
                return Err(invalid());
            }
            return Ok(());
        }
        if row.try_get::<String, _>(1)? != note.body {
            return Err(invalid());
        }
    } else {
        if update {
            return Err(not_found());
        }
        trim(tx, item, parent).await?;
        let published = note.published.or(note.updated).unwrap_or(item.now);
        let inserted = sqlx::query(
            "INSERT INTO ap_posts(id,actor,body,url,reply_to,published_at,updated_at)
            VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
        )
        .bind(&note.id)
        .bind(&item.peer.id)
        .bind(&note.body)
        .bind(&note.url)
        .bind(parent)
        .bind(published)
        .bind(note.updated.unwrap_or(published))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(invalid());
        }
    }
    feed(tx, item, &note.id, "Create").await
}

async fn trim(
    tx: &mut AnyConnection,
    item: &Incoming,
    parent: Option<&str>,
) -> Result<(), ApiError> {
    // Serialize per-author history with the verified ap_actors row. Keep
    // tombstones throughout the replay window and never evict a pending
    // delivery via its ON DELETE CASCADE foreign key.
    sqlx::query(
        "DELETE FROM ap_posts WHERE actor=$1 AND deleted_at<$2
        AND NOT EXISTS(SELECT 1 FROM ap_deliveries d WHERE d.target=ap_posts.id)",
    )
    .bind(&item.peer.id)
    .bind(item.now - 7 * 86400)
    .execute(&mut *tx)
    .await?;
    let size: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_posts WHERE actor=$1")
        .bind(&item.peer.id)
        .fetch_one(&mut *tx)
        .await?;
    if size >= PER_AUTHOR {
        let id: String = sqlx::query_scalar(
            "SELECT id FROM ap_posts p WHERE actor=$1 AND deleted_at IS NULL AND id<>$2
            AND NOT EXISTS(SELECT 1 FROM ap_deliveries d WHERE d.target=p.id)
            ORDER BY published_at,id LIMIT 1",
        )
        .bind(&item.peer.id)
        .bind(parent.unwrap_or_default())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(full)?;
        let removed = sqlx::query(
            "DELETE FROM ap_posts WHERE id=$1 AND actor=$2 AND deleted_at IS NULL
            AND NOT EXISTS(SELECT 1 FROM ap_deliveries d WHERE d.target=ap_posts.id)",
        )
        .bind(&id)
        .bind(&item.peer.id)
        .execute(&mut *tx)
        .await?;
        if removed.rows_affected() != 1 {
            return Err(full());
        }
        sqlx::query("DELETE FROM ap_reactions WHERE object=$1 AND direction='in'")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM ap_feed WHERE post=$1")
            .bind(&id)
            .execute(tx)
            .await?;
    }
    Ok(())
}

pub(super) async fn remove(
    tx: &mut AnyConnection,
    item: &Incoming,
    id: &str,
) -> Result<(), ApiError> {
    let prior = sqlx::query("SELECT deleted_at FROM ap_posts WHERE id=$1 AND actor=$2")
        .bind(id)
        .bind(&item.peer.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    if prior.try_get::<Option<i64>, _>(0)?.is_some() {
        return Ok(());
    }
    // Retraction is valid despite subsequent unfollow, mute or block.
    sqlx::query(
        "UPDATE ap_posts SET body='',url=id,reply_to=NULL,deleted_at=$3
        WHERE id=$1 AND actor=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(&item.peer.id)
    .bind(item.now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM ap_feed WHERE post=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM ap_reactions WHERE object=$1 AND direction='in'")
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}
