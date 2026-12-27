//! The revocable grant and the remote cleanup record have different lifetimes.
//! A cascade drops access immediately but leaves the CID for the jobs service.
//! A cancelled publish always leaves a bounded, reclaimable staging record.

use axum::http::StatusCode;
use rchat_settings::features::{Attachments, Bulk};
use sqlx::Row;
use subtle::ConstantTimeEq;

use super::super::destinations::grant::Original;
use super::{IpfsPin, MAX_BLOCK, disabled, unavailable};
use crate::api::{
    ApiError, SettingsExt, access::not_found, media::MEDIA_TTL_SECS, reauth::Session,
};
use crate::db::{self, Db};
use crate::state::AppState;

// Longer than both Kubo requests and their timeouts. Do not unpin a block
// concurrently with a delayed in-flight put, even if the client disconnected.
const LEASE: i64 = 90;
const BATCH: i64 = 16;

fn digest(receipt: &str) -> Vec<u8> {
    rchat_crypto::hash::sha256(receipt.as_bytes()).to_vec()
}

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "The file or IPFS pin changed. Try again.",
    )
}

/// Charge the original and the full padded pin to the same account. The
/// existing upload budget lock serializes reservations against other writers.
pub(super) async fn stage(
    state: &AppState,
    session: &Session,
    media: &str,
    message: i64,
    original: &Original,
    pin: &IpfsPin,
    node: &str,
) -> Result<(), ApiError> {
    let target = state.ipfs.target().ok_or_else(disabled)?;
    let server = original.server.as_deref().ok_or_else(disabled)?;
    let now = state.clock.unix();
    if pin.expires_at <= now {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    let username = &session.user.username;
    if !db::is_sqlite(&state.db) {
        db::media::lock_budget(&mut tx, &format!("media budget:{username}")).await?;
    }
    let session_key = db::secret_key(&session.token);
    // An explicit replacement retires the previous reference. Its cleanup
    // row survives. A second concurrent publication cannot displace a writer.
    sqlx::query(
        "DELETE FROM media_ipfs_pins WHERE session_key=$1 AND media_id=$2 AND uid=$3 AND active=1",
    )
    .bind(&session_key)
    .bind(media)
    .bind(session.user.uid)
    .execute(&mut *tx)
    .await?;
    if original.budget != 0 {
        let used: i64 = sqlx::query_scalar(db::media::ACCOUNT_RESERVED)
            .bind(username)
            .bind(now)
            .bind(MEDIA_TTL_SECS)
            .fetch_one(&mut *tx)
            .await?;
        if (used.max(0) as u64).saturating_add(pin.padded_size) > original.budget {
            return Err(ApiError::limit(
                StatusCode::TOO_MANY_REQUESTS,
                "Your storage budget has no room for this IPFS copy",
                &rchat_settings::items::UPLOAD_BUDGET_MIB,
            ));
        }
    }
    sqlx::query("INSERT INTO media_ipfs_blocks(cid, target, retry_at, node) VALUES ($1,$2,$3,$4)")
        .bind(&pin.cid)
        .bind(target)
        .bind(now.saturating_add(LEASE))
        .bind(node)
        .execute(&mut *tx)
        .await?;
    let changed = sqlx::query(
        "INSERT INTO media_ipfs_pins(pin,cid,media_id,message_id,session_key,server,username,uid,receipt_hash,padded_size,expires_at)
         SELECT $1,$2,f.id,m.id,t.token,c.server,u.username,u.uid,$8,$9,$10
         FROM media f JOIN messages m ON m.media_id=f.id JOIN channels c ON c.id=m.channel_id
          JOIN users u ON u.username=f.uploader JOIN tokens t ON t.username=u.username
          JOIN members b ON b.username=u.username AND b.server=c.server
         WHERE f.id=$3 AND m.id=$4 AND t.token=$5 AND c.server=$6 AND u.uid=$7
          AND m.author=u.username AND m.media_removed=0 AND m.media_kind='server'
          AND f.disappear_at IS NULL AND m.expires_at IS NULL AND f.e2ee=0 AND m.e2ee=0
         ON CONFLICT(session_key,media_id) DO NOTHING",
    )
    .bind(&pin.pin).bind(&pin.cid).bind(media).bind(message).bind(session_key)
    .bind(server).bind(session.user.uid).bind(digest(&pin.receipt)).bind(pin.padded_size as i64)
    .bind(pin.expires_at).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(conflict());
    }
    tx.commit().await?;
    Ok(())
}

/// The Kubo write and verified read-back have both completed. A revoked
/// grant or a job that reclaimed the reservation cannot be resurrected.
pub(super) async fn activate(
    state: &AppState,
    session: &Session,
    media: &str,
    pin: &IpfsPin,
) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let rows = sqlx::query(
        "UPDATE media_ipfs_pins SET active=1 WHERE pin=$1 AND cid=$2 AND media_id=$3
         AND uid=$4 AND session_key=$5 AND expires_at>$6 AND active=0
         AND EXISTS (SELECT 1 FROM messages m WHERE m.id=media_ipfs_pins.message_id
           AND m.media_id=$3 AND m.media_removed=0 AND m.expires_at IS NULL)",
    )
    .bind(&pin.pin)
    .bind(&pin.cid)
    .bind(media)
    .bind(session.user.uid)
    .bind(db::secret_key(&session.token))
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if rows != 1 {
        return Err(conflict());
    }
    sqlx::query("UPDATE media_ipfs_blocks SET retry_at=$1 WHERE cid=$2")
        .bind(now)
        .bind(&pin.cid)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(super) struct Ticket {
    pub(super) node: String,
    pub(super) cid: String,
    pub(super) size: usize,
    pub(super) until: i64,
    pub(super) message: i64,
}

/// The request never supplies a CID. Only a receipt that matches the live
/// user's original session can cause a lookup on the configured node.
pub(super) async fn find(
    state: &AppState,
    session: &Session,
    id: &str,
    pin: &str,
    receipt: &str,
) -> Result<Ticket, ApiError> {
    if pin.len() != 32
        || id.len() != 32
        || receipt.len() > 160
        || session.user.principal.grant().is_some()
    {
        return Err(not_found());
    }
    let row = sqlx::query(
        "SELECT p.cid,p.padded_size,p.expires_at,p.message_id,p.receipt_hash,b.node
         FROM media_ipfs_pins p JOIN media_ipfs_blocks b ON p.cid=b.cid
         WHERE p.pin=$1 AND p.media_id=$2 AND p.session_key=$3 AND p.uid=$4
          AND p.expires_at>$5 AND p.active=1 AND b.target=$6",
    )
    .bind(pin)
    .bind(id)
    .bind(db::secret_key(&session.token))
    .bind(session.user.uid)
    .bind(state.clock.unix())
    .bind(state.ipfs.target().ok_or_else(disabled)?)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let stored = row.try_get::<Vec<u8>, _>(4)?;
    if !bool::from(stored.as_slice().ct_eq(&digest(receipt))) {
        return Err(not_found());
    }
    let size = usize::try_from(row.try_get::<i64, _>(1)?).map_err(|_| not_found())?;
    if !(1..=MAX_BLOCK).contains(&size) {
        return Err(not_found());
    }
    Ok(Ticket {
        node: row.try_get(5)?,
        cid: row.try_get(0)?,
        size,
        until: row.try_get(2)?,
        message: row.try_get(3)?,
    })
}

/// Revocation commits before unpinning. A disabled or changed node can never
/// cause the old CID to be sent to a different endpoint.
pub(super) async fn discard(
    state: &AppState,
    session: &Session,
    media: &str,
    pin: &str,
) -> Result<(), ApiError> {
    if session.user.principal.grant().is_some() {
        return Err(not_found());
    }
    let row = sqlx::query(
        "DELETE FROM media_ipfs_pins WHERE pin=$1 AND media_id=$2 AND uid=$3 AND session_key=$4 RETURNING cid,active",
    )
    .bind(pin).bind(media).bind(session.user.uid).bind(db::secret_key(&session.token))
    .fetch_optional(&state.db).await?;
    if let Some(row) = row
        && row.try_get::<i64, _>(1)? != 0
    {
        let cid: String = row.try_get(0)?;
        // An offline Kubo leaves a durable, immediately due cleanup row.
        sqlx::query("UPDATE media_ipfs_blocks SET retry_at=0 WHERE cid=$1")
            .bind(&cid)
            .execute(&state.db)
            .await?;
        if let Some(target) = state.ipfs.target()
            && claim(&state.db, target, &cid, state.clock.unix()).await?
        {
            let _ = unpin(state, &cid, target).await;
        }
    }
    Ok(())
}

async fn claim(db: &Db, target: &str, cid: &str, now: i64) -> sqlx::Result<bool> {
    let changed = sqlx::query(
        "UPDATE media_ipfs_blocks SET retry_at=$1 WHERE cid=$2 AND target=$3 AND retry_at<=$4",
    )
    .bind(now.saturating_add(LEASE))
    .bind(cid)
    .bind(target)
    .bind(now)
    .execute(db)
    .await?
    .rows_affected();
    Ok(changed == 1)
}

async fn unpin(state: &AppState, cid: &str, target: &str) -> Result<(), ApiError> {
    let node: Option<String> = sqlx::query_scalar(
        "SELECT node FROM media_ipfs_blocks WHERE cid=$1 AND target=$2 AND NOT EXISTS (SELECT 1 FROM media_ipfs_pins WHERE cid=$1)"
    ).bind(cid).bind(target).fetch_optional(&state.db).await?;
    let Some(node) = node else {
        return Ok(());
    };
    if state.ipfs.identity().await? != node {
        return Err(unavailable());
    }
    state.ipfs.unpin(cid).await?;
    sqlx::query(
        "DELETE FROM media_ipfs_blocks WHERE cid=$1 AND target=$2 AND NOT EXISTS
        (SELECT 1 FROM media_ipfs_pins WHERE cid=$1)",
    )
    .bind(cid)
    .bind(target)
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Return false for orphaned, expired or revoked grants. A live forward
/// does not keep the pin of a removed original alive.
async fn keep(state: &AppState, cid: &str, now: i64) -> Result<bool, ApiError> {
    let row = sqlx::query(
        "SELECT p.server,p.username,p.uid,p.message_id,t.session_id,t.created_at,t.last_used_at,
                f.size,f.uploaded_at,f.ttl,mp.class
         FROM media_ipfs_pins p JOIN media f ON f.id=p.media_id
          JOIN messages m ON m.id=p.message_id AND m.media_id=p.media_id
          JOIN channels c ON c.id=m.channel_id AND c.server=p.server
          JOIN users u ON u.uid=p.uid AND u.username=p.username
          JOIN tokens t ON t.token=p.session_key AND t.username=u.username
          LEFT JOIN media_placement mp ON mp.media_id=f.id
         WHERE p.cid=$1 AND p.active=1 AND p.expires_at>$2 AND m.media_kind='server' AND m.media_removed=0
          AND f.disappear_at IS NULL AND m.expires_at IS NULL AND f.e2ee=0 AND m.e2ee=0
          AND m.author=u.username AND f.uploader=u.username AND u.suspended_at IS NULL
          AND NOT EXISTS (SELECT 1 FROM e2ee_devices d WHERE d.session=t.token
             AND (d.shared<>0 OR d.state<>'active' OR d.username<>u.username OR d.kind<>'device'))
          AND (m.media_expires_at IS NULL OR m.media_expires_at>$2)",
    ).bind(cid).bind(now).fetch_optional(&state.db).await?;
    let Some(row) = row else {
        return Ok(false);
    };
    if crate::api::upload_expiry::deadline(row.try_get(8)?, row.try_get(9)?)
        .is_some_and(|at| at <= now)
    {
        return Ok(false);
    }
    let server: String = row.try_get(0)?;
    let username: String = row.try_get(1)?;
    // Reuse the usual session checks when a session has a public handle.
    // Older tokens have no handle. They still obey site idle and age limits.
    let user = match row.try_get::<Option<String>, _>(4)? {
        Some(handle) => match crate::api::user_for_handle(state, &handle).await {
            Ok(user) => user,
            Err(e) if e.failed() => return Err(e),
            Err(_) => return Ok(false),
        },
        None => {
            if state
                .limits
                .session_ends(row.try_get(5)?, row.try_get(6)?)
                .is_some_and(|end| end <= now)
            {
                return Ok(false);
            }
            db::get_user(&state.db, &username).await?
        }
    };
    let Some(user) = user else { return Ok(false) };
    if user.uid != row.try_get::<i64, _>(2)?
        || user.username != username
        || crate::api::restricted(&state.db, &user, now).await
    {
        return Ok(false);
    }
    let user = user.plain();
    let message = crate::api::access::resolve_message(
        &state.db,
        row.try_get(3)?,
        Some(&user),
        &crate::api::access::Proof::none(),
    )
    .await;
    let message = match message {
        Ok(m) => m,
        Err(e) if e.failed() => return Err(e),
        Err(_) => return Ok(false),
    };
    let settings = crate::api::Settings::cached(&state.db).await;
    let switches = message.switches(&settings);
    if message.scope().server() != Some(server.as_str())
        || !message.channel().is_some_and(|c| c.server().is_member())
        || switches.part::<Attachments>().is_none()
        || switches.part::<Bulk>().is_none()
    {
        return Ok(false);
    }
    let class = match row.try_get::<Option<String>, _>(10)?.as_deref() {
        Some("voice_message") => rchat_placement::Class::VoiceMessage,
        None | Some("attachment") => rchat_placement::Class::Attachment,
        _ => return Ok(false),
    };
    let policy =
        super::super::Policy::load(&mut *state.db.acquire().await?, Some(&server), u64::MAX)
            .await?;
    let size = usize::try_from(row.try_get::<i64, _>(7)?).unwrap_or_default();
    Ok((1..=MAX_BLOCK).contains(&size)
        && super::plan(state, &policy, class, rchat_placement::Level::Plain, size).is_ok())
}

/// Process a bounded set of known CIDs. Never recreate a pin from a job.
/// Jobs on a different node skip these rows and leave them recoverable.
pub(crate) async fn sweep(state: &AppState) -> Result<(), ApiError> {
    let Some(target) = state.ipfs.target() else {
        return Ok(());
    };
    let now = state.clock.unix();
    let due: Vec<String> = sqlx::query_scalar(
        "SELECT cid FROM media_ipfs_blocks WHERE target=$1 AND retry_at<=$2 ORDER BY retry_at LIMIT $3",
    ).bind(target).bind(now).bind(BATCH).fetch_all(&state.db).await?;
    let mut failed = false;
    // Do not hold up other cleanup tasks for a whole batch of unreachable nodes.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    for cid in due {
        if !claim(&state.db, target, &cid, now).await? || keep(state, &cid, now).await? {
            continue;
        }
        sqlx::query("DELETE FROM media_ipfs_pins WHERE cid=$1")
            .bind(&cid)
            .execute(&state.db)
            .await?;
        match tokio::time::timeout_at(deadline, unpin(state, &cid, target)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => failed = true,
            Err(_) => return Err(unavailable()),
        }
    }
    if failed {
        return Err(unavailable());
    }
    Ok(())
}
