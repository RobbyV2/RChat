//! Leased delivery and authenticated interaction jobs.
use super::queue::{LIFETIME, PER_ORIGIN, token, trim};
use super::*;

mod dispatch;
pub(crate) use dispatch::drain;

const MAX_PAYLOAD: usize = 32 * 1024;

fn same_origin(peer: &RemoteActor) -> bool {
    let origin = format!("https://{}", peer.host);
    [&peer.id, &peer.inbox].into_iter().all(|raw| {
        Url::parse(raw).is_ok_and(|url| {
            url.origin().ascii_serialization() == origin
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
    })
}

fn id(value: &Value) -> Result<&str, ApiError> {
    value
        .as_str()
        .or_else(|| value["id"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

/// Only server-constructed interactions enter this path. Profile posts
/// always go through changed(), so editing never leaves a plaintext copy.
pub(super) async fn enqueue(
    tx: &mut AnyConnection,
    username: &str,
    peer: &RemoteActor,
    activity: &Value,
    at: i64,
) -> Result<(), ApiError> {
    let kind = activity["type"].as_str().ok_or_else(invalid)?;
    let activity_id = id(activity)?;
    let object = &activity["object"];
    let subject = id(object)?;
    let (target, reply) = match kind {
        "Follow" if subject == peer.id => (None, None),
        "Accept" | "Undo" => (None, None),
        "Like" | "Announce" => (Some(subject), None),
        "Create" if object["type"] == "Note" => (Some(id(&object["inReplyTo"])?), Some(subject)),
        "Delete" if object["type"] == "Tombstone" => (None, Some(subject)),
        _ => return Err(invalid()),
    };
    let payload = serde_json::to_vec(activity).map_err(ApiError::internal)?;
    if payload.len() > MAX_PAYLOAD || !same_origin(peer) {
        return Err(invalid());
    }
    let uid: i64 = sqlx::query_scalar(
        "SELECT uid FROM users WHERE username=$1 AND uid>0 AND suspended_at IS NULL
         AND password_hash<>'!purging'",
    )
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    db::accounts::hold_count(tx, "ap deliveries", &peer.host).await?;
    let revoke = matches!(kind, "Undo" | "Delete");
    if revoke {
        // Cancel a queued original in this transaction. A currently leased
        // original is additionally fenced by its live relationship check.
        sqlx::query(
            "DELETE FROM ap_deliveries WHERE local_uid=$1 AND remote=$2 AND post IS NULL
             AND (activity=$3 OR (reply=$3 AND kind='Create')) AND lease_until<=$4",
        )
        .bind(uid)
        .bind(&peer.id)
        .bind(subject)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    }
    let inserted = sqlx::query(
        "INSERT INTO ap_deliveries(local_uid,username,remote,host,activity,kind,payload,target,reply,next_at,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(local_uid,remote,activity) DO NOTHING",
    )
    .bind(uid)
    .bind(username)
    .bind(&peer.id)
    .bind(&peer.host)
    .bind(activity_id)
    .bind(kind)
    .bind(payload)
    .bind(target)
    .bind(reply)
    .bind(at)
    .bind(at.saturating_add(LIFETIME))
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 0 {
        if !revoke
            && sqlx::query(
                "SELECT 1 FROM ap_deliveries WHERE host=$1 AND expires_at>$2 LIMIT 1 OFFSET $3",
            )
            .bind(&peer.host)
            .bind(at)
            .bind(PER_ORIGIN)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
        {
            return Err(ApiError::unavailable(
                "ActivityPub delivery queue is full.",
                Some(60),
            ));
        }
        trim(tx, &peer.host, at).await?;
    }
    Ok(())
}
