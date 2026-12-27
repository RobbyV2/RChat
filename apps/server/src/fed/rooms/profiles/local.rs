//! Hosted API writes. A shared edit and its audit record commit with the
//! signed log. The hosted fallback rechecks sharing under the server lock.
use super::*;

async fn actor(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    user: &User,
) -> Result<Seat, ApiError> {
    if user.principal.grant().is_some() {
        return Err(not_found());
    }
    let by = Seat::named(tx, room, &user.username).await?;
    if !by.local || by.door != here(state)? {
        return Err(not_found());
    }
    sqlx::query(
        "SELECT 1 FROM fed_room_identities WHERE room=$1 AND ik=$2 AND uid=$3
                 AND joined=1 AND secrets IS NOT NULL",
    )
    .bind(&room.id)
    .bind(&by.ik)
    .bind(user.uid)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    local_account(tx, room, &by.name).await?;
    by.live(tx, room, state.clock.unix()).await?;
    roles::check(tx, room).await?;
    Ok(by)
}

pub(super) async fn publish(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    kind: &'static str,
    body: Value,
    at_ms: i64,
) -> Result<Event, ApiError> {
    Box::pin(sign(state, tx, room, ik, kind, body, None, at_ms)).await?;
    // Include any intervening marks in the room limit. Holding the server
    // lock means the last event belongs to this write.
    let (wire, count): (Vec<u8>, i64) = sqlx::query_as(
        "SELECT wire,(SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a')
         FROM fed_room_log WHERE room=$1 AND author=$2 AND layer='a' ORDER BY position DESC LIMIT 1"
    ).bind(&room.id).bind(ik).fetch_one(tx).await?;
    if count > sharing::acl_limit(state) as i64 {
        return Err(unavailable("This room has reached its access event limit."));
    }
    let event = Event::parse(wire)?;
    if event.field("t") != kind || event.field("a") != ik {
        return Err(invalid());
    }
    validate(&event)?;
    Ok(event)
}

pub(crate) async fn edit(
    state: &AppState,
    user: &User,
    right: &ProfileRight,
    profiles: &On<'_, ServerProfiles>,
    change: impl FnOnce(Stored) -> Stored,
) -> Result<(Stored, Option<bool>), ApiError> {
    let server = right.server();
    if !settings::shared(&state.db, server).await? {
        return hosted::edit(&state.db, right, profiles, &state.clock, change).await;
    }
    let mut tx = db::begin_write(&state.db).await?;
    let room = admission::locked(&mut tx, server)
        .await?
        .ok_or_else(not_found)?;
    if user.username != right.username() {
        return Err(not_found());
    }
    let by = actor(state, &mut tx, &room, user).await?;
    let at = state.clock.unix();
    let target = Target::open(state, &mut tx, &room, by.clone(), at).await?;
    let mut next = change(target.changeable(at)?);
    next.locked_until = None;
    if target.before == next {
        return Ok((next, None));
    }
    let settings = api::site_admins::settings_on(&mut tx).await?;
    visible(&mut tx, &room, &by.name, &next, &settings).await?;
    let body = wire::profile(&target.row, &next)?;
    if target.row["profile"] == body {
        // A reset can mask fields without changing the member's register.
        // Re-choosing that exact value after unlocking would otherwise be
        // refused by the ACL as a duplicate. First sign the visible baseline.
        let current = wire::profile(&target.row, &target.before)?;
        publish(state, &mut tx, &room, &by.ik, "profile", current, at * 1000).await?;
    }
    let event = publish(state, &mut tx, &room, &by.ik, "profile", body, at * 1000).await?;
    let applied = target
        .apply(state, &mut tx, &room, &by, &event, &settings, at, None)
        .await?;
    if applied.0 != next {
        return Err(invalid());
    }
    tx.commit().await?;
    Ok(applied)
}

pub(crate) async fn reset(
    state: &AppState,
    right: &Moderated<'_, ManageProfiles>,
    profiles: &On<'_, ServerProfiles>,
    fields: &[ProfileField],
    lock_secs: Option<i64>,
    reason: Option<String>,
    at: i64,
) -> Result<Option<bool>, ApiError> {
    if !settings::shared(&state.db, right.server()).await? {
        return hosted::reset(&state.db, right, profiles, fields, lock_secs, reason, at).await;
    }
    moderate(state, right, fields, lock_secs, reason).await
}

pub(crate) async fn unlock(
    state: &AppState,
    right: &Moderated<'_, ManageProfiles>,
    profiles: &On<'_, ServerProfiles>,
    at: i64,
) -> Result<bool, ApiError> {
    if !settings::shared(&state.db, right.server()).await? {
        return hosted::unlock(&state.db, right, profiles, at).await;
    }
    Ok(moderate(state, right, &[], Some(0), None).await?.is_some())
}

async fn moderate(
    state: &AppState,
    right: &Moderated<'_, ManageProfiles>,
    fields: &[ProfileField],
    lock_secs: Option<i64>,
    reason: Option<String>,
) -> Result<Option<bool>, ApiError> {
    let user = right.access().viewer().ok_or_else(not_found)?;
    if right.actor().named() != Some(user.username.as_str()) {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    let room = admission::locked(&mut tx, right.server())
        .await?
        .ok_or_else(not_found)?;
    let by = actor(state, &mut tx, &room, user).await?;
    let seat = Seat::named(&mut tx, &room, right.target()).await?;
    authority(&mut tx, &room, &by, &seat).await?;
    let at = state.clock.unix();
    let target = Target::open(state, &mut tx, &room, seat, at).await?;
    let until = match lock_secs {
        Some(0) if target.before.locked(at).is_none() => return Ok(None),
        Some(0) => Some(0),
        Some(-1) => Some(LOCKED_FOR_GOOD),
        Some(secs) if api::profiles::LOCK_SECS.contains(&secs) => Some(at + secs),
        Some(_) => return Err(invalid()),
        None => None,
    };
    let body = Reset::new(&target.seat.ik, fields, until).body();
    let event = publish(
        state,
        &mut tx,
        &room,
        &by.ik,
        "profile_reset",
        body,
        at * 1000,
    )
    .await?;
    let settings = api::site_admins::settings_on(&mut tx).await?;
    let (_, notify) = target
        .apply(state, &mut tx, &room, &by, &event, &settings, at, reason)
        .await?;
    tx.commit().await?;
    Ok(notify)
}
