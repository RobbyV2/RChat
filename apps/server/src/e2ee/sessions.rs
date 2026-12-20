//! Devices and the sessions they are bound to: a device outlives its session, except a shared
//! computer's; a device no session used for long is retired; revoking a device leaves a
//! tombstone and takes it out of its groups.

use sqlx::{AnyConnection, Row};

use crate::api::ApiError;
use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::e2ee::driver::{Change, changed};
use crate::state::AppState;
use crate::ws::WsEvent;

/// Seconds between the checks of devices whose session ended.
pub const CHECK_SECS: u64 = 60;
/// Devices one check handles at most.
const BATCH: i64 = 500;

/// Revokes device `id` of `username` for `reason` and keeps a tombstone: no label, session,
/// approval bundle or share. Whether it was live.
pub async fn revoke(
    conn: &mut AnyConnection,
    username: &str,
    id: &str,
    reason: &str,
    now: i64,
) -> sqlx::Result<bool> {
    let done: Option<Option<i64>> = sqlx::query_scalar("UPDATE e2ee_devices SET state = 'revoked', revoked_reason = CASE WHEN app_id IS NOT NULL THEN 'retired' ELSE $3 END, revoked_at = $4, label = NULL, session = NULL, approval = NULL, share = NULL WHERE id = $1 AND username = $2 AND state <> 'revoked' RETURNING app_grant")
        .bind(id)
        .bind(username)
        .bind(reason)
        .bind(now)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(Some(grant)) = done {
        super::application::unbind(conn, id, grant, now).await?;
    }
    Ok(done.is_some())
}

/// Revokes every live device of `username` for `reason`, keeping tombstones. The devices it
/// revoked.
pub async fn revoke_all(
    conn: &mut AnyConnection,
    username: &str,
    reason: &str,
    now: i64,
) -> sqlx::Result<Vec<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM e2ee_devices WHERE username = $1 AND state <> 'revoked'",
    )
    .bind(username)
    .fetch_all(&mut *conn)
    .await?;
    let mut gone = Vec::with_capacity(ids.len());
    for id in ids {
        if revoke(conn, username, &id, reason, now).await? {
            gone.push(id);
        }
    }
    Ok(gone)
}

/// What an account's purge deletes of its encryption rows: everything but its device
/// tombstones, which keep its signatures checkable.
pub async fn purge(conn: &mut AnyConnection, username: &str, now: i64) -> sqlx::Result<()> {
    revoke_all(conn, username, "deleted", now).await?;
    for sql in [
        "DELETE FROM e2ee_keypackages WHERE device_id IN (SELECT id FROM e2ee_devices WHERE username = $1)",
        "DELETE FROM e2ee_welcomes WHERE device_id IN (SELECT id FROM e2ee_devices WHERE username = $1)",
        "DELETE FROM e2ee_challenges WHERE device_id IN (SELECT id FROM e2ee_devices WHERE username = $1)",
        "DELETE FROM e2ee_identity_rotations WHERE username = $1",
        "DELETE FROM e2ee_accounts WHERE username = $1",
        "DELETE FROM e2ee_backup_items WHERE username = $1",
        "DELETE FROM e2ee_backups WHERE username = $1",
    ] {
        sqlx::query(sql).bind(username).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Tells the account and its encrypted DM partners that devices of `username` changed state,
/// and takes them out of or into its groups.
pub async fn announce(
    state: &AppState,
    username: &str,
    devices: &[(String, &str)],
) -> Result<(), ApiError> {
    let peers: Vec<String> = sqlx::query_scalar("SELECT DISTINCT CASE WHEN d.user_a = $1 THEN d.user_b ELSE d.user_a END FROM dms d JOIN e2ee_spaces s ON s.dm_id = d.id WHERE (d.user_a = $1 OR d.user_b = $1) AND d.user_a <> d.user_b")
        .bind(username)
        .fetch_all(&state.db)
        .await?;
    for (device, device_state) in devices {
        state.hub.broadcast(WsEvent::E2eeDevice {
            username: username.to_string(),
            device_id: device.clone(),
            state: device_state.to_string(),
            peers: peers.clone(),
        });
    }
    changed(state, Change::Device { user: username }).await
}

/// Devices whose session ended: a shared computer's device is revoked (its share is gone with
/// it), any other one stays, unbound. Devices no session used for `E2EE_DEVICE_IDLE_DAYS` are
/// revoked as idle. Returns the devices it changed.
pub async fn settle(state: &AppState) -> Result<usize, ApiError> {
    let db = &state.db;
    let now = state.clock.unix();
    let ended = sqlx::query("SELECT id, username, shared FROM e2ee_devices WHERE session IS NOT NULL AND state <> 'revoked' AND NOT EXISTS(SELECT 1 FROM tokens t WHERE t.token = e2ee_devices.session) LIMIT $1")
        .bind(BATCH)
        .fetch_all(db)
        .await?;
    let retired_devices = super::application::retire_ended(db, now, BATCH).await?;
    for (username, _, name) in &retired_devices {
        let notice = notices::send(
            state,
            &NewNotice {
                username,
                server: None,
                channel_id: None,
                kind: NoticeKind::Security,
                text: &format!(
                    "The application \"{name}\" no longer reads encrypted chats because it was not used for 90 days. Give access again if needed."
                ),
                jump: None,
            },
        )
        .await
        .map_err(ApiError::from)?;
        let _ = notice;
    }
    let mut revoked: Vec<(String, String)> = retired_devices
        .into_iter()
        .map(|(username, id, _)| (username, id))
        .collect();
    let retired = revoked.len();
    let idle_since = now - i64::from(state.limits.e2ee_device_idle_days) * 86_400;
    let idle = sqlx::query("SELECT id, username FROM e2ee_devices WHERE session IS NULL AND app_id IS NULL AND state <> 'revoked' AND kind = 'device' AND last_seen_at < $1 LIMIT $2")
        .bind(idle_since)
        .bind(BATCH)
        .fetch_all(db)
        .await?;
    let mut conn = db.acquire().await?;
    for r in &ended {
        let (id, username, shared): (String, String, i64) =
            (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        match shared != 0 {
            true => {
                if revoke(&mut conn, &username, &id, "lost", now).await? {
                    revoked.push((username, id));
                }
            }
            false => {
                sqlx::query("UPDATE e2ee_devices SET session = NULL, last_seen_at = $2 WHERE id = $1 AND NOT EXISTS(SELECT 1 FROM tokens t WHERE t.token = e2ee_devices.session)")
                    .bind(&id)
                    .bind(now)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    for r in &idle {
        let (id, username): (String, String) = (r.try_get(0)?, r.try_get(1)?);
        if revoke(&mut conn, &username, &id, "idle", now).await? {
            revoked.push((username, id));
        }
    }
    drop(conn);
    let changed_devices = ended.len() + idle.len() + retired;
    let mut by_user: std::collections::BTreeMap<String, Vec<(String, &str)>> = Default::default();
    for (username, id) in revoked {
        by_user.entry(username).or_default().push((id, "revoked"));
    }
    for (username, devices) in &by_user {
        announce(state, username, devices).await?;
    }
    Ok(changed_devices)
}

/// Revokes every live device of `username` but `keep` as a security removal: another session
/// was asked to lose its encryption access too.
pub async fn revoke_others(
    state: &AppState,
    username: &str,
    keep: Option<&str>,
) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM e2ee_devices WHERE username = $1 AND kind = 'device' AND state <> 'revoked'")
        .bind(username)
        .fetch_all(&state.db)
        .await?;
    let mut conn = state.db.acquire().await?;
    let mut gone = Vec::new();
    for id in ids {
        if Some(id.as_str()) != keep && revoke(&mut conn, username, &id, "retired", now).await? {
            gone.push((id, "revoked"));
        }
    }
    drop(conn);
    if gone.is_empty() {
        return Ok(());
    }
    announce(state, username, &gone).await
}

/// `settle` right after a session ended, logging a failure.
pub async fn ended(state: &AppState) {
    if let Err(e) = settle(state).await {
        tracing::warn!(
            "devices of ended sessions could not be settled: {}",
            e.error()
        );
    }
}
