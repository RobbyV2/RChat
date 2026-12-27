//! Every relationship is scoped to the recipient's immutable uid, the
//! authenticated actor and the direction in which the activity was sent.
use super::*;

pub(super) async fn blocked(
    tx: &mut AnyConnection,
    uid: i64,
    remote: &str,
) -> Result<bool, ApiError> {
    Ok(sqlx::query(
        "SELECT 1 FROM ap_moderation WHERE local_uid=$1 AND remote=$2
        AND kind IN ('mute','block') LIMIT 1",
    )
    .bind(uid)
    .bind(remote)
    .fetch_optional(tx)
    .await?
    .is_some())
}

pub(super) async fn follows(tx: &mut AnyConnection, item: &Incoming) -> Result<(), ApiError> {
    sqlx::query(
        "SELECT 1 FROM ap_follows WHERE local_uid=$1 AND remote=$2
        AND direction='out' AND state='accepted'",
    )
    .bind(item.uid)
    .bind(&item.peer.id)
    .fetch_optional(tx)
    .await?
    .ok_or_else(not_found)?;
    Ok(())
}

pub(super) async fn follow(tx: &mut AnyConnection, item: &Incoming) -> Result<(), ApiError> {
    let changed = sqlx::query(
        "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
        SELECT $1,$2,'in','accepted',$3,$4 WHERE
        EXISTS(SELECT 1 FROM ap_follows WHERE local_uid=$1 AND remote=$2 AND direction='in')
        OR (SELECT COUNT(*) FROM ap_follows WHERE local_uid=$1 AND direction='in')<1024
        ON CONFLICT(local_uid,remote,direction) DO UPDATE SET state='accepted',
            activity=excluded.activity,created_at=excluded.created_at",
    )
    .bind(item.uid)
    .bind(&item.peer.id)
    .bind(&item.activity.id)
    .bind(item.now)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(full());
    }
    // Rebuild just the proven Follow. Do not echo arbitrary embedded
    // objects, addressing extensions or URLs into a locally signed Accept.
    let accept = json!({
        "@context":"https://www.w3.org/ns/activitystreams",
        "id":fresh_id(&item.base,&item.username)?,"type":"Accept",
        "actor":item.local,"to":[item.peer.id],
        "object":{"type":"Follow","id":item.activity.id,"actor":item.peer.id,"object":item.local}
    });
    delivery::enqueue(tx, &item.username, &item.peer, &accept, item.now).await
}

pub(super) async fn answer(
    tx: &mut AnyConnection,
    item: &Incoming,
    follow: &str,
    accept: bool,
) -> Result<(), ApiError> {
    let sql = if accept {
        "UPDATE ap_follows SET state='accepted' WHERE local_uid=$1 AND remote=$2 AND activity=$3
         AND direction='out' AND state='pending'"
    } else {
        "DELETE FROM ap_follows WHERE local_uid=$1 AND remote=$2 AND activity=$3
         AND direction='out' AND state='pending'"
    };
    let changed = sqlx::query(sql)
        .bind(item.uid)
        .bind(&item.peer.id)
        .bind(follow)
        .execute(tx)
        .await?;
    if changed.rows_affected() != 1 {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn react(
    tx: &mut AnyConnection,
    item: &Incoming,
    target: &Target,
    kind: &str,
) -> Result<(), ApiError> {
    if target.local.is_none() {
        if kind != "Announce" {
            return Err(invalid());
        }
        follows(tx, item).await?;
    }
    let inserted = sqlx::query(
        "INSERT INTO ap_reactions(local_uid,remote,object,kind,direction,activity,created_at)
        SELECT $1,$2,$3,$4,'in',$5,$6 WHERE
        (SELECT COUNT(*) FROM ap_reactions WHERE local_uid=$1 AND direction='in')<4096
        ON CONFLICT DO NOTHING",
    )
    .bind(item.uid)
    .bind(&item.peer.id)
    .bind(&target.id)
    .bind(kind)
    .bind(&item.activity.id)
    .bind(item.now)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        // A second id for an existing reaction must not change the id that
        // is required to undo it or cause a second appearance in the feed.
        if sqlx::query(
            "SELECT 1 FROM ap_reactions WHERE local_uid=$1 AND remote=$2 AND object=$3
                AND kind=$4 AND direction='in'",
        )
        .bind(item.uid)
        .bind(&item.peer.id)
        .bind(&target.id)
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
        {
            return Err(full());
        }
        return Ok(());
    }
    if target.local.is_none() {
        posts::feed(tx, item, &target.id, "Announce").await?;
    }
    Ok(())
}

pub(super) async fn undo(
    tx: &mut AnyConnection,
    item: &Incoming,
    prior: &str,
    embedded: Option<&(String, String)>,
) -> Result<(), ApiError> {
    // A bare URL is also valid. Resolve it only in this actor's previously
    // verified incoming activities, never in another inbox or over HTTP.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT 'Follow',$4 FROM ap_follows WHERE local_uid=$1 AND remote=$2
            AND direction='in' AND activity=$3
         UNION ALL SELECT kind,object FROM ap_reactions WHERE local_uid=$1 AND remote=$2
            AND direction='in' AND activity=$3 LIMIT 2",
    )
    .bind(item.uid)
    .bind(&item.peer.id)
    .bind(prior)
    .bind(&item.local)
    .fetch_all(&mut *tx)
    .await?;
    let [stored] = rows.as_slice() else {
        return Err(not_found());
    };
    if embedded.is_some_and(|o| o != stored) {
        return Err(invalid());
    }
    let (kind, target) = stored;
    if kind == "Follow" {
        sqlx::query(
            "DELETE FROM ap_follows WHERE local_uid=$1 AND remote=$2
            AND direction='in' AND activity=$3",
        )
        .bind(item.uid)
        .bind(&item.peer.id)
        .bind(prior)
        .execute(tx)
        .await?;
    } else {
        sqlx::query(
            "DELETE FROM ap_reactions WHERE local_uid=$1 AND remote=$2 AND direction='in'
            AND activity=$3 AND kind=$4 AND object=$5",
        )
        .bind(item.uid)
        .bind(&item.peer.id)
        .bind(prior)
        .bind(kind)
        .bind(target)
        .execute(&mut *tx)
        .await?;
        if kind == "Announce" {
            sqlx::query(
                "DELETE FROM ap_feed WHERE local_uid=$1 AND actor=$2 AND activity=$3
                AND kind='Announce' AND post=$4",
            )
            .bind(item.uid)
            .bind(&item.peer.id)
            .bind(prior)
            .bind(target)
            .execute(tx)
            .await?;
        }
    }
    Ok(())
}
