//! Initial sharing contains at most one current profile and one live lock
//! for each home membership. A partner supplies its own members after join.
use super::*;
use std::collections::BTreeMap;

pub(in crate::fed::rooms) async fn seed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    at_ms: i64,
) -> Result<(), ApiError> {
    if !room.local_home() {
        return Err(invalid());
    }
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT username FROM member_profiles WHERE server=$1 ORDER BY username",
    )
    .bind(&room.server)
    .fetch_all(&mut *tx)
    .await?;
    if names.is_empty() {
        return Ok(());
    }
    let at = state.clock.unix();
    let settings = api::site_admins::settings_on(tx).await?;
    for name in names {
        let next = stored(state, tx, room, &name, at).await?;
        if next == Stored::default() {
            continue;
        }
        let by = Seat::named(tx, room, &name).await.map_err(|e| {
            if e.status() == StatusCode::NOT_FOUND {
                unavailable(
                    "Only an enrolled member's own instance can share their server profile.",
                )
            } else {
                e
            }
        })?;
        if !by.local || by.door != room.home {
            return Err(unsupported());
        }
        by.live(tx, room, at).await?;
        let row = entry(tx, room, &by, None).await?;
        visible(tx, room, &name, &next, &settings).await?;
        let body = wire::profile(&row, &next)?;
        local::publish(state, tx, room, &by.ik, "profile", body, at_ms).await?;
        if let Some(until) = next.locked_until {
            if by.ik == room.owner {
                return Err(unavailable(
                    "The shared server owner cannot have a locked profile.",
                ));
            }
            // Fields cleared by the original reset are already absent. No
            // previous value or private audit reason enters the checkpoint.
            let body = Reset::new(&by.ik, &[], Some(until)).body();
            local::publish(state, tx, room, &room.owner, "profile_reset", body, at_ms).await?;
        }
        let row = entry(tx, room, &by, None).await?;
        if wire::effective(&row, at)? != next {
            return Err(unsupported());
        }
    }
    Ok(())
}

#[derive(Default)]
struct Initial {
    profile: Option<Event>,
    lock: Option<Event>,
}

pub(in crate::fed::rooms) async fn install(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    settings: &Settings,
) -> Result<(), ApiError> {
    if room.local_home() {
        return Err(invalid());
    }
    let image = replica(tx, &room.id, None).await?;
    let initial = work(move || {
        let mut initial = BTreeMap::<String, Initial>::new();
        for (_, wire, _) in image.acl {
            let event = Event::parse(wire)?;
            let slot = match event.field("t") {
                "profile" => {
                    &mut initial
                        .entry(event.field("a").to_owned())
                        .or_default()
                        .profile
                }
                "profile_reset" => {
                    &mut initial.entry(event.body("to").to_owned()).or_default().lock
                }
                _ => continue,
            };
            validate(&event)?;
            if slot.replace(event).is_some() {
                return Err(invalid());
            }
        }
        Ok(initial)
    })
    .await?;
    let at = state.clock.unix();
    for (ik, item) in initial {
        let seat = Seat::key(tx, room, &ik).await?;
        let event = item.profile.ok_or_else(invalid)?;
        if seat.door != room.home || seat.local || seat.dk != event.field("dev") {
            return Err(invalid());
        }
        seat.live(tx, room, at).await?;
        let row = entry(tx, room, &seat, Some(&event)).await?;
        if row["profile"] != event.value["c"] {
            return Err(invalid());
        }
        let mut expected = wire::decode(&event.value["c"])?;
        if let Some(lock) = item.lock {
            let reset = Reset::read(&lock.value["c"])?;
            let owner = Seat::key(tx, room, &room.owner).await?;
            if lock.field("a") != room.owner
                || lock.field("dev") != owner.dk
                || ik == room.owner
                || !reset.fields.is_empty()
                || row["reset"]["last"] != lock.id
            {
                return Err(invalid());
            }
            let until = reset.until.filter(|until| *until > 0).ok_or_else(invalid)?;
            expected.locked_until = (until > at).then_some(until);
        }
        let next = wire::effective(&row, at)?;
        if expected != next || stored(state, tx, room, &seat.name, at).await? != Stored::default() {
            return Err(invalid());
        }
        visible(tx, room, &seat.name, &next, settings).await?;
        write(state, tx, room, &seat.name, &next, settings, at).await?;
    }
    Ok(())
}
