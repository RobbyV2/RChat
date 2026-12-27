//! Membership changes use the server lock from the hosted access check through
//! commit. Each door signs only for its own active accounts. An owner can
//! invite a key but the account, device and issuer must also confirm the join.
use super::*;
use crate::{api::bans::BanOptions, automations::members::Left, ws::WsEvent};
use rchat_perms::hier;
use sqlx::Connection;

mod enroll;
mod evidence;
mod moderation;
#[cfg(test)]
mod tests;

pub(crate) use enroll::join;
pub(super) use enroll::retire;
pub(super) use evidence::{Seat, entry};
pub(crate) use moderation::host;
use moderation::{Action as Removal, Departure};

/// The regular hosted handlers already have a grant and own all audit, job
/// and notification work. Recheck its authority against the locked projection.
#[derive(Clone, Copy)]
pub(crate) enum Change<'a> {
    Leave,
    Kick,
    Ban(&'a BanOptions),
    HostBan(&'a BanOptions, &'a str),
    Unban,
}

pub(crate) enum Managed<'a> {
    Join(&'a secrets::Sealer),
    Leave,
}

/// Managed changes may run for many servers or accounts in the same
/// transaction. A refused admission must undo its hosted writes and any
/// signed events before the caller continues with the next membership.
pub(crate) async fn managed<T>(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    name: &str,
    action: Option<Managed<'_>>,
    apply: impl AsyncFnOnce(&mut AnyConnection) -> Result<Option<T>, ApiError>,
) -> Result<Option<T>, ApiError> {
    let Some(action) = action else {
        return apply(tx).await;
    };
    let mut savepoint = tx.begin().await?;
    let result = async {
        // Admission checks a leave against the old membership and a join
        // against the newly inserted one. A no-op must sign neither.
        let departure = if matches!(action, Managed::Leave) {
            Some(
                Box::pin(change(
                    state,
                    &mut savepoint,
                    server,
                    Some(name),
                    name,
                    Change::Leave,
                ))
                .await?,
            )
        } else {
            None
        };
        let Some(value) = Box::pin(apply(&mut savepoint)).await? else {
            return Ok(None);
        };
        if let Some(pending) = departure {
            pending.finish(&mut savepoint).await?;
        } else if let Managed::Join(sealer) = action {
            Box::pin(join(state, &mut savepoint, server, name, sealer)).await?;
        }
        Ok(Some(value))
    }
    .await;
    if matches!(result, Ok(Some(_))) {
        savepoint.commit().await?;
    } else {
        savepoint.rollback().await?;
    }
    result
}

/// Account creation also runs in the offline admin CLI, without a room
/// signer. Queue the exact room and account in the signup transaction.
/// A partner's projection can only gain members through its home.
pub(crate) async fn defer_initial(
    tx: &mut AnyConnection,
    server: &str,
    name: &str,
    now: i64,
) -> sqlx::Result<bool> {
    let Some((room, home, host)) = sqlx::query_as::<_, (String, String, String)>(links!(
        "SELECT room,home,host FROM links WHERE server=$1
         AND (state IN ('offered','joining','live') OR home=host) LIMIT 1"
    ))
    .bind(server)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    if home != host {
        sqlx::query(
            "INSERT INTO profile_jobs(uid,kind,server,keep_current,created_at,total)
             SELECT uid,'join',$2,1,$3,1 FROM users WHERE username=$1 AND uid IS NOT NULL",
        )
        .bind(name)
        .bind(room)
        .bind(now)
        .execute(tx)
        .await?;
    }
    Ok(true)
}

/// A new sharing of a reused server name must not inherit an old join.
pub(crate) async fn initial_server(
    tx: &mut AnyConnection,
    room: &str,
) -> sqlx::Result<Option<String>> {
    let Some(server) =
        sqlx::query_scalar::<_, String>("SELECT server FROM fed_rooms WHERE room=$1")
            .bind(room)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(None);
    };
    db::lock_server(tx, &server).await?;
    sqlx::query_scalar(links!(
        "SELECT server FROM links WHERE room=$1 AND server=$2 AND home<>host
         AND state IN ('offered','joining','live') LIMIT 1"
    ))
    .bind(room)
    .bind(server)
    .fetch_optional(tx)
    .await
}

pub(super) async fn locked(tx: &mut AnyConnection, server: &str) -> Result<Option<Room>, ApiError> {
    db::lock_server(tx, server).await?;
    let row = sqlx::query(links!(
        "SELECT r.room,r.home,r.original,r.owner_ik,l.host,l.state FROM fed_rooms r
         JOIN links l ON r.room=l.room WHERE r.server=$1
         AND (l.state IN ('offered','joining','live') OR l.home=l.host)
         ORDER BY r.created_at DESC,l.host LIMIT 1"
    ))
    .bind(server)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(None) };
    if !matches!(
        row.try_get::<String, _>(5)?.as_str(),
        "offered" | "joining" | "live"
    ) {
        return Err(unavailable("This copy is read-only."));
    }
    let room = Room {
        server: server.into(),
        id: row.try_get(0)?,
        home: row.try_get(1)?,
        original: row.try_get(2)?,
        owner: row.try_get(3)?,
        peer: row.try_get(4)?,
    };
    sharing::supported(tx, server).await?;
    Ok(Some(room))
}

async fn active(tx: &mut AnyConnection, server: &str) -> Result<Option<Room>, ApiError> {
    let room = locked(tx, server).await?;
    if let Some(room) = &room {
        roles::check(tx, room).await?;
    }
    Ok(room)
}

/// The requested event is last even when the signer had to insert a mark.
/// Read it back inside the transaction to check its actual admitted effect.
async fn signed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    kind: &'static str,
    body: Value,
) -> Result<Event, ApiError> {
    sign(
        state,
        tx,
        room,
        ik,
        kind,
        body,
        None,
        state.clock.unix() * 1000,
    )
    .await?;
    let wire = sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 AND author=$2 AND layer='a'
         ORDER BY position DESC LIMIT 1",
    )
    .bind(&room.id)
    .bind(ik)
    .fetch_one(tx)
    .await?;
    let event = Event::parse(wire)?;
    if event.field("t") != kind || event.field("a") != ik {
        return Err(invalid());
    }
    Ok(event)
}

/// Successful admission is only half the transaction. Check that the hosted
/// operation actually removed the same member and every affected grant.
#[must_use]
pub(crate) struct Pending(Option<(Room, Departure)>);

impl Pending {
    pub(crate) async fn finish(self, tx: &mut AnyConnection) -> Result<(), ApiError> {
        if let Some((room, departure)) = self.0 {
            departure.finish(tx, &room).await?;
        }
        Ok(())
    }
}

pub(crate) async fn change(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    actor: Option<&str>,
    target: &str,
    change: Change<'_>,
) -> Result<Pending, ApiError> {
    let Some(room) = active(tx, server).await? else {
        return Ok(Pending(None));
    };
    let actor = actor.ok_or_else(not_found)?;
    let action = Removal::local(change)?;
    // ServersService treats a 404 as a completed Leave. Keep that job
    // pending until the door's signed event has reached the home, so an
    // immediate rejoin cannot reuse the old admission tag. An account that
    // never got as far as a room grant only has a relay seat to end.
    if room.local_home() && matches!(change, Change::Leave) && actor == target {
        let remote = sqlx::query(
            "SELECT i.ik FROM fed_people p
             LEFT JOIN fed_room_identities i ON i.room=$1 AND i.member=p.name
             WHERE p.name=$2 AND p.gone_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM users WHERE username=p.name)",
        )
        .bind(&room.id)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = remote {
            if row.try_get::<Option<String>, _>(0)?.is_some() {
                return Err(unavailable(
                    "Waiting for the signed departure from the member's instance.",
                ));
            }
            return Ok(Pending(None));
        }
    }
    let author = Seat::named(tx, &room, actor).await?;
    if !author.local || author.door != here(state)? || !author.joined {
        return Err(not_found());
    }
    if room.local_home() {
        local_account(tx, &room, actor).await?;
    } else if !matches!(change, Change::Leave) || actor != target {
        return Err(not_found());
    }
    // The existing member may still leave after new remote joins are
    // disabled. The signer checks the uid and suspension and we require
    // the same active relay admission below before committing the leave.
    let subject = Seat::named(tx, &room, target).await?;
    let departure =
        Departure::authorize(tx, &room, author, subject, action, state.clock.unix()).await?;
    let body = departure.body(tx, &room).await?;
    let event = signed(
        state,
        tx,
        &room,
        &departure.author.ik,
        departure.action.kind(),
        body,
    )
    .await?;
    Removal::incoming(&event)?;
    departure.verify(tx, &room, &event).await?;
    if !room.local_home() {
        // A leave through the ordinary server route also ends relay access.
        let ended = sqlx::query(
            "UPDATE fed_joined SET state='left',reason=NULL,updated_at=$4
            WHERE username=$1 AND host=$2 AND server=$3 AND state='active'",
        )
        .bind(actor)
        .bind(&room.home)
        .bind(&room.original)
        .bind(state.clock.unix())
        .execute(&mut *tx)
        .await?;
        if ended.rows_affected() != 1 {
            return Err(not_found());
        }
        sqlx::query("DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3")
            .bind(actor)
            .bind(&room.home)
            .bind(&room.original)
            .execute(&mut *tx)
            .await?;
    }
    Ok(Pending(Some((room, departure))))
}

/// Called by the remote membership route before it clears this generation.
/// Pending proposals and already stopped copies have no live signer.
pub(crate) async fn leave_copy(
    state: &AppState,
    tx: &mut AnyConnection,
    home: &str,
    original: &str,
    username: &str,
) -> Result<(), ApiError> {
    let server: Option<String> = sqlx::query_scalar(
        "SELECT r.server FROM fed_rooms r JOIN fed_room_identities i ON i.room=r.room
         JOIN fed_joined j ON j.username=i.member AND j.host=r.home AND j.server=r.original
         WHERE r.home=$1 AND r.host=$1 AND r.original=$2 AND i.member=$3 AND i.joined=1
           AND i.uid IS NOT NULL AND j.state='active' AND r.state IN ('joining','live')",
    )
    .bind(home)
    .bind(original)
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(server) = server {
        let pending = change(state, tx, &server, Some(username), username, Change::Leave).await?;
        api::servers::end_membership(tx, &server, username, Left::Leave, state.clock.unix())
            .await?;
        pending.finish(tx).await?;
    }
    Ok(())
}

pub(super) fn handles(room: &Room, event: &Event) -> bool {
    event.field("L") == "a"
        && match event.field("t") {
            "add" | "join" => event.body("host") == room.home,
            "leave" | "kick" | "ban" | "unban" | "host_ban" => true,
            _ => false,
        }
}

pub(super) enum Effect {
    None,
    Joined(String, String),
    Ended(String, String, &'static str, bool, Option<String>),
}

impl Effect {
    pub(super) async fn notify(self, state: &AppState) {
        match self {
            Self::None => {}
            Self::Joined(server, user) => {
                if let Err(e) = api::servers::announce_join(state, &server, None, &user, None).await
                {
                    tracing::warn!(%e, "could not announce a shared server membership");
                }
            }
            Self::Ended(server, username, kind, present, relay) => {
                if let Some(home) = relay {
                    crate::fed::servers::stream::membership_changed(state, &home, &username);
                }
                for (channel, users) in state.hub.rooms_in(&server, None) {
                    if users.contains(&username) {
                        state.hub.evict_voice(&username, channel);
                    }
                }
                let event = match kind {
                    "leave" => WsEvent::MemberLeft { server, username },
                    "ban" if !present => WsEvent::ServerBanned { server, username },
                    _ => WsEvent::MemberKicked {
                        server,
                        username,
                        banned: kind == "ban",
                    },
                };
                state.hub.broadcast(event);
            }
        }
    }
}

/// The transport, exact device sequence, signature and rules-6 admission
/// have already been checked by project::receive. Never trust the courier to
/// describe the actor, target, permission, account or the resulting state.
pub(super) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
) -> Result<Effect, ApiError> {
    if !handles(room, event) || event.record.is_none() {
        return Err(invalid());
    }
    let author = Seat::key(tx, room, event.field("a")).await?;
    if author.dk != event.field("dev")
        || author.door == here(state)?
        || (room.local_home() && author.door != room.peer)
    {
        return Err(not_found());
    }
    match event.field("t") {
        "add" => enroll::grant(state, tx, room, &author, event).await,
        "join" => enroll::confirm(state, tx, room, &author, event).await,
        "host_ban" => moderation::host_event(state, tx, room, &author, event).await,
        _ => moderation::receive(state, tx, room, author, event).await,
    }
}
