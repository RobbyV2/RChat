//! A server profile is the evaluated room profile of one signed membership.
//! Account defaults stay on their own instance. Only a member's door can
//! supply a value, while a moderator can clear fields or change the lock.
use super::*;
use admission::{Seat, entry};
use api::{
    access::{
        ProfileRight,
        grants::{ManageProfiles, Moderated},
        switches::{On, Switches},
    },
    profiles::{LOCKED_FOR_GOOD, ProfileField},
};
use db::members::profiles::{self as hosted, Stored};
use rchat_perms::{Mask, hier, registry::value};
use rchat_settings::features::ServerProfiles;

mod checkpoint;
mod local;
#[cfg(test)]
mod tests;
mod wire;

pub(super) use checkpoint::{install, seed};
pub(crate) use local::{edit, reset, unlock};
use wire::Reset;

pub(super) fn validate(event: &Event) -> Result<(), ApiError> {
    wire::validate(event)
}

async fn stored(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    at: i64,
) -> Result<Stored, ApiError> {
    // Reading through the normal opener alone would turn unreadable records
    // into an absent description. Never overwrite or export such a record.
    if sqlx::query(
        "SELECT 1 FROM member_profiles WHERE server=$1 AND username=$2
                    AND (bio_sealed IS NOT NULL OR avatar_image IS NOT NULL)",
    )
    .bind(&room.server)
    .bind(name)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(unavailable(
            "Sealed descriptions and uploaded profile pictures cannot be shared.",
        ));
    }
    let mut current = hosted::stored_on(db::ring(&state.db), tx, &room.server, name).await?;
    current.locked_until = current.locked(at);
    Ok(current)
}

/// A full register is sent even on a one-field patch. Check *all* fields
/// before signing, including any that became hidden since the last patch.
async fn visible(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    next: &Stored,
    settings: &Settings,
) -> Result<(), ApiError> {
    let mode: String = sqlx::query_scalar("SELECT profiles_mode FROM servers WHERE name=$1")
        .bind(&room.server)
        .fetch_one(&mut *tx)
        .await?;
    if !settings.server_profiles
        || (mode != "all" && mode != "no_names" && *next != Stored::default())
        || next.look.name.is_some() && (mode != "all" || !settings.display_names)
    {
        return Err(unavailable(
            "Hidden server profile fields cannot be shared.",
        ));
    }
    if let Some(nick) = &next.look.name {
        if nick.trim() != nick
            || api::names::name_keys(nick).iter().any(String::is_empty)
            || nick.chars().any(api::names::hidden_char)
            || api::names::passes_for_staff(nick)
            || api::names::passes_for_another(&mut *tx, nick, name).await?
        {
            return Err(ApiError::invalid("Invalid server display name", "name"));
        }
        settings.check_profanity(api::ProfanityTarget::Usernames, nick)?;
    }
    if let Some(text) = &next.bio {
        if text.contains('\0') {
            return Err(invalid());
        }
        settings.check_profanity(api::ProfanityTarget::Bios, text)?;
    }
    Ok(())
}

async fn write(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    next: &Stored,
    settings: &Settings,
    at: i64,
) -> Result<(), ApiError> {
    let switches = Switches::site(settings);
    let profiles = switches.part::<ServerProfiles>().ok_or_else(not_found)?;
    hosted::write_on(
        &db::ring(&state.db),
        tx,
        &room.server,
        name,
        &profiles,
        next,
        at,
    )
    .await
}

async fn authority(
    tx: &mut AnyConnection,
    room: &Room,
    by: &Seat,
    target: &Seat,
) -> Result<(), ApiError> {
    if by.door != room.home || by.ik == target.ik || target.ik == room.owner {
        return Err(not_found());
    }
    // The home owner has a signed owner seat, never a hosted administrator
    // flag on a partner's copy.
    if by.ik == room.owner && !room.local_home() {
        return Ok(());
    }
    let me = hier::Actor {
        rank: access::ranks::rank_in(tx, &room.server, &by.name).await?,
        bits: access::plain_member_perms_in(tx, &room.server, &by.name).await? as Mask,
    };
    let them = hier::Actor {
        rank: access::ranks::rank_in(tx, &room.server, &target.name).await?,
        bits: access::plain_member_perms_in(tx, &room.server, &target.name).await? as Mask,
    };
    let guard = access::ranks::guard_in(&mut *tx, &room.server).await?;
    if !hier::may_moderate(&me, &them, value("ManageProfiles"), guard) {
        return Err(not_found());
    }
    Ok(())
}

struct Target {
    seat: Seat,
    row: Value,
    before: Stored,
}

impl Target {
    async fn open(
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
        seat: Seat,
        at: i64,
    ) -> Result<Self, ApiError> {
        if !seat.joined || !seat.present(tx, room).await? {
            return Err(not_found());
        }
        let row = entry(tx, room, &seat, None).await?;
        let before = stored(state, tx, room, &seat.name, at).await?;
        if before != wire::effective(&row, at)? {
            return Err(unavailable(
                "The stored profile does not match this room's signed membership.",
            ));
        }
        Ok(Self { seat, row, before })
    }

    fn changeable(&self, at: i64) -> Result<Stored, ApiError> {
        let bits = self.row["perms"].as_u64().ok_or_else(invalid)?;
        if bits & u64::from(rchat_p2p_native::core::acl::rules::CHANGE_PROFILE) == 0 {
            return Err(not_found());
        }
        hosted::unlocked(&self.before, at)
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
        by: &Seat,
        event: &Event,
        settings: &Settings,
        at: i64,
        reason: Option<String>,
    ) -> Result<(Stored, Option<bool>), ApiError> {
        validate(event)?;
        let row = entry(tx, room, &self.seat, Some(event)).await?;
        let next = wire::effective(&row, at)?;
        let actor = audit::Actor::recorded(&by.name, false);
        let target = audit::Target::user(&self.seat.name);
        let before = &self.before;
        let audit = if event.field("t") == "profile" {
            if event.field("a") != self.seat.ik || row["profile"] != event.value["c"] {
                return Err(invalid());
            }
            (before.look.name != next.look.name).then(|| {
                Entry::new(&room.server, &actor, Action::MemberProfileName)
                    .target(target)
                    .details(
                        Details::new()
                            .set("old", before.look.name.clone())
                            .set("new", next.look.name.clone()),
                    )
            })
        } else {
            let reset = Reset::read(&event.value["c"])?;
            if reset.to != self.seat.ik || row["reset"]["last"] != event.id {
                return Err(invalid());
            }
            let mut expected = reset
                .fields
                .iter()
                .copied()
                .fold(before.clone(), Stored::without);
            if let Some(until) = reset.until {
                expected.locked_until = (until > at).then_some(until);
            }
            if next != expected {
                return Err(invalid());
            }
            if reset.until == Some(0) {
                before.locked(at).map(|until| {
                    Entry::new(&room.server, &actor, Action::MemberProfileUnlock)
                        .target(target)
                        .details(Details::new().change("lock_until", until, None::<i64>))
                })
            } else {
                let old = before
                    .look
                    .name
                    .clone()
                    .filter(|_| reset.fields.contains(&ProfileField::Name));
                let mut details = Details::new()
                    .set("fields", json!(reset.fields))
                    .set("old_name", old);
                if reset.until.is_some() {
                    details = details.set("lock_until", next.locked_until);
                }
                Some(
                    Entry::new(&room.server, &actor, Action::MemberProfileReset)
                        .target(target)
                        .details(details.set("reason", reason)),
                )
            }
        };
        if let Some(log) = audit {
            audit::record(tx, log).await?;
        }
        let notify = (before != &next)
            .then_some(before.bio != next.bio || before.banner_color != next.banner_color);
        if notify.is_some() {
            write(state, tx, room, &self.seat.name, &next, settings, at).await?;
        }
        Ok((next, notify))
    }
}

pub(super) struct Applied {
    server: String,
    name: String,
    notify: Option<bool>,
}

impl Applied {
    pub(super) async fn notify(self, state: &AppState) {
        if let Some(bio) = self.notify
            && let Ok(event) =
                api::profiles::profile_event(&state.db, &self.server, &self.name, bio).await
        {
            state.hub.broadcast(event);
        }
    }
}

pub(super) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
) -> Result<Applied, ApiError> {
    validate(event)?;
    let at = state.clock.unix();
    let by = Seat::key(tx, room, event.field("a")).await?;
    if by.local || by.dk != event.field("dev") {
        return Err(not_found());
    }
    by.live(tx, room, at).await?;
    let target = if event.field("t") == "profile" {
        let target = Target::open(state, tx, room, by.clone(), at).await?;
        target.changeable(at)?;
        let incoming = wire::decode(&event.value["c"])?;
        visible(tx, room, &by.name, &incoming, settings).await?;
        target
    } else {
        let seat = Seat::key(tx, room, event.body("to")).await?;
        authority(tx, room, &by, &seat).await?;
        Target::open(state, tx, room, seat, at).await?
    };
    append(tx, room, event, false, None).await?;
    let (_, notify) = target
        .apply(state, tx, room, &by, event, settings, at, None)
        .await?;
    Ok(Applied {
        server: room.server.clone(),
        name: target.seat.name,
        notify,
    })
}
