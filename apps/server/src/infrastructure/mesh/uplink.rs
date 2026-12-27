//! Authenticate before reading text. The device tag, the address index and
//! the live session must all name the same device. No claimed relay fields
//! or user-supplied author, scope, timestamps or plaintext are accepted.

use std::sync::OnceLock;

use axum::http::StatusCode;
use rchat_mesh::body::{Message, Target};
use rchat_mesh::frame::{self, Head, Kind};
use rchat_mesh::instance::{
    FASTEST, FUTURE_MINUTES, GATEWAY_BATCH, HELD_MINUTES, Uplink, burst_for,
};
use rchat_mesh::keys::{DeviceKey, Reader, route_of};
use rchat_mesh::seal::{FrameHash, frame_hash};
use sqlx::{AnyConnection, Row};

use crate::api::access::not_found;
use crate::api::messages::{self, SendReq, SendTo};
use crate::api::reauth::Session;
use crate::api::{self, ApiError};
use crate::db::{self, Db};
use crate::infrastructure::MeshOptions;
use crate::state::AppState;

use super::gate::{self, Place};
use super::{MeshResult, MeshResults, MeshUpload, keys, membership};

impl MeshResult {
    fn new(status: Uplink, message_id: Option<i64>) -> Self {
        let status = match status {
            Uplink::Accepted => "accepted",
            Uplink::Ignored => "ignored",
            Uplink::NotOurs => "not_ours",
            Uplink::Forged => "forged",
            Uplink::Stale => "stale",
            Uplink::Future => "future",
            Uplink::Duplicate => "duplicate",
            Uplink::OverBurst => "over_burst",
            Uplink::Later => "later",
            Uplink::SlowMode => "slow_mode",
            Uplink::Dropped => "dropped",
        };
        Self { status, message_id }
    }

    fn refused(status: Uplink) -> Self {
        Self::new(status, None)
    }
}

struct Origin<'a> {
    user: &'a db::User,
    device: i64,
    token: String,
    key: DeviceKey,
    options: &'a MeshOptions,
}

pub(super) async fn batch(
    state: &AppState,
    session: &Session,
    req: MeshUpload,
    options: &MeshOptions,
) -> Result<MeshResults, ApiError> {
    if !(1..=GATEWAY_BATCH).contains(&req.frames.len()) {
        return Err(ApiError::invalid("Choose 1 to 16 mesh frames", "frames"));
    }
    let frames = req
        .frames
        .iter()
        .map(|text| keys::decode(text, "frames"))
        .collect::<Result<Vec<_>, _>>()?;
    let now = state.clock.unix();
    let token = db::secret_key(&session.token);
    let record: Vec<u8> = sqlx::query_scalar(
        "SELECT key_wrapped FROM mesh_devices
        WHERE id=$1 AND username=$2 AND session_key=$3 AND refreshed_at >= $4",
    )
    .bind(req.device)
    .bind(&session.user.username)
    .bind(&token)
    .bind(membership::cutoff(options, now))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    // The upload allowance guards work, even for malformed input. Only
    // committed messages count against the separate sender limits.
    let amount = i64::try_from(frames.len()).map_err(ApiError::internal)?;
    if amount > i64::from(options.mesh_uplink_per_min) || sqlx::query(
        "INSERT INTO mesh_uploads(uid,minute,amount) VALUES($1,$2,$3)
         ON CONFLICT(uid) DO UPDATE SET minute=$2, amount=CASE WHEN mesh_uploads.minute=$2 THEN mesh_uploads.amount+$3 ELSE $3 END
         WHERE mesh_uploads.minute < $2 OR (mesh_uploads.minute=$2 AND mesh_uploads.amount+$3 <= $4)")
        .bind(session.user.uid).bind(i64::from(gate::minute(now)?)).bind(amount)
        .bind(i64::from(options.mesh_uplink_per_min)).execute(&state.db).await?.rows_affected()==0 {
        return Err(ApiError::rate("Too many mesh frames this minute",Some(60)));
    }
    let instance = keys::instance(&state.db).await?;
    let ciphertext = keys::open(
        &state.db,
        &mut *state.db.acquire().await?,
        "mesh_devices",
        &token,
        &record,
    )
    .await?;
    let key = DeviceKey::accept(&instance, &ciphertext).map_err(ApiError::internal)?;
    let origin = Origin {
        user: &session.user,
        device: req.device,
        token,
        key,
        options,
    };
    let mut results = Vec::with_capacity(frames.len());
    for bytes in frames {
        results.push(origin.deliver(state, &bytes).await?);
    }
    Ok(MeshResults { results })
}

/// The local receiver has checked the tag and resolved the pairing's live
/// session. Use the same delivery checks and transaction as an app upload.
pub(super) async fn deliver_bound(
    state: &AppState,
    user: &db::User,
    device: i64,
    token: String,
    key: DeviceKey,
    options: &MeshOptions,
    bytes: &[u8],
) -> Result<MeshResult, ApiError> {
    Origin {
        user,
        device,
        token,
        key,
        options,
    }
    .deliver(state, bytes)
    .await
}

/// The only constructor is below, after the paired client's tag, address,
/// current access and message body all check out. Never deserialize a right.
pub(crate) struct MeshSend {
    place: Place,
    account: String,
    uid: i64,
    token: String,
    device: i64,
    pairing_id: i64,
    generation: i64,
    head: Head,
    hash: FrameHash,
    rate_secs: u32,
    held_per_hour: u32,
    // Return a per-frame decision from a transaction which must abort.
    refused: OnceLock<MeshResult>,
}

fn age(minute: u32, arrival: u32, days: u32) -> Result<(), Uplink> {
    if minute > arrival.saturating_add(FUTURE_MINUTES) {
        Err(Uplink::Future)
    } else if minute < arrival.saturating_sub(1440 * days) {
        Err(Uplink::Stale)
    } else {
        Ok(())
    }
}

impl Origin<'_> {
    async fn deliver(&self, state: &AppState, bytes: &[u8]) -> Result<MeshResult, ApiError> {
        let Some(parts) = frame::split(bytes) else {
            return Ok(MeshResult::refused(Uplink::Ignored));
        };
        let head = parts.head;
        if head.p2p || head.route != route_of(&state.instance.id) {
            return Ok(MeshResult::refused(Uplink::NotOurs));
        }
        if head.kind != Kind::Msg as u8 {
            return Ok(MeshResult::refused(Uplink::Ignored));
        }
        let db = &state.db;
        let now = state.clock.unix();
        let rows = sqlx::query("SELECT s.id,s.scope,s.pairing,r.id AS generation,r.day,r.root_wrapped
            FROM mesh_id_index i JOIN mesh_scopes s ON s.id=i.pairing_id
            JOIN mesh_devices d ON d.id=s.device JOIN mesh_day_roots r ON r.id=i.generation AND r.scope=s.scope
            WHERE i.space_id=$1 AND i.sender_id=$2 AND d.id=$3 AND d.session_key=$4 AND d.username=$5
              AND d.refreshed_at >= $6 AND r.day <= $7 AND s.send=1 LIMIT 2")
            .bind(head.space.as_slice()).bind(head.sender.as_slice()).bind(self.device)
            .bind(&self.token).bind(&self.user.username).bind(membership::cutoff(self.options,now))
            .bind(i64::from(head.day())).fetch_all(db).await?;
        let [row] = rows.as_slice() else {
            return Ok(MeshResult::refused(Uplink::NotOurs));
        };
        let day = head.day();
        if ![Some(day), day.checked_sub(1), day.checked_add(1)]
            .into_iter()
            .flatten()
            .any(|d| self.key.check_uplink(bytes, d))
        {
            return Ok(MeshResult::refused(Uplink::Forged));
        }
        if let Err(reason) = age(head.minute, gate::minute(now)?, self.options.mesh_days_kept) {
            return Ok(MeshResult::refused(reason));
        }
        let name: String = row.try_get("scope")?;
        let user = self.user.plain();
        let Some(place) = api::allowed(Place::open(db, &user, &name).await)? else {
            return Ok(MeshResult::refused(Uplink::NotOurs));
        };
        if !place.send {
            return Ok(MeshResult::refused(Uplink::NotOurs));
        }
        let pairing = keys::pairing(&row.try_get::<Vec<u8>, _>("pairing")?)?;
        let generation: i64 = row.try_get("generation")?;
        let root = keys::root(
            db,
            &mut *db.acquire().await?,
            &place.scope,
            u32::try_from(row.try_get::<i64, _>("day")?).map_err(ApiError::internal)?,
            generation,
            &row.try_get::<Vec<u8>, _>("root_wrapped")?,
        )
        .await?;
        let reader = Reader::hosted(head.route, &root, &place.scope, &pairing, day);
        let Some(Message::Text { text, reply }) = reader.open(bytes) else {
            return Ok(MeshResult::refused(Uplink::Dropped));
        };
        let send = MeshSend {
            place,
            account: user.username.clone(),
            uid: user.uid,
            token: self.token.clone(),
            device: self.device,
            pairing_id: row.try_get("id")?,
            generation,
            head,
            hash: frame_hash(bytes),
            rate_secs: self.options.mesh_rate_secs,
            held_per_hour: self.options.mesh_held_per_hour,
            refused: OnceLock::new(),
        };
        if let Some(replay) = send.replay(&mut *db.acquire().await?).await? {
            return Ok(replay);
        }
        let target = match reply {
            None => None,
            Some(t) => match reply_to(db, &name, t).await? {
                Some(id) => Some(id),
                None => return Ok(MeshResult::refused(Uplink::Dropped)),
            },
        };
        let mut req = SendReq::text(text, target);
        req.no_previews = true;
        let posted = Box::pin(messages::send_mesh(state, &user, send.place.to, req, &send)).await;
        match posted {
            Ok(m) => Ok(MeshResult::new(Uplink::Accepted, Some(m.id))),
            Err(e) => {
                if let Some(refused) = send.refused.into_inner() {
                    return Ok(refused);
                }
                if e.failed() {
                    return Err(e);
                }
                let reason = match e.status() {
                    StatusCode::TOO_MANY_REQUESTS
                        if e.reason().and_then(|r| r.control.as_deref()) == Some("slowmode") =>
                    {
                        Uplink::SlowMode
                    }
                    StatusCode::TOO_MANY_REQUESTS => Uplink::Later,
                    StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => Uplink::NotOurs,
                    _ => Uplink::Dropped,
                };
                Ok(MeshResult::refused(reason))
            }
        }
    }
}

async fn reply_to(db: &Db, scope: &str, target: Target) -> Result<Option<i64>, ApiError> {
    match target {
        Target::Id(id) => Ok(i64::try_from(id).ok()),
        Target::Mesh(sender, counter) => {
            let ids:Vec<i64> = sqlx::query_scalar(
                "SELECT message_id FROM mesh_frames WHERE scope=$1 AND sender_id=$2 AND counter=$3 LIMIT 2")
                .bind(scope).bind(sender.as_slice()).bind(i64::from(counter)).fetch_all(db).await?;
            // The ordinary reply gate checks the message, scope and history floor.
            Ok(match ids.as_slice() {
                [id] => Some(*id),
                _ => None,
            })
        }
        Target::Event(_) => Ok(None),
    }
}

impl MeshSend {
    fn rollback(&self, decision: MeshResult) -> ApiError {
        let _ = self.refused.set(decision);
        ApiError::conflict(StatusCode::CONFLICT, "Mesh frame not admitted")
    }

    async fn replay(&self, conn: &mut AnyConnection) -> Result<Option<MeshResult>, ApiError> {
        let prior: Option<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT hash,message_id FROM mesh_frames WHERE pairing_id=$1 AND generation=$2 AND counter=$3",
        )
        .bind(self.pairing_id)
        .bind(self.generation)
        .bind(i64::from(self.head.counter))
        .fetch_optional(conn)
        .await?;
        Ok(prior.map(|(hash, id)| {
            if hash == self.hash {
                MeshResult::new(Uplink::Duplicate, Some(id))
            } else {
                MeshResult::refused(Uplink::Dropped)
            }
        }))
    }

    async fn allowance(
        &self,
        conn: &mut AnyConnection,
        arrival: u32,
        slow: u32,
    ) -> Result<bool, ApiError> {
        let m = i64::from(self.head.minute);
        let held = arrival.saturating_sub(self.head.minute) > HELD_MINUTES;
        let rate = if held { FASTEST } else { self.rate_secs };
        let counts:Vec<(i64,i64)> = sqlx::query_as(
            "SELECT minute,COUNT(*) FROM mesh_frames WHERE device=$1 AND minute BETWEEN $2 AND $3 GROUP BY minute")
            .bind(self.device).bind(m-1).bind(m+1).fetch_all(&mut *conn).await?;
        let mut same = 0;
        let mut adjacent = 0;
        for (minute, n) in counts {
            if minute == m {
                same = n;
            } else {
                adjacent = adjacent.max(n);
            }
        }
        if same + adjacent >= i64::from(burst_for(rate)) {
            return Err(self.rollback(MeshResult::refused(if held {
                Uplink::Later
            } else {
                Uplink::OverBurst
            })));
        }
        if held {
            let start = frame::EPOCH_UNIX as i64 + i64::from(arrival / 60) * 3600;
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM mesh_frames WHERE scope=$1 AND uid=$2
                AND received_at >= $3 AND received_at < $4 AND held=1",
            )
            .bind(self.place.scope.name())
            .bind(self.uid)
            .bind(start)
            .bind(start + 3600)
            .fetch_one(&mut *conn)
            .await?;
            if count >= i64::from(self.held_per_hour) {
                return Err(self.rollback(MeshResult::refused(Uplink::Later)));
            }
        }
        if slow != 0 && sqlx::query("SELECT 1 FROM mesh_frames WHERE scope=$1 AND uid=$2 AND minute BETWEEN $3 AND $4 LIMIT 1")
            .bind(self.place.scope.name()).bind(self.uid).bind(m-i64::from(slow)+1).bind(m+i64::from(slow)-1)
            .fetch_optional(conn).await?.is_some() {
            return Err(self.rollback(MeshResult::refused(Uplink::SlowMode)));
        }
        Ok(held)
    }

    /// Called inside insert_message, before it commits or announces anything.
    /// A competing copy cannot spend this counter, burst or hourly slot twice.
    pub(crate) async fn finish_in(
        &self,
        conn: &mut AnyConnection,
        id: i64,
        now: i64,
    ) -> Result<(), ApiError> {
        if conn.backend_name() == "PostgreSQL" {
            sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1,0))")
                .bind(format!("mesh-upload:{}", self.uid))
                .execute(&mut *conn)
                .await?;
        }
        gate::site_in(conn, true).await?;
        let slow = self.place.check_in(conn, &self.account, true).await?;
        let (channel, dm) = match self.place.to {
            SendTo::Channel(channel) => (Some(channel), None),
            SendTo::Dm(dm) => (None, Some(dm)),
            SendTo::Thread(_) => return Err(not_found()),
        };
        let lock = if conn.backend_name() == "PostgreSQL" {
            " FOR SHARE OF s,d"
        } else {
            ""
        };
        let sql = format!("SELECT 1 FROM mesh_scopes s JOIN mesh_devices d ON d.id=s.device
            JOIN users u ON u.username=d.username JOIN mesh_id_index i ON i.pairing_id=s.id
            JOIN messages m ON m.id=$1 AND m.author=u.username
            WHERE s.id=$2 AND d.id=$3 AND d.session_key=$4 AND s.scope=$5 AND s.send=1
              AND i.generation=$6 AND u.uid=$7 AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
              AND m.thread_root_id IS NULL AND (m.channel_id=$8 OR m.dm_id=$9){lock}");
        let live = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(self.pairing_id)
            .bind(self.device)
            .bind(&self.token)
            .bind(self.place.scope.name())
            .bind(self.generation)
            .bind(self.uid)
            .bind(channel)
            .bind(dm)
            .fetch_optional(&mut *conn)
            .await?;
        live.ok_or_else(not_found)?;
        if let Some(replay) = self.replay(conn).await? {
            return Err(self.rollback(replay));
        }
        let held = self.allowance(conn, gate::minute(now)?, slow).await?;
        sqlx::query("INSERT INTO mesh_frames(device,generation,counter,scope,uid,sender_id,space_id,minute,hash,received_at,held,message_id,pairing_id)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
            .bind(self.device).bind(self.generation).bind(i64::from(self.head.counter)).bind(self.place.scope.name())
            .bind(self.uid).bind(self.head.sender.as_slice()).bind(self.head.space.as_slice())
            .bind(i64::from(self.head.minute)).bind(self.hash.as_slice()).bind(now).bind(i64::from(held))
            .bind(id).bind(self.pairing_id).execute(conn).await?;
        Ok(())
    }
}
