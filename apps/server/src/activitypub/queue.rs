//! The writer records intent in the same transaction as the post, Follow
//! or interaction. Only a leased worker may sign, after checking that the
//! author, destination and consent are still current.
use crate::{
    api::{ApiError, social_policy},
    db,
};
use sqlx::AnyConnection;

pub(super) const PER_ORIGIN: i64 = 4096;
pub(super) const LIFETIME: i64 = 7 * 86400;

pub(super) fn token() -> Result<String, ApiError> {
    Ok(hex::encode(
        rchat_crypto::random::array::<16>().map_err(ApiError::internal)?,
    ))
}

/// The account's writer lock is held by profile_posts. A missing grant is
/// never a Create, even when an old, previously local post is edited.
pub(crate) async fn changed(
    tx: &mut AnyConnection,
    username: &str,
    post: i64,
    change: &str,
    at: i64,
) -> Result<(), ApiError> {
    if !matches!(change, "create" | "update" | "delete") {
        return Err(ApiError::invalid("Invalid ActivityPub change", "activity"));
    }
    let previous: Option<i64> = sqlx::query_scalar(
        "SELECT p.uid FROM ap_publications p JOIN users u ON u.uid=p.uid AND u.username=p.username
         WHERE p.post=$1 AND p.username=$2 AND p.kind<>'Delete'",
    )
    .bind(post)
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?;
    if change != "create" && previous.is_none() {
        return Ok(());
    }
    let mut granted = None;
    if change != "delete" {
        granted = sqlx::query_scalar::<_, i64>(
            "SELECT p.author_uid FROM profile_posts p
             JOIN profile_post_publications g ON g.post_id=p.id AND g.activitypub=1
             JOIN users u ON u.username=p.author AND u.uid=p.author_uid
             WHERE p.id=$1 AND p.author=$2 AND p.audience='public'
               AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM profile_post_replies r WHERE r.post_id=p.id)
               AND ($3='update' OR p.edited_at IS NULL)",
        )
        .bind(post)
        .bind(username)
        .bind(change)
        .fetch_optional(&mut *tx)
        .await?;
        if granted.is_some() {
            let policy = social_policy::author_in(tx, username).await?;
            if !(policy.profile_posts
                && policy.public_posts
                && policy.activitypub
                && policy.activitypub_publish)
            {
                granted = None;
            }
        }
    }
    let (uid, kind) = match (change, previous, granted) {
        ("create", None, Some(uid)) => (uid, "Create"),
        ("update", Some(uid), Some(current)) if current == uid => (uid, "Update"),
        ("update" | "delete", Some(uid), _) => (uid, "Delete"),
        _ => return Ok(()),
    };
    let activity = token()?;
    // Never revive a tombstone, move a post to another account, or create
    // a publication as a side effect of an edit.
    let written = if kind == "Create" {
        sqlx::query(
            "INSERT INTO ap_publications(post,username,uid,activity,kind,created_at,updated_at)
             VALUES($1,$2,$3,$4,'Create',$5,$5) ON CONFLICT(post) DO NOTHING",
        )
        .bind(post)
        .bind(username)
        .bind(uid)
        .bind(&activity)
        .bind(at)
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "UPDATE ap_publications SET activity=$1,kind=$2,updated_at=$3
             WHERE post=$4 AND username=$5 AND uid=$6 AND kind<>'Delete'",
        )
        .bind(&activity)
        .bind(kind)
        .bind(at)
        .bind(post)
        .bind(username)
        .bind(uid)
        .execute(&mut *tx)
        .await?
    };
    if written.rows_affected() == 1 {
        fanout(tx, uid, post, at).await?;
    }
    Ok(())
}

/// All paths take the same transaction-scoped origin lock. Acquire multiple
/// locks in host order. Insert all followers on one instance together.
async fn fanout(tx: &mut AnyConnection, uid: i64, post: i64, at: i64) -> Result<(), ApiError> {
    let hosts: Vec<String> = sqlx::query_scalar(
        "SELECT a.host FROM ap_follows f JOIN ap_actors a ON a.id=f.remote
         WHERE f.local_uid=$1 AND f.direction='in' AND f.state='accepted'
         UNION SELECT host FROM ap_deliveries WHERE post=$2 ORDER BY host",
    )
    .bind(uid)
    .bind(post)
    .fetch_all(&mut *tx)
    .await?;
    for host in hosts {
        db::accounts::hold_count(tx, "ap deliveries", &host).await?;
        // An in-flight request keeps its host lease until it finishes. An
        // edit cannot be overtaken by a late response to the previous job.
        sqlx::query("DELETE FROM ap_deliveries WHERE host=$1 AND post=$2 AND lease_until<=$3")
            .bind(&host)
            .bind(post)
            .bind(at)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO ap_deliveries(local_uid,username,remote,host,activity,kind,post,follow_id,next_at,expires_at)
             SELECT p.uid,p.username,a.id,a.host,p.activity,p.kind,p.post,f.activity,$1,$2
             FROM ap_publications p JOIN ap_follows f ON f.local_uid=p.uid
             JOIN ap_actors a ON a.id=f.remote
             WHERE p.post=$3 AND a.host=$4 AND f.direction='in' AND f.state='accepted'
               AND NOT EXISTS (SELECT 1 FROM ap_moderation m WHERE m.local_uid=p.uid
                               AND m.remote=f.remote AND m.kind='block')
             ORDER BY f.remote LIMIT $5 ON CONFLICT(local_uid,remote,activity) DO NOTHING",
        )
        .bind(at)
        .bind(at.saturating_add(LIFETIME))
        .bind(post)
        .bind(&host)
        .bind(PER_ORIGIN + 1)
        .execute(&mut *tx)
        .await?;
        trim(tx, &host, at).await?;
    }
    Ok(())
}

/// A slow origin cannot prevent edits or withdrawals on this site. Keep
/// revocations ahead of control messages and the newest publications.
pub(super) async fn trim(tx: &mut AnyConnection, host: &str, at: i64) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_deliveries WHERE host=$1")
        .bind(host)
        .fetch_one(&mut *tx)
        .await?;
    if count > PER_ORIGIN {
        sqlx::query(
            "DELETE FROM ap_deliveries WHERE id IN (
               SELECT id FROM ap_deliveries WHERE host=$1
               ORDER BY CASE WHEN expires_at<=$2 THEN 0 WHEN lease_until>$2 THEN 4
                             WHEN kind IN ('Delete','Undo') THEN 3
                             WHEN post IS NULL THEN 2 ELSE 1 END,id LIMIT $3)",
        )
        .bind(host)
        .bind(at)
        .bind(count - PER_ORIGIN)
        .execute(tx)
        .await?;
        tracing::warn!("ActivityPub delivery queue reached its per-origin limit");
    }
    Ok(())
}
