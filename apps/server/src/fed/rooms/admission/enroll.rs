use super::*;
use crate::identity::{
    BINDING_AUD, BINDING_SKEW_SECS, BINDING_TTL_SECS, BindingClaims, peer_binding,
};
use rchat_crypto::hash::sha256;
use rchat_p2p_proto::canonical::canonical_bytes;

/// Free the unique name for a new pair of keys only after a real signed
/// removal. Keep the old identity, device chain, assignments and delivery
/// routing intact. An empty host is not a valid local or remote account.
pub(in crate::fed::rooms) async fn retire(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
) -> Result<(), ApiError> {
    retire_at(tx, room, name, db::now()).await
}

async fn retire_at(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    now: i64,
) -> Result<(), ApiError> {
    let old = sqlx::query(
        "SELECT ik,joined,uid,CASE WHEN secrets IS NULL THEN 1 ELSE 0 END
         FROM fed_room_identities WHERE room=$1 AND member=$2",
    )
    .bind(&room.id)
    .bind(name)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(old) = old else { return Ok(()) };
    let ik: String = old.try_get(0)?;
    if ik == room.owner
        || old.try_get::<i64, _>(1)? != 0
        || old.try_get::<i64, _>(3)? != 1
        || db::members::banned(&mut *tx, &room.server, name, now).await?
    {
        return Err(not_found());
    }
    let local = old.try_get::<Option<i64>, _>(2)?.is_some();
    let replica = replica(tx, &room.id, None).await?;
    let key = ik.clone();
    let departed = work(move || {
        let mut acl = replica.restore()?;
        let row = &acl.fresh_summary()["members"][&key];
        // A local proposal can be abandoned before an owner even invites it.
        if local
            && row.is_null()
            && !acl.r.acl.ix.add_ev.contains_key(key.as_str())
            && !acl.r.acl.ix.by_author.contains_key(key.as_str())
        {
            return Ok(true);
        }
        Ok(row["rem"].is_string()
            && (row["m"] == "leave"
                || (row["m"] == "ban"
                    && row["banUntil"]
                        .as_i64()
                        .is_some_and(|end| end <= now.saturating_mul(1000)))))
    })
    .await?;
    if !departed {
        return Err(unavailable(
            "Waiting for a confirmed departure from the shared server.",
        ));
    }
    let result = sqlx::query(
        "UPDATE fed_room_identities SET member=$4 WHERE room=$1 AND member=$2
         AND ik=$3 AND joined=0 AND secrets IS NULL",
    )
    .bind(&room.id)
    .bind(name)
    .bind(&ik)
    .bind(format!("{ik}@"))
    .execute(tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok(())
}

fn issue(state: &AppState, room: &Room, seat: &Seat) -> Result<String, ApiError> {
    if !seat.local || seat.door != room.home || here(state)? != seat.door {
        return Err(not_found());
    }
    let now = state.clock.unix();
    Ok(state.instance.keys.sign(&BindingClaims {
        iss: format!("https://{}", seat.door),
        sub: format!("{}@{}", seat.name, seat.door),
        aud: BINDING_AUD.into(),
        ik: seat.ik.clone(),
        iat: now,
        exp: now + BINDING_TTL_SECS,
        head: None,
    })?)
}

async fn verify(
    state: &AppState,
    tx: &mut AnyConnection,
    seat: &Seat,
    event: &Event,
) -> Result<(), ApiError> {
    let token = event.value["badge"].as_str().ok_or_else(invalid)?;
    if event.body("binding") != b64u(&sha256(token.as_bytes())) {
        return Err(invalid());
    }
    let claims: BindingClaims = if seat.local {
        state.instance.keys.signed(token)
    } else {
        let raw: String = sqlx::query_scalar("SELECT record FROM fed_hosts WHERE host=$1")
            .bind(&seat.door)
            .fetch_optional(tx)
            .await?
            .ok_or_else(|| unavailable("Waiting for the member's instance key."))?;
        let issuer = peers::Record::decode(&seat.door, &raw)?;
        let mut keys = issuer.keys();
        keys.retain(|kid, _| issuer.current(kid));
        peer_binding(token, &keys)
    }
    .ok_or_else(invalid)?;
    let now = state.clock.unix();
    if claims.aud != BINDING_AUD
        || claims.iss != format!("https://{}", seat.door)
        || claims.sub != format!("{}@{}", seat.account()?, seat.door)
        || claims.ik != seat.ik
        || claims.head.is_some()
        || claims.iat.abs_diff(event.ts() / 1000) > BINDING_SKEW_SECS
        || claims.iat > now.saturating_add(BINDING_SKEW_SECS as i64)
        || claims.exp.checked_sub(claims.iat) != Some(BINDING_TTL_SECS)
        || claims.exp.saturating_add(BINDING_TTL_SECS) <= now
    {
        return Err(invalid());
    }
    Ok(())
}

/// A hybrid badge by itself is larger than WireV2's 4096-byte ACL content
/// limit. Sign its digest and carry the exact token alongside the wire, as
/// with the detached door proof. Both checks precede projection.
async fn bound_join(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    seat: &Seat,
) -> Result<Event, ApiError> {
    let badge = issue(state, room, seat)?;
    let body = json!({"host":room.home,"binding":b64u(&sha256(badge.as_bytes()))});
    let keys = keys(state, tx, room, &seat.ik).await?;
    let replica = replica(tx, &room.id, Some(&seat.dk)).await?;
    if replica.chain.is_some() || keys.dk.id() != seat.dk {
        return Err(invalid());
    }
    let now = state.clock.unix() * 1000;
    let mut events = work(move || replica.sign(keys, "join", body, now)).await?;
    let mut event = events.pop().ok_or_else(invalid)?;
    if !events.is_empty() || event.field("t") != "join" || event.seq() != 0 {
        return Err(invalid());
    }
    event.value["badge"] = json!(badge);
    event.wire = canonical_bytes(&event.value).ok_or_else(invalid)?;
    if event.wire.len() > engine::MAX_WIRE {
        return Err(invalid());
    }
    verify(state, tx, seat, &event).await?;
    append(tx, room, &event, true, None).await?;
    Ok(event)
}

async fn capacity(state: &AppState, tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
    let (members, events): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM fed_room_identities WHERE room=$1 AND member NOT LIKE '%@'),
                (SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a')",
    )
    .bind(&room.id)
    .fetch_one(tx)
    .await?;
    if members >= sharing::member_limit(state) as i64
        || events + 2 > sharing::acl_limit(state) as i64
    {
        return Err(unavailable("This room has reached its sharing limit."));
    }
    Ok(())
}

async fn eligible(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    now: i64,
) -> Result<(), ApiError> {
    if db::members::banned(&mut *tx, &room.server, name, now).await?
        || sqlx::query(
            "SELECT 1 FROM server_fed_hosts WHERE server=$1 AND list='ban' AND host=$2
            UNION ALL SELECT 1 FROM member_timeouts WHERE server=$1 AND username=$3 AND until>$4
            UNION ALL SELECT 1 FROM user_roles WHERE server=$1 AND username=$3",
        )
        .bind(&room.server)
        .bind(&room.home)
        .bind(name)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(not_found());
    }
    // The ordinary expiry sweep may not have run yet. Otherwise an
    // already expired row would survive a new seat and block its leave.
    db::members::lift_expired_ban(tx, &room.server, name, now, r#"{"expired":true}"#).await?;
    Ok(())
}

async fn invited(
    tx: &mut AnyConnection,
    room: &Room,
    seat: &Seat,
    event: &Event,
) -> Result<(), ApiError> {
    let row = entry(tx, room, seat, Some(event)).await?;
    if row["m"] != "invite"
        || row["adds"] != json!([event.id])
        || row["inviters"] != json!([room.owner])
    {
        return Err(invalid());
    }
    Ok(())
}

async fn activate(
    tx: &mut AnyConnection,
    room: &Room,
    seat: &Seat,
    event: &Event,
) -> Result<(), ApiError> {
    let row = entry(tx, room, seat, Some(event)).await?;
    if row["m"] != "join"
        || row["joinId"] != event.id
        || row["binding"] != event.body("binding")
        || row["roles"] != json!([])
        || row["via"] != room.owner
    {
        return Err(invalid());
    }
    let result = sqlx::query(
        "UPDATE fed_room_identities SET joined=1 WHERE room=$1 AND ik=$2 AND dk=$3 AND member=$4
         AND door=$5 AND joined=0",
    )
    .bind(&room.id)
    .bind(&seat.ik)
    .bind(&seat.dk)
    .bind(&seat.name)
    .bind(&room.home)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    if !seat.local {
        sharing::project_member(tx, room, &seat.name, event.ts() / 1000).await?;
    }
    if !seat.present(tx, room).await? {
        return Err(invalid());
    }
    roles::check(tx, room).await
}

/// The hosted JoinPass, onboarding, caps and guards ran on this transaction.
/// The new hosted row must be a plain, fully admitted local account.
pub(crate) async fn join(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    username: &str,
    sealer: &secrets::Sealer,
) -> Result<(), ApiError> {
    let Some(room) = locked(tx, server).await? else {
        return Ok(());
    };
    if !room.local_home() || here(state)? != room.home {
        return Err(not_found());
    }
    local_account(tx, &room, username).await?;
    let now = state.clock.unix();
    eligible(tx, &room, username, now).await?;
    // The new hosted membership already exists. Retire the old signed
    // identity first, so its historical channel rules cannot accidentally
    // be resolved against the new row during the projection check.
    retire_at(tx, &room, username, now).await?;
    roles::check(tx, &room).await?;
    let owner = Seat::key(tx, &room, &room.owner).await?;
    owner.live(tx, &room, now).await?;
    capacity(state, tx, &room).await?;
    let keys = Keys::new()?;
    let ik = keys.ik.id();
    let dk = keys.dk.id();
    identity(
        tx,
        &room,
        username,
        &room.home,
        &ik,
        &dk,
        Some(keys.seal(&room.id, sealer)?),
        false,
    )
    .await?;
    drop(keys);
    let seat = Seat::key(tx, &room, &ik).await?;
    if !seat.present(tx, &room).await? {
        return Err(invalid());
    }
    let grant = signed(
        state,
        tx,
        &room,
        &room.owner,
        "add",
        json!({"to":ik,"dk":dk,"account":username,"host":room.home}),
    )
    .await?;
    invited(tx, &room, &seat, &grant).await?;
    let event = bound_join(state, tx, &room, &seat).await?;
    activate(tx, &room, &seat, &event).await
}

pub(super) async fn grant(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    author: &Seat,
    event: &Event,
) -> Result<Effect, ApiError> {
    let user = event.body("account");
    let ik = event.body("to");
    let dk = event.body("dk");
    if room.local_home()
        || author.ik != room.owner
        || author.door != room.home
        || !account(user)
        || event.value["c"] != json!({"account":user,"to":ik,"dk":dk,"host":room.home})
    {
        return Err(invalid());
    }
    let now = state.clock.unix();
    author.live(tx, room, now).await?;
    let name = sharing::remote_person(tx, room, user, now).await?;
    eligible(tx, room, &name, now).await?;
    retire_at(tx, room, &name, now).await?;
    capacity(state, tx, room).await?;
    identity(tx, room, &name, &room.home, ik, dk, None, false).await?;
    let seat = Seat::key(tx, room, ik).await?;
    if seat.present(tx, room).await? {
        return Err(invalid());
    }
    append(tx, room, event, false, None).await?;
    invited(tx, room, &seat, event).await?;
    roles::check(tx, room).await?;
    Ok(Effect::None)
}

pub(super) async fn confirm(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    seat: &Seat,
    event: &Event,
) -> Result<Effect, ApiError> {
    let idb = &event.value["c"]["idb"];
    if room.local_home()
        || seat.door != room.home
        || seat.joined
        || seat.local
        || seat.present(tx, room).await?
        || idb["ik"] != seat.ik
        || !idb["dcert"].is_string()
        || event.value["c"]
            != json!({"host":room.home,"binding":event.body("binding"),
            "idb":{"ik":seat.ik,"dcert":idb["dcert"]}})
    {
        return Err(invalid());
    }
    eligible(tx, room, &seat.name, state.clock.unix()).await?;
    if !api::servers::server_has_room(tx, &state.limits, &room.server).await? {
        return Err(unavailable("This server is full."));
    }
    verify(state, tx, seat, event).await?;
    append(tx, room, event, false, None).await?;
    activate(tx, room, seat, event).await?;
    Ok(Effect::Joined(room.server.clone(), seat.name.clone()))
}
