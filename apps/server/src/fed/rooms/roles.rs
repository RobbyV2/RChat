//! A room's single genesis owner signs role edits and assignments. Only
//! verified home identities may receive roles. Hosted grants and the
//! effective ACL must agree before and after each transaction.
use super::*;
use rchat_p2p_native::core::acl::{js, room::AclRoom, rules::everyone_bits};
use rchat_p2p_proto::event2::SEAL;
use rchat_perms::{
    Mask, hier, masks,
    rules::{P2P_V6, from_wire, to_wire},
};
use std::collections::{BTreeMap, BTreeSet};

mod apply;
#[cfg(test)]
mod barriers;
mod edits;
mod moderation;
mod snapshot;
#[cfg(test)]
mod tests;
mod timed;

pub(super) use apply::{handles, receive};
pub(super) use edits::acting;
pub(crate) use edits::begin;
pub(super) use moderation::{allow_redaction, redaction};
use snapshot::Snapshot;
pub(crate) use timed::timeout;

// Leave room for roster, channels and later joins within engine::MAX_ACL.
// Admission still applies the room's own event and device limits.
const MAX_ROLES: usize = 16;
const MAX_ASSIGNMENTS: usize = 32;

/// A stored replica restores only ACL events. Its content high water mark
/// would therefore be too low for a revoke, kick, ban or leave. Read the
/// full durable device chain under the same room lock as the signature.
pub(super) async fn seen(tx: &mut AnyConnection, room: &Room, ik: &str) -> Result<Value, ApiError> {
    let (dev, seq): (String, i64) = sqlx::query_as(
        "SELECT i.dk,MAX(l.seq) FROM fed_room_identities i
         JOIN fed_room_log l ON l.room=i.room AND l.author=i.ik AND l.dev=i.dk
         WHERE i.room=$1 AND i.ik=$2 AND i.joined=1 GROUP BY i.dk",
    )
    .bind(&room.id)
    .bind(ik)
    .fetch_optional(tx)
    .await?
    .ok_or_else(invalid)?;
    Ok(json!({(dev):seq}))
}

/// Read under the same server lock used to start sharing. An outstanding
/// offer already carries the signed roles. A stopped copy stays read-only,
/// while the home can edit again once its last active link has ended.
pub(crate) async fn frozen(tx: &mut AnyConnection, server: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query(links!(
        "SELECT 1 FROM links WHERE server=$1
         AND (state IN ('offered','joining','live') OR home=host) LIMIT 1"
    ))
    .bind(server)
    .fetch_optional(tx)
    .await?
    .is_some())
}

/// Hosted editing and checkpoint creation must serialize on the server row.
/// Callers hold that lock from before their first write through commit.
pub(crate) async fn require_mutable(tx: &mut AnyConnection, server: &str) -> Result<(), ApiError> {
    if frozen(tx, server).await? {
        return Err(fixed());
    }
    Ok(())
}

fn fixed() -> ApiError {
    unavailable("This permission change is unavailable on a shared server or read-only copy.")
}

/// The server and room locks are held by the caller for the entire operation.
/// Call after the initial joins and before the owner signs the checkpoint.
pub(super) async fn seed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    at_ms: i64,
) -> Result<(), ApiError> {
    if !room.local_home() {
        return Err(invalid());
    }
    let hosted = Snapshot::hosted(tx, room).await?;
    hosted.independent(state, tx, room).await?;
    for role in hosted.roles.values() {
        sign(
            state,
            tx,
            room,
            &room.owner,
            "role_create",
            json!(role),
            None,
            at_ms,
        )
        .await?;
        // sign may have emitted a mark before the requested event. Its
        // final event is always the creation, whose id names this role.
        let id: String = sqlx::query_scalar(
            "SELECT event FROM fed_room_log WHERE room=$1 AND layer='a' AND author=$2
             ORDER BY position DESC LIMIT 1",
        )
        .bind(&room.id)
        .bind(&room.owner)
        .fetch_one(&mut *tx)
        .await?;
        for (_, ik) in hosted.held.iter().filter(|(pos, _)| *pos == role.pos) {
            sign(
                state,
                tx,
                room,
                &room.owner,
                "assign",
                json!({"to":ik,"role":id}),
                None,
                at_ms,
            )
            .await?;
        }
    }
    hosted.matches(tx, room).await
}

/// Run once on the new, private copy after appending the verified checkpoint
/// to the log, before provisioning local identities. Abort the transaction on
/// any disagreement. Never apply a peer's role table or hosted integer ids.
pub(super) async fn install(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
) -> Result<(), ApiError> {
    if room.local_home() || !Snapshot::hosted(tx, room).await?.roles.is_empty() {
        return Err(invalid());
    }
    let expected = Snapshot::evaluated(tx, room).await?;
    if expected.roles.is_empty() {
        return Ok(());
    }
    if expected.roles.len() as i64 > state.limits.server_roles_max {
        return Err(unsupported());
    }
    // The SQLite writer pool has one connection. Use the caller's transaction
    // even if the settings cache is cold.
    let rows = sqlx::query(sqlx::AssertSqlSafe(api::controls::ROWS_SQL.as_str()))
        .fetch_all(&mut *tx)
        .await?;
    let settings = Settings::read_rows(&rows);
    for role in expected.roles.values() {
        settings.check_profanity(api::ProfanityTarget::RoleNames, &role.name)?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO roles(server,name,color,perms,position) VALUES($1,$2,$3,$4,$5) RETURNING id",
        )
        .bind(&room.server)
        .bind(&role.name)
        .bind(format!("#{:06x}", role.color))
        .bind(role.hosted_bits()? as i64)
        .bind(role.pos)
        .fetch_one(&mut *tx)
        .await?;
        for (_, ik) in expected.held.iter().filter(|(pos, _)| *pos == role.pos) {
            let inserted = sqlx::query(
                "INSERT INTO user_roles(server,username,role_id)
                 SELECT $1,i.member,$2 FROM fed_room_identities i
                 JOIN members m ON m.server=$1 AND m.username=i.member AND m.gate=0 AND m.is_admin=0
                 WHERE i.room=$3 AND i.ik=$4 AND i.door=$5 AND i.joined=1 AND i.uid IS NULL",
            )
            .bind(&room.server)
            .bind(id)
            .bind(&room.id)
            .bind(ik)
            .bind(&room.home)
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() != 1 {
                return Err(invalid());
            }
        }
    }
    sqlx::query(
        "UPDATE servers SET roles_order_confirmed=1,roles_version=roles_version+1 WHERE name=$1",
    )
    .bind(&room.server)
    .execute(&mut *tx)
    .await?;
    if Snapshot::hosted(tx, room).await? != expected {
        return Err(invalid());
    }
    Ok(())
}

/// Refuse drift in either direction, including deletion of the last role.
/// This supplements the existing feature and membership gates.
pub(super) async fn check(tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
    Snapshot::hosted(tx, room).await?.matches(tx, room).await?;
    overwrites::check(tx, room).await
}

/// Finish a local redact in the same transaction as the original signed
/// event. Planning the next content event also handles a required ACL mark
/// at the device's sequence window. Roll back both events on any refusal.
pub(super) async fn seal(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    at_ms: i64,
) -> Result<(), ApiError> {
    let keys = keys(state, tx, room, ik).await?;
    let replica = replica(tx, &room.id, Some(&keys.dk.id())).await?;
    let mut events = work(move || replica.sign(keys, SEAL, json!({}), at_ms)).await?;
    let proof = events.pop().ok_or_else(invalid)?;
    for mark in events {
        if mark.field("t") != "mark" {
            return Err(invalid());
        }
        append(tx, room, &mark, true, None).await?;
    }
    redaction(tx, room, &proof).await?;
    append(tx, room, &proof, true, None).await
}
