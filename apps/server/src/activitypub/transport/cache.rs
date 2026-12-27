//! Store only the public projection used for routing and verification. A
//! follow, queued delivery or moderation decision always belongs to an id.
use super::*;

const MAX_ACTORS: i64 = 32_768;
const MAX_PER_HOST: i64 = 2_048;

pub(super) async fn fresh(state: &AppState, id: &str) -> Result<Option<RemoteActor>, ApiError> {
    let now = state.clock.unix();
    let since = now.saturating_sub(i64::from(state.limits.fed_profile_ttl_secs));
    let Some(row) = sqlx::query(
        "SELECT id,host,username,name,inbox,key_id,public_key FROM ap_actors
         WHERE id=$1 AND fetched_at>$2 AND fetched_at<=$3",
    )
    .bind(id)
    .bind(since)
    .bind(now)
    .fetch_optional(&db::writer(&state.db))
    .await?
    else {
        return Ok(None);
    };
    let peer = RemoteActor {
        id: row.try_get(0)?,
        host: row.try_get(1)?,
        username: row.try_get(2)?,
        name: row.try_get(3)?,
        inbox: row.try_get(4)?,
        key_id: row.try_get(5)?,
        public_key: row.try_get(6)?,
    };
    documents::validate(&peer)?;
    Ok(Some(peer))
}

pub(super) async fn known_host(state: &AppState, host: &str) -> Result<bool, ApiError> {
    Ok(sqlx::query("SELECT 1 FROM ap_actors WHERE host=$1 LIMIT 1")
        .bind(host)
        .fetch_optional(&state.db)
        .await?
        .is_some())
}

/// The replay ledger needs only the id. Never clear it on cache eviction.
/// Refuse a new entry if all candidates are in use. A just-discovered actor
/// also needs time for its caller to create the first durable reference.
pub(super) async fn make_room(
    conn: &mut AnyConnection,
    host: &str,
    now: i64,
) -> Result<(), ApiError> {
    if conn.backend_name() == "PostgreSQL" {
        // In particular, prevent a delivery FK insert between NOT EXISTS
        // and DELETE from being silently cascaded away.
        sqlx::query("LOCK TABLE ap_deliveries,ap_follows IN SHARE MODE")
            .execute(&mut *conn)
            .await?;
    }
    let result = sqlx::query(
        "DELETE FROM ap_actors WHERE id IN (
           SELECT a.id FROM ap_actors a WHERE ($1='' OR a.host=$1) AND a.fetched_at<$2
             AND NOT EXISTS (SELECT 1 FROM ap_follows WHERE remote=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_deliveries WHERE remote=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_posts WHERE actor=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_feed WHERE actor=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_reactions WHERE remote=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_replies WHERE remote=a.id)
             AND NOT EXISTS (SELECT 1 FROM ap_moderation WHERE remote=a.id)
           ORDER BY a.fetched_at,a.id LIMIT 1)",
    )
    .bind(host)
    .bind(now.saturating_sub(300))
    .execute(&mut *conn)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::unavailable(
            "ActivityPub actor cache is full.",
            Some(300),
        ));
    }
    Ok(())
}

pub(super) async fn store(state: &AppState, peer: &RemoteActor) -> Result<(), ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    // Count, prune and insert atomically, including across server processes.
    if tx.backend_name() == "PostgreSQL" {
        sqlx::query("LOCK TABLE ap_actors IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
    }
    let now = state.clock.unix();
    if sqlx::query("SELECT 1 FROM ap_actors WHERE host=$1 AND username=$2 AND id<>$3")
        .bind(&peer.host)
        .bind(&peer.username)
        .bind(&peer.id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(invalid());
    }
    if sqlx::query("SELECT 1 FROM ap_actors WHERE id=$1")
        .bind(&peer.id)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        let host_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_actors WHERE host=$1")
            .bind(&peer.host)
            .fetch_one(&mut *tx)
            .await?;
        if host_count >= MAX_PER_HOST {
            make_room(&mut tx, &peer.host, now).await?;
        } else {
            let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_actors")
                .fetch_one(&mut *tx)
                .await?;
            if total >= MAX_ACTORS {
                make_room(&mut tx, "", now).await?;
            }
        }
    }
    let result = sqlx::query(
        "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT(id) DO UPDATE SET username=excluded.username,name=excluded.name,
             inbox=excluded.inbox,key_id=excluded.key_id,public_key=excluded.public_key,
             fetched_at=excluded.fetched_at WHERE ap_actors.host=excluded.host",
    )
    .bind(&peer.id)
    .bind(&peer.host)
    .bind(&peer.username)
    .bind(&peer.name)
    .bind(&peer.inbox)
    .bind(&peer.key_id)
    .bind(&peer.public_key)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    tx.commit().await?;
    Ok(())
}
