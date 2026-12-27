//! A subscription belongs to one live scope row. Turning it off removes
//! the window of radio contact. Keys and counters never depend on this row.

use sqlx::Row;

use super::{CHANNELS, Gateway, HEARD_SECS, LOCAL, MeshSetting, MeshSettings};
use crate::api::{self, ApiError, access::not_found, messages::SendTo, reauth::Session};
use crate::db;
use crate::infrastructure::{
    MeshOptions,
    mesh::{gate, membership},
};
use crate::state::AppState;

pub(super) async fn list(
    state: &AppState,
    session: &Session,
    options: &MeshOptions,
) -> Result<MeshSettings, ApiError> {
    let rows = sqlx::query(
        "SELECT d.id,s.scope FROM mesh_devices d
         LEFT JOIN mesh_scopes s ON s.device=d.id
           AND EXISTS(SELECT 1 FROM mesh_radio_choices q WHERE q.pairing_id=s.id)
         WHERE d.username=$1 AND d.session_key=$2 AND d.refreshed_at >= $3 ORDER BY s.scope",
    )
    .bind(&session.user.username)
    .bind(db::secret_key(&session.token))
    .bind(membership::cutoff(options, state.clock.unix()))
    .fetch_all(&state.db)
    .await?;
    let device = rows.first().map(|row| row.try_get("id")).transpose()?;
    let mut scopes = Vec::new();
    for row in rows {
        if let Some(scope) = row.try_get::<Option<String>, _>("scope")?
            && api::allowed(gate::Place::open(&state.db, &session.user, &scope).await)?.is_some()
        {
            scopes.push(scope);
        }
    }
    Ok(MeshSettings { device, scopes })
}

pub(super) async fn change(
    state: &AppState,
    session: &Session,
    change: &MeshSetting,
    options: &MeshOptions,
) -> Result<(), ApiError> {
    let db = &state.db;
    let user = &session.user;
    let place = gate::Place::open(db, user, &change.scope).await?;
    let mut tx = db::begin_write(db).await?;
    if let Some(server) = place.server() {
        db::lock_server(&mut tx, server).await?;
    }
    db::accounts::hold_count(&mut tx, "mesh_downlink", &user.username).await?;
    gate::site_in(&mut tx, change.enabled).await?;
    place.check_in(&mut tx, &user.username, false).await?;
    let cutoff = membership::cutoff(options, state.clock.unix());
    let pairing: i64 = sqlx::query_scalar(
        "SELECT s.id FROM mesh_scopes s JOIN mesh_devices d ON d.id=s.device
         WHERE d.id=$1 AND d.username=$2 AND d.session_key=$3 AND s.scope=$4 AND d.refreshed_at >= $5",
    ).bind(change.device).bind(&user.username).bind(db::secret_key(&session.token))
        .bind(place.scope.name()).bind(cutoff)
        .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    if !change.enabled {
        sqlx::query("DELETE FROM mesh_radio_choices WHERE pairing_id=$1")
            .bind(pairing)
            .execute(&mut *tx)
            .await?;
    } else {
        let (channel, dm) = match place.to {
            SendTo::Channel(id) => {
                let others: i64 = sqlx::query_scalar(
                    "SELECT COUNT(DISTINCT q.channel_id) FROM mesh_radio_choices q
                     JOIN mesh_scopes s ON s.id=q.pairing_id JOIN mesh_devices d ON s.device=d.id
                     WHERE d.username=$1 AND q.channel_id<>$2 AND d.refreshed_at >= $3",
                )
                .bind(&user.username)
                .bind(id)
                .bind(cutoff)
                .fetch_one(&mut *tx)
                .await?;
                if others >= CHANNELS {
                    return Err(ApiError::invalid(
                        "Choose up to three mesh downlink channels",
                        "scope",
                    ));
                }
                (Some(id), None)
            }
            SendTo::Dm(id) => (None, Some(id)),
            SendTo::Thread(_) => return Err(not_found()),
        };
        // New choices start at the current message boundary. Repeating an
        // existing choice must neither resend nor skip any pending text.
        sqlx::query(
            "INSERT INTO mesh_radio_choices(pairing_id,channel_id,dm_id,after_message)
             VALUES($1,$2,$3,(SELECT COALESCE(MAX(id),0) FROM messages))
             ON CONFLICT(pairing_id) DO NOTHING",
        )
        .bind(pairing)
        .bind(channel)
        .bind(dm)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// Keep only a short-lived random receiver binding, no addresses or coordinates.
// Never backfill text from before the first accepted packet or an expired window.
// A broker contact applies only to the pairing that allowed MQTT on this packet.
pub(super) async fn heard(
    state: &AppState,
    device: i64,
    message: i64,
    now: i64,
    receiver: Gateway,
) -> Result<(), ApiError> {
    let until = now - now.rem_euclid(60) + HEARD_SECS;
    sqlx::query(
        "UPDATE mesh_radio_choices SET heard_until=$1, receiver=$5,
            after_message=CASE WHEN heard_until <= $2 OR receiver IS NULL OR receiver<>$5 THEN $3 ELSE after_message END
         WHERE pairing_id IN (SELECT id FROM mesh_scopes WHERE device=$4)
           AND (CAST($6 AS BIGINT)=1 OR pairing_id=(SELECT pairing_id FROM mesh_frames WHERE message_id=$3))
           AND after_message < $3 AND (heard_until < $1 OR receiver IS NULL OR receiver<>$5)",
    )
    .bind(until)
    .bind(now)
    .bind(message)
    .bind(device)
    .bind(receiver.0.as_slice())
    .bind(i64::from(receiver == *LOCAL))
    .execute(&state.db)
    .await?;
    Ok(())
}
