//! End-to-end encrypted messages: what a send carries, and the checks its envelope passes
//! before it is stored.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::envelope::Envelope;
use rchat_e2ee::ephemeral::{TIMERS, window_holds};
use serde::Deserialize;
use sqlx::Row;
use utoipa::ToSchema;

use super::E2eeDevice;
use crate::api::ApiError;
use crate::e2ee::keypackages::usable_after;
use crate::state::AppState;

const INVALID: &str = "Invalid envelope";
const TIMER_MISMATCH: &str = "Timer mismatch";

/// An end-to-end encrypted message.
#[derive(Deserialize, ToSchema)]
pub struct E2eeSend {
    /// The envelope, base64url without padding: sealed for the DM's group at its current
    /// epoch, by this session's device.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
    /// Seconds until it disappears, from 300, 3600, 28800, 86400, 604800 and 2592000; the
    /// envelope's timer must match. Left out for none.
    #[serde(default)]
    pub expires_in: Option<u32>,
}

/// An encrypted message that passed the checks, ready to store. Only `check` makes one.
pub struct Sealed {
    pub(crate) group: String,
    pub(crate) epoch: i64,
    pub(crate) sender_leaf: i64,
    pub(crate) device: String,
    pub(crate) timer: i64,
    pub(crate) env: Vec<u8>,
    pub(crate) frank: String,
}

/// Checks an encrypted message for DM `dm` from `device` at `now`: `envelope`'s checks, with
/// the timer `expires_in` asks for.
pub async fn check(
    state: &AppState,
    dm: i64,
    peer: &str,
    device: &E2eeDevice,
    send: &E2eeSend,
    now: i64,
) -> Result<Sealed, ApiError> {
    envelope(
        state,
        dm,
        peer,
        device,
        (&send.env, &send.frank),
        send.expires_in.unwrap_or(0),
        now,
    )
    .await
}

/// Checks encrypted content for DM `dm` from `device` at `now`: the DM's group is live; the
/// envelope is for it, at its current epoch, from the caller's leaf, with the timer `timer`
/// (0 or one of the set) and a window that holds now; no removal waits for its commit; and the
/// other side has a device in the group when it has any. The switch's uniform 404 comes first,
/// after the access gate the caller passed.
pub async fn envelope(
    state: &AppState,
    dm: i64,
    peer: &str,
    device: &E2eeDevice,
    (env, frank): (&str, &str),
    timer: u32,
    now: i64,
) -> Result<Sealed, ApiError> {
    let db = &state.db;
    crate::e2ee::require_on(db).await?;
    let group = sqlx::query("SELECT g.id, g.epoch, g.last_epoch_at, g.request_device FROM e2ee_groups g JOIN e2ee_spaces s ON s.id = g.space_id WHERE s.dm_id = $1 AND s.state = 'on' AND g.state = 'live' ORDER BY s.generation DESC LIMIT 1")
        .bind(dm)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::encryption("Set up encryption first", "no_group", None, None))?;
    let (gid, epoch, started, committer): (String, i64, i64, Option<String>) = (
        group.try_get(0)?,
        group.try_get(1)?,
        group.try_get(2)?,
        group.try_get(3)?,
    );
    let invalid = || ApiError::invalid(INVALID, "e2ee");
    if device
        .application
        .as_ref()
        .is_some_and(|a| !a.reads(&gid, epoch, Some(dm)))
    {
        return Err(ApiError::insufficient_scope("encrypted.send"));
    }
    let bytes = URL_SAFE_NO_PAD.decode(env).map_err(|_| invalid())?;
    let env = Envelope::decode(&bytes).map_err(|_| invalid())?;
    if hex::encode(&env.group_id) != gid {
        return Err(invalid());
    }
    if i64::try_from(env.epoch).ok() != Some(epoch) {
        return Err(ApiError::encryption(
            "Stale epoch",
            "stale_epoch",
            None,
            Some(epoch),
        ));
    }
    let sender: Option<String> =
        sqlx::query_scalar("SELECT device_id FROM e2ee_leaves WHERE group_id = $1 AND leaf = $2")
            .bind(&gid)
            .bind(i64::from(env.sender_leaf))
            .fetch_optional(db)
            .await?;
    if sender.as_deref() != Some(device.id.as_str()) {
        if device.application.is_some() {
            return Err(ApiError::insufficient_scope("encrypted.send"));
        }
        return Err(invalid());
    }
    if env.timer != timer || (timer != 0 && !TIMERS.contains(&timer)) {
        return Err(ApiError::invalid(TIMER_MISMATCH, "e2ee"));
    }
    if timer != 0 {
        let (Ok(start), Ok(at)) = (u64::try_from(started), u64::try_from(now)) else {
            return Err(invalid());
        };
        if !window_holds(start, timer, env.window, at) {
            return Err(invalid());
        }
    }
    if super::groups::removal_pending(db, &gid, epoch).await? {
        return Err(ApiError::encryption(
            "Removal pending",
            "removal_pending",
            committer,
            Some(epoch),
        ));
    }
    if peer != device.username {
        let waiting = sqlx::query("SELECT COUNT(*), SUM(CASE WHEN EXISTS(SELECT 1 FROM e2ee_leaves l WHERE l.group_id = $2 AND l.device_id = d.id) THEN 1 ELSE 0 END), SUM(CASE WHEN EXISTS(SELECT 1 FROM e2ee_keypackages k WHERE k.device_id = d.id AND (k.last_resort = 1 OR k.expires_at > $3) AND k.expires_at > $4) THEN 1 ELSE 0 END) FROM e2ee_devices d WHERE d.username = $1 AND d.kind = 'device' AND d.state <> 'revoked'")
            .bind(peer)
            .bind(&gid)
            .bind(usable_after(&state.limits, now))
            .bind(now)
            .fetch_one(db)
            .await?;
        let (live, in_group, stocked): (i64, Option<i64>, Option<i64>) = (
            waiting.try_get(0)?,
            waiting.try_get(1)?,
            waiting.try_get(2)?,
        );
        if live > 0 && in_group.unwrap_or(0) == 0 {
            let control = match stocked.unwrap_or(0) {
                0 => "peer_no_keypackage",
                _ => "peer_pending",
            };
            return Err(ApiError::encryption(
                "Waiting for the other side",
                control,
                None,
                Some(epoch),
            ));
        }
    }
    if !frank_ok(frank) {
        return Err(invalid());
    }
    Ok(Sealed {
        group: gid,
        epoch,
        sender_leaf: i64::from(env.sender_leaf),
        device: device.id.clone(),
        timer: i64::from(timer),
        env: bytes,
        frank: frank.to_string(),
    })
}

/// Whether a new commitment has the full lowercase SHA-512 digest.
pub(crate) fn frank_ok(frank: &str) -> bool {
    frank.len() == 128
        && frank
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Sealed {
    /// Stores the body of message `id`, sent at `now`, and marks the message encrypted.
    pub(crate) async fn store(
        &self,
        conn: &mut sqlx::AnyConnection,
        id: i64,
        now: i64,
    ) -> sqlx::Result<()> {
        sqlx::query("UPDATE messages SET e2ee = 1 WHERE id = $1")
            .bind(id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("INSERT INTO e2ee_bodies(message_id, group_id, epoch, sender_leaf, device_id, timer, env, frank, expires_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9)")
            .bind(id)
            .bind(&self.group)
            .bind(self.epoch)
            .bind(self.sender_leaf)
            .bind(&self.device)
            .bind(self.timer)
            .bind(&self.env)
            .bind(&self.frank)
            .bind((self.timer > 0).then_some(now + self.timer))
            .execute(&mut *conn)
            .await
            .map(|_| ())
    }

    /// The body as messages carry it.
    pub(crate) fn body(&self, now: i64) -> crate::e2ee::content::MessageE2ee {
        crate::e2ee::content::MessageE2ee {
            group: self.group.clone(),
            epoch: self.epoch,
            sender_leaf: self.sender_leaf,
            device: self.device.clone(),
            timer: self.timer,
            env: URL_SAFE_NO_PAD.encode(&self.env),
            frank: self.frank.clone(),
            expires_at: (self.timer > 0).then_some(now + self.timer),
            media: None,
        }
    }
}

/// Deletes the encrypted messages whose timer ran out, a batch at a time; their bodies go with
/// them.
pub async fn sweep(db: &crate::db::Db, now: i64) -> sqlx::Result<u64> {
    crate::db::delete_batched(
        db,
        "DELETE FROM messages WHERE id IN (SELECT message_id FROM e2ee_bodies WHERE expires_at <= $1 LIMIT $2)",
        now,
    )
    .await
}
