//! One random grant per session and original file. Foreign keys revoke it on
//! sign-out or deletion. The original message must still show the same file
//! even if a forward keeps the media row alive.

use rchat_placement::{Class, Exposure, KeyHome, Level, Placement, Store, decide};
use rchat_settings::features::{Attachments, Bulk};
use sqlx::Row;

use super::super::{Choice, Policy, refused};
use super::block::{self, Sealed};
use super::{LIFETIME, too_large};
use crate::api::access::{Proof, not_found, resolve_message};
use crate::api::media::{self, Charge};
use crate::api::reauth::Session;
use crate::api::{self, ApiError};
use crate::db::{self, MediaKind};
use crate::state::AppState;

/// A live read of the original file and the site's current decision.
pub(in crate::infrastructure::stores) struct Original {
    /// Effective byte budget of the billed uploader.
    pub(in crate::infrastructure::stores) budget: u64,
    /// Name resolved by the access gate, absent in a direct conversation.
    pub(in crate::infrastructure::stores) server: Option<String>,
    pub(in crate::infrastructure::stores) placement: Placement,
    pub(in crate::infrastructure::stores) size: usize,
    pub(in crate::infrastructure::stores) until: i64,
    /// A named object is eligible only through its recorded site bucket.
    /// The absence of a name allows database bytes only.
    pub(in crate::infrastructure::stores) store: Option<String>,
    message: i64,
}

impl Original {
    /// A new message, different account or different use of the same file
    /// cannot reuse this device's encrypted key.
    pub(in crate::infrastructure::stores) fn binding(
        &self,
        id: &str,
        uid: i64,
        until: i64,
    ) -> String {
        let class = match self.placement.class() {
            Class::VoiceMessage => "voice_message",
            _ => "attachment",
        };
        let mut binding = format!(
            "v1/{uid}/{id}/{}/{class}/{}/{until}",
            self.message, self.size
        );
        if let Some(name) = &self.store {
            binding.push_str("/s3/");
            binding.push_str(name);
        }
        hex::encode(rchat_crypto::hash::sha256(binding.as_bytes()))
    }
}

/// Recheck session expiry and account restrictions after any slow transfer.
/// Delegated clients and staff acting outside their ordinary access are excluded.
async fn viewer(state: &AppState, session: &Session) -> Result<db::User, ApiError> {
    if session.user.principal.grant().is_some() || session.user.uid <= 0 {
        return Err(not_found());
    }
    let (user, created) = api::session_for_token(state, &session.token)
        .await?
        .ok_or_else(not_found)?;
    if user.uid != session.user.uid
        || user.username != session.user.username
        || created != session.created_at
    {
        return Err(not_found());
    }
    Ok(user.plain())
}

fn hidden(error: ApiError) -> ApiError {
    if error.failed() { error } else { not_found() }
}

/// Only an explicit local pin request may ask the model about the owner's
/// node. The ordinary upload and offer paths do not gain that capability.
pub(super) async fn permit(
    state: &AppState,
    session: &Session,
    id: &str,
    message_id: i64,
) -> Result<Original, ApiError> {
    permit_copy(state, session, id, message_id, Store::Own).await
}

/// The two explicit copy operations share ownership and expiry checks. A
/// public pin additionally requires configured Kubo and a manager decision.
pub(in crate::infrastructure::stores) async fn permit_copy(
    state: &AppState,
    session: &Session,
    id: &str,
    message_id: i64,
    destination: Store,
) -> Result<Original, ApiError> {
    if !identifier(id) || message_id <= 0 {
        return Err(not_found());
    }
    let user = viewer(state, session).await?;
    let db = &state.db;
    // Shared devices must never retain a private device copy. A device
    // that is pending approval or revoked cannot act for this session.
    if sqlx::query("SELECT 1 FROM e2ee_devices WHERE session=$1 AND (shared<>0 OR state<>'active' OR username<>$2 OR kind<>'device') LIMIT 1")
        .bind(db::secret_key(&session.token)).bind(&user.username)
        .fetch_optional(db).await?.is_some() {
        return Err(not_found());
    }
    let proof = Proof::none();
    let message = resolve_message(db, message_id, Some(&user), &proof)
        .await
        .map_err(hidden)?;
    let scope = message.scope();
    if scope.author() != user.username
        || scope.media_id() != Some(id)
        || scope.media_kind() != MediaKind::Server
        || scope.kind() != "user"
        || scope.e2ee()
        || scope.expires_at().is_some()
        || (scope.dm_id().is_none() && !message.channel().is_some_and(|c| c.server().is_member()))
    {
        return Err(not_found());
    }
    let grant_until = media::media_view_ok(db, &proof, id, Some(&user))
        .await
        .map_err(hidden)?;
    let mut limits =
        api::access_profiles::content::upload(state, Charge::own(&user.username), media::budget())
            .await?;
    limits.settings.bulk = api::access_profiles::for_caller(
        db,
        &user.username,
        rchat_access_policy::Switch::Bulk,
        limits.settings.bulk,
        &rchat_settings::items::FEATURE_BULK,
    )
    .await?;
    let switches = message.switches(&limits.settings);
    if switches.part::<Attachments>().is_none() || switches.part::<Bulk>().is_none() {
        return Err(not_found());
    }
    let row = sqlx::query(
        "SELECT f.size, f.uploaded_at, f.ttl, m.media_expires_at, f.seal_key, p.class, r.store
         FROM media f JOIN messages m ON m.media_id=f.id
         LEFT JOIN media_placement p ON p.media_id=f.id
         LEFT JOIN media_store_refs r ON r.media_id=f.id
         WHERE f.id=$1 AND m.id=$2 AND f.uploader=$3 AND m.author=$3
          AND m.media_kind='server' AND m.media_removed=0 AND m.webhook_id IS NULL
          AND m.fwd_source_id IS NULL AND m.fwd_created_at IS NULL
          AND m.expires_at IS NULL AND f.disappear_at IS NULL AND m.e2ee=0 AND f.e2ee=0
          AND (
            (r.store IS NULL AND (f.data IS NOT NULL OR EXISTS (SELECT 1 FROM media_chunks c WHERE c.media_id=f.id)))
            OR (r.store IS NOT NULL AND f.data IS NULL AND NOT EXISTS (SELECT 1 FROM media_chunks c WHERE c.media_id=f.id)))",
    )
    .bind(id)
    .bind(message_id)
    .bind(&user.username)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let store: Option<String> = row.try_get(6)?;
    if store
        .as_ref()
        .is_some_and(|name| !state.named_stores.contains_key(name))
    {
        return Err(not_found());
    }
    let size = usize::try_from(row.try_get::<i64, _>(0)?).map_err(|_| not_found())?;
    let now = state.clock.unix();
    let until = api::upload_expiry::deadline(row.try_get(1)?, row.try_get(2)?)
        .into_iter()
        .chain(row.try_get::<Option<i64>, _>(3)?)
        .chain(grant_until)
        .fold(now.saturating_add(LIFETIME), i64::min);
    if until <= now || size == 0 {
        return Err(not_found());
    }
    if size > limits.max {
        return Err(too_large());
    }
    block::length(size)?;
    let level = match row.try_get::<Option<i64>, _>(4)? {
        Some(_) => Level::Sealed,
        None => Level::Plain,
    };
    let class = match row.try_get::<Option<String>, _>(5)?.as_deref() {
        None | Some("attachment") => Class::Attachment,
        Some("voice_message") => Class::VoiceMessage,
        _ => return Err(not_found()),
    };
    let policy = Policy::load(&mut *db.acquire().await?, scope.server(), limits.max as u64).await?;
    let placement = match destination {
        Store::Own => {
            let mut ask = policy.ask(
                class,
                level,
                size as u64,
                Choice {
                    store: Some(Store::Own),
                    saved: None,
                },
            );
            ask.own_node = true;
            decide(&ask).map_err(refused)?
        }
        Store::Ipfs => super::super::public::plan(state, &policy, class, level, size)?,
        _ => return Err(not_found()),
    };
    if placement.store() != destination
        || placement.exposure() != Exposure::Ciphertext(KeyHome::Instance)
        || !placement.pad()
    {
        return Err(not_found());
    }
    Ok(Original {
        store,
        budget: limits.budget,
        server: scope.server().map(str::to_owned),
        size,
        placement,
        until,
        message: message_id,
    })
}

fn identifier(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A sealed file's random handle and CID reveal no filename or plaintext digest.
#[derive(PartialEq, Eq)]
pub(super) struct Grant {
    pub(super) pin: String,
    pub(super) cid: String,
    pub(super) message: i64,
    pub(super) until: i64,
}

pub(super) async fn find(
    state: &AppState,
    session: &Session,
    id: &str,
    pin: &str,
) -> Result<Grant, ApiError> {
    if !identifier(id) || !identifier(pin) || session.user.principal.grant().is_some() {
        return Err(not_found());
    }
    let row = sqlx::query(
        "SELECT cid, message_id, expires_at FROM media_device_pins
         WHERE pin=$1 AND media_id=$2 AND uid=$3 AND session_key=$4 AND expires_at>$5",
    )
    .bind(pin)
    .bind(id)
    .bind(session.user.uid)
    .bind(db::secret_key(&session.token))
    .bind(state.clock.unix())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    Ok(Grant {
        pin: pin.to_owned(),
        cid: row.try_get(0)?,
        message: row.try_get(1)?,
        until: row.try_get(2)?,
    })
}

/// Also called by the jobs sweep when nobody is making new pins.
pub(super) async fn expire(
    conn: &mut sqlx::AnyConnection,
    now: i64,
    batch: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM media_device_pins WHERE pin IN
        (SELECT pin FROM media_device_pins WHERE expires_at <= $1 ORDER BY expires_at LIMIT $2)",
    )
    .bind(now)
    .bind(batch)
    .execute(conn)
    .await?;
    Ok(())
}

/// A grant can only be created from the live session, original file and message.
/// Replacing one revokes the older handle atomically.
pub(super) async fn save(
    state: &AppState,
    session: &Session,
    id: &str,
    message: i64,
    until: i64,
    block: &Sealed,
) -> Result<(), ApiError> {
    let now = state.clock.unix();
    if until <= now {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    expire(&mut tx, now, 32).await?;
    let changed = sqlx::query(
        "INSERT INTO media_device_pins(pin, media_id, message_id, uid, session_key, cid, expires_at)
         SELECT $1, f.id, m.id, u.uid, t.token, $6, $7
         FROM media f JOIN messages m ON m.media_id=f.id
         JOIN users u ON u.username=f.uploader JOIN tokens t ON t.username=u.username
         WHERE f.id=$2 AND m.id=$3 AND u.uid=$4 AND t.token=$5
           AND m.author=u.username AND m.media_removed=0 AND m.media_kind='server'
           AND m.expires_at IS NULL AND f.disappear_at IS NULL AND m.e2ee=0 AND f.e2ee=0
         ON CONFLICT(session_key, media_id) DO UPDATE SET pin=excluded.pin, message_id=excluded.message_id,
           uid=excluded.uid, cid=excluded.cid, expires_at=excluded.expires_at",
    )
    .bind(&block.pin).bind(id).bind(message).bind(session.user.uid).bind(db::secret_key(&session.token))
    .bind(&block.cid).bind(until).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(not_found());
    }
    tx.commit().await?;
    Ok(())
}

/// Revocation needs only the same live account and session. A changed place
/// rule must not stop its owner from removing the copy.
pub(super) async fn remove(
    state: &AppState,
    session: &Session,
    id: &str,
    pin: &str,
) -> Result<(), ApiError> {
    let user = viewer(state, session).await?;
    if identifier(id) && identifier(pin) {
        sqlx::query("DELETE FROM media_device_pins WHERE pin=$1 AND media_id=$2 AND uid=$3 AND session_key=$4")
            .bind(pin).bind(id).bind(user.uid).bind(db::secret_key(&session.token)).execute(&state.db).await?;
    }
    Ok(())
}
