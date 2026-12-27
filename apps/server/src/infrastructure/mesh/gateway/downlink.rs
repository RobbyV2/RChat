//! A one-shot downlink. The choice stores a message cursor, never a copy
//! of the text. Check the original message and its audience at dispatch.
//! Commit the cursor, device counter and node airtime before sealing.

use rchat_mesh::airtime::{self, Preset};
use rchat_mesh::body::{Invalid, Message, Prepared};
use rchat_mesh::budget::{DECODED_MAX, FRAME_MAX};
use rchat_mesh::keys::{KeyId, Reader, route_of};
use rchat_mesh::roots::Pairing;
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store};
use sqlx::{AnyConnection, Row};

use super::{AIRTIME_MS, Bound, Gateway, HEARD_SECS, charge};
use crate::api::access::{self, Proof, not_found};
use crate::api::messages::SendTo;
use crate::api::{self, ApiError};
use crate::crypt::body::Scope as StoredScope;
use crate::db::{self, User};
use crate::infrastructure::{
    domains,
    mesh::{
        gate::{self, Place},
        keys, membership,
    },
    mesh_options,
};
use crate::state::AppState;

struct Pending {
    bound: Bound,
    receiver: Gateway,
    choice: i64,
    pairing: Pairing,
    scope: String,
    after: i64,
    message: i64,
}

pub(super) async fn next(
    state: &AppState,
    preset: Preset,
    receiver: Gateway,
) -> Result<Option<Vec<u8>>, ApiError> {
    let options = mesh_options(state).await?;
    if !options.mesh || !options.mesh_uplink {
        return Ok(None);
    }
    let Some(preset) = airtime::PRESETS.iter().find(|p| p.name == preset.name) else {
        return Ok(None);
    };
    let now = state.clock.unix();
    let since = membership::cutoff(&options, now);
    let interval = options.mesh_rate_secs.max(preset.rate_secs);
    if sqlx::query(
        "SELECT 1 FROM mesh_radio_choices WHERE heard_until>0 AND heard_until<=$1 LIMIT 1",
    )
    .bind(now)
    .fetch_optional(&state.db)
    .await?
    .is_some()
    {
        sqlx::query("UPDATE mesh_radio_choices SET heard_until=0,receiver=NULL WHERE heard_until>0 AND heard_until<=$1")
            .bind(now).execute(&state.db).await?;
    }
    // Two indexed lookups by numeric channel/DM, never a scan matching a
    // concatenation of a scope prefix and every message id.
    let rows = sqlx::query(
        "SELECT q.id AS choice,q.after_message,s.scope,s.pairing,d.id AS device,
                d.username,d.session_key,d.key_wrapped,t.session_id,x.domain_id,m.id AS message_id
         FROM mesh_radio_choices q
         JOIN mesh_scopes s ON s.id=q.pairing_id
         JOIN mesh_devices d ON d.id=s.device AND d.username=s.username
         JOIN tokens t ON t.token=d.session_key AND t.username=d.username
         LEFT JOIN domain_sessions x ON x.token=t.token
         JOIN messages m ON m.id=CASE WHEN q.channel_id IS NOT NULL
           THEN (SELECT MIN(mc.id) FROM messages mc WHERE mc.channel_id=q.channel_id AND mc.id>q.after_message)
           ELSE (SELECT MIN(md.id) FROM messages md WHERE md.dm_id=q.dm_id AND md.id>q.after_message) END
         WHERE q.heard_until>$1 AND d.refreshed_at >= $2 AND t.session_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM mesh_radio_counters k WHERE k.device=d.id AND k.last_sent>$3)
           AND q.receiver=$4 AND q.heard_until<=$5
           AND (x.domain_id IS NULL OR EXISTS(SELECT 1 FROM site_domains a WHERE a.id=x.domain_id AND a.state='active'))
         ORDER BY m.id,q.id LIMIT 8",
    )
    .bind(now)
    .bind(since)
    .bind(now - i64::from(interval))
    .bind(receiver.0.as_slice())
    .bind(now + HEARD_SECS)
    .fetch_all(&state.db)
    .await?;
    for row in rows {
        let pending = Pending {
            bound: Bound::read(&row)?,
            receiver,
            choice: row.try_get("choice")?,
            scope: row.try_get("scope")?,
            pairing: keys::pairing(&row.try_get::<Vec<u8>, _>("pairing")?)?,
            after: row.try_get("after_message")?,
            message: row.try_get("message_id")?,
        };
        let result = domains::SocketDomain::capture(state)
            .run(pending.prepare(state, preset, interval, since))
            .await;
        match result {
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Ok(None) => continue,
            Err(e) if e.failed() => return Err(e),
            Err(_) => {
                // No backlog of previously forbidden or unsupported messages
                // can become deliverable after a later permission change.
                pending
                    .advance(&mut *state.db.acquire().await?, state.clock.unix())
                    .await?;
            }
        }
    }
    Ok(None)
}

impl Pending {
    async fn advance(&self, conn: &mut AnyConnection, now: i64) -> sqlx::Result<bool> {
        Ok(sqlx::query(
            "UPDATE mesh_radio_choices SET after_message=$1 WHERE id=$2 AND after_message=$3 AND heard_until>$4 AND receiver=$5"
        ).bind(self.message).bind(self.choice).bind(self.after).bind(now)
            .bind(self.receiver.0.as_slice()).execute(conn).await?.rows_affected()==1)
    }

    async fn prepare(
        &self,
        state: &AppState,
        preset: &Preset,
        interval: u32,
        since: i64,
    ) -> Result<Option<Vec<u8>>, ApiError> {
        let db = &state.db;
        let user = self.bound.viewer(state).await?.ok_or_else(not_found)?;
        let Some(place) = api::allowed(Place::open(db, &user, &self.scope).await)? else {
            // A lost read right or a DM block must not leave a dormant
            // subscription which silently resumes when access changes.
            sqlx::query("DELETE FROM mesh_radio_choices WHERE id=$1 AND receiver=$2")
                .bind(self.choice)
                .bind(self.receiver.0.as_slice())
                .execute(db)
                .await?;
            return Ok(None);
        };
        let message =
            access::resolve_message(db, self.message, Some(&user), &Proof::none()).await?;
        let scope = message.plain()?.scope();
        let expected = match place.to {
            SendTo::Channel(id) => StoredScope::Channel(id),
            SendTo::Dm(id) => StoredScope::Dm(id),
            SendTo::Thread(_) => return Err(not_found()),
        };
        if StoredScope::of(scope.channel_id(), scope.dm_id()) != Some(expected)
            || scope.thread_root_id().is_some()
            || scope.kind() != "user"
            || scope.author() == user.username
            || scope.expires_at().is_some()
            || scope.media_id().is_some()
        {
            return Err(not_found());
        }
        let key = self.bound.device_key(state).await?;
        let mut tx = db::begin_write(db).await?;
        if let Some(server) = place.server() {
            db::lock_server(&mut tx, server).await?;
        }
        let now = state.clock.unix();
        let day = gate::minute(now)? / 1440;
        gate::site_in(&mut tx, true).await?;
        place.check_in(&mut tx, &user.username, false).await?;
        self.live(&mut tx, &user, scope.author(), since, now)
            .await?;
        if !self.advance(&mut tx, now).await? {
            return Ok(None);
        }
        let Some((Some(actual), author, body)) =
            api::seal::stored_parts(db::ring(db), &mut tx, self.message).await?
        else {
            return Err(not_found());
        };
        if actual != expected || author != scope.author() || body.unreadable {
            return Err(not_found());
        }
        let payload = text(body.parts.content).ok_or_else(not_found)?;
        let length = FRAME_MAX - payload.remaining();
        let ms = airtime::ms(preset, airtime::radio_bytes(length, true)).ceil() as i64;
        if !charge(&mut tx, "airtime", now / 3600, ms, AIRTIME_MS).await? {
            return Ok(None);
        }
        let Some(counter) = reserve(&mut tx, self.bound.id, now, interval).await? else {
            return Ok(None);
        };
        tx.commit().await?;

        // Only the device that did the H1 exchange knows this daily root.
        // The same pairing in the space's ordinary root cannot open this.
        let reader = Reader::hosted(
            route_of(&state.instance.id),
            &key.downlink(day),
            &place.scope,
            &self.pairing,
            day,
        );
        let node = Node::connected(true, Some(false), interval).map_err(|_| unavailable())?;
        let sender = Send {
            node: &node,
            reader: &reader,
            authority: Authority::Hosted(&key),
            highest_accepted: None,
            now_unix: now as u64,
        };
        let bytes = sender
            .seal(&payload, &mut Reserved(counter))
            .map_err(|_| unavailable())?;
        Ok(Some(bytes))
    }

    /// Recheck the exact live binding before claiming the cursor. Only current
    /// local account text is eligible. No forwarded messages, guest traffic,
    /// integrations, mesh echoes, disappearing messages or encrypted envelopes.
    async fn live(
        &self,
        conn: &mut AnyConnection,
        user: &User,
        author: &str,
        since: i64,
        now: i64,
    ) -> Result<(), ApiError> {
        let lock = if conn.backend_name() == "PostgreSQL" {
            " FOR SHARE OF d,s,t,m,u,a"
        } else {
            ""
        };
        let sql = format!("SELECT 1 FROM mesh_radio_choices q
            JOIN mesh_scopes s ON s.id=q.pairing_id
            JOIN mesh_devices d ON d.id=s.device AND d.username=s.username
            JOIN tokens t ON t.token=d.session_key AND t.username=d.username
            JOIN users u ON u.username=d.username
            JOIN messages m ON m.id=$1 AND (m.channel_id=q.channel_id OR m.dm_id=q.dm_id)
            JOIN users a ON a.username=m.author
            WHERE q.id=$2 AND s.scope=$3 AND s.pairing=$4 AND d.id=$5 AND d.session_key=$6
              AND d.refreshed_at >= $7 AND t.session_id=$8 AND u.uid=$9 AND m.author=$10
              AND m.created_at >= $11 AND m.created_at <= $12 AND q.heard_until>$12
              AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
              AND a.uid>0 AND a.suspended_at IS NULL AND a.password_hash <> '!purging'
              AND m.kind='user' AND m.thread_root_id IS NULL AND m.e2ee=0 AND m.expires_at IS NULL
              AND m.webhook_id IS NULL AND m.webhook_name IS NULL AND m.media_id IS NULL
              AND m.fwd_author IS NULL AND m.fwd_source_id IS NULL AND m.fwd_created_at IS NULL
              AND NOT EXISTS(SELECT 1 FROM mesh_frames f WHERE f.message_id=m.id)
              AND NOT EXISTS(SELECT 1 FROM blocks b WHERE (b.blocker=u.username AND b.blocked=m.author)
                 OR (b.blocker=m.author AND b.blocked=u.username)){lock}");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.message)
            .bind(self.choice)
            .bind(&self.scope)
            .bind(self.pairing.as_slice())
            .bind(self.bound.id)
            .bind(&self.bound.stored)
            .bind(since)
            .bind(&self.bound.handle)
            .bind(user.uid)
            .bind(author)
            .bind(now - 86_400)
            .bind(now)
            .fetch_optional(conn)
            .await?
            .ok_or_else(not_found)?;
        Ok(())
    }
}

fn unavailable() -> ApiError {
    ApiError::unavailable("Cannot seal the mesh downlink", None)
}

fn text(text: String) -> Option<Prepared> {
    let length = text.len();
    let encode = |text| Prepared::new(&Message::Text { reply: None, text }, false);
    match encode(text) {
        Ok(body) => Some(body),
        Err(Invalid::TooLong { .. }) => {
            encode(format!("[long message, {length} bytes, open when online]")).ok()
        }
        Err(Invalid::Text) if length > DECODED_MAX => {
            encode(format!("[long message, {length} bytes, open when online]")).ok()
        }
        Err(_) => None,
    }
}

// A monotonically increasing per-device value survives both subscription
// changes and restarts. Never roll an exhausted key's counter back to zero.
async fn reserve(
    conn: &mut AnyConnection,
    device: i64,
    now: i64,
    interval: u32,
) -> Result<Option<u64>, ApiError> {
    let first = u32::from_be_bytes(rchat_crypto::random::array().map_err(ApiError::internal)?)
        & 0x7fff_ffff;
    let counter: Option<i64> = sqlx::query_scalar(
        "INSERT INTO mesh_radio_counters(device,next_counter,last_sent) VALUES($1,$2,$3)
         ON CONFLICT(device) DO UPDATE SET next_counter=mesh_radio_counters.next_counter+1,last_sent=$3
         WHERE mesh_radio_counters.next_counter<=4294967295 AND mesh_radio_counters.last_sent<=$4
         RETURNING next_counter-1"
    ).bind(device).bind(i64::from(first)+1).bind(now).bind(now-i64::from(interval))
        .fetch_optional(conn).await?;
    counter
        .map(u64::try_from)
        .transpose()
        .map_err(ApiError::internal)
}

struct Reserved(u64);

impl Store for Reserved {
    fn reserve(
        &mut self,
        _: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        let spent = std::mem::replace(&mut self.0, u64::MAX);
        update(Some(spent), None)
    }
}
