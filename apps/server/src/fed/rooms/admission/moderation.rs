use super::*;
use crate::api::{audit, bans, timeouts};
use rchat_perms::{Mask, registry::value};

mod hosts;
pub(crate) use hosts::host;
pub(super) use hosts::host_event;

pub(super) enum Action {
    Leave,
    Kick,
    Ban {
        until: Option<i64>,
        reason: Option<String>,
        host: Option<String>,
    },
    Unban,
}

impl Action {
    pub fn local(change: Change<'_>) -> Result<Self, ApiError> {
        Ok(match change {
            Change::Leave => Self::Leave,
            Change::Kick => Self::Kick,
            Change::Ban(options) | Change::HostBan(options, _) if options.purge_hours == 0 => {
                Self::Ban {
                    until: options.expires_at,
                    reason: options.reason.clone(),
                    host: match change {
                        Change::HostBan(_, host) => Some(host.into()),
                        _ => None,
                    },
                }
            }
            Change::Ban(_) | Change::HostBan(_, _) => {
                return Err(unavailable(
                    "A shared server cannot purge message history with a ban.",
                ));
            }
            Change::Unban => Self::Unban,
        })
    }

    pub fn incoming(event: &Event) -> Result<Self, ApiError> {
        Ok(match event.field("t") {
            "leave" => Self::Leave,
            "kick" => Self::Kick,
            "ban" => {
                let c = &event.value["c"];
                let until = c
                    .get("until")
                    .map(|v| {
                        let ms = v.as_i64().ok_or_else(invalid)?;
                        if ms % 1000 != 0
                            || ms <= event.ts()
                            || ms > event.ts().saturating_add(bans::BAN_MAX * 1000)
                        {
                            return Err(invalid());
                        }
                        Ok(ms / 1000)
                    })
                    .transpose()?;
                let reason = c
                    .get("reason")
                    .map(|r| r.as_str().map(str::to_owned).ok_or_else(invalid))
                    .transpose()?;
                if reason.as_deref().is_some_and(|s| s.contains('\0'))
                    || timeouts::clean_reason(reason.clone())? != reason
                {
                    return Err(invalid());
                }
                let host = c
                    .get("host")
                    .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
                    .transpose()?;
                Self::Ban {
                    until,
                    reason,
                    host,
                }
            }
            "unban" => Self::Unban,
            _ => return Err(invalid()),
        })
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Leave => "leave",
            Self::Kick => "kick",
            Self::Ban { .. } => "ban",
            Self::Unban => "unban",
        }
    }
}

async fn rank(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
) -> Result<hier::Actor<'static>, ApiError> {
    Ok(hier::Actor {
        rank: access::ranks::rank_in(tx, &room.server, name).await?,
        bits: access::plain_member_perms_in(tx, &room.server, name).await? as Mask,
    })
}

async fn moderator(
    tx: &mut AnyConnection,
    room: &Room,
    author: &Seat,
    need: Mask,
    now: i64,
) -> Result<hier::Actor<'static>, ApiError> {
    if author.door != room.home {
        return Err(not_found());
    }
    author.live(tx, room, now).await?;
    // A held copy deliberately has no administrator in members. Resolve its
    // owner from the verified genesis, never from a hosted staff capability.
    if author.ik == room.owner && !room.local_home() {
        return Ok(hier::Actor {
            rank: hier::Rank::of(hier::Tier::Owner),
            bits: need,
        });
    }
    let actor = rank(tx, room, &author.name).await?;
    let tier = if author.ik == room.owner {
        hier::Tier::Owner
    } else {
        hier::Tier::Role
    };
    if actor.rank.tier != tier || actor.bits & need != need {
        return Err(not_found());
    }
    Ok(actor)
}

async fn lifts(
    tx: &mut AnyConnection,
    room: &Room,
    actor: &hier::Actor<'_>,
    by: &str,
) -> Result<(), ApiError> {
    let owner = Seat::key(tx, room, &room.owner).await?;
    let banner = if by == owner.name {
        hier::Rank::of(hier::Tier::Owner)
    } else {
        access::ranks::rank_in(tx, &room.server, by).await?
    };
    if !hier::may_unban(&actor.rank, &banner) {
        return Err(not_found());
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Ban {
    by: String,
    until: Option<i64>,
    reason: Option<String>,
}

impl Ban {
    async fn read(
        tx: &mut AnyConnection,
        room: &Room,
        name: &str,
    ) -> Result<Option<Self>, ApiError> {
        let row = sqlx::query(
            "SELECT banned_by,expires_at,reason FROM server_bans WHERE server=$1 AND username=$2",
        )
        .bind(&room.server)
        .bind(name)
        .fetch_optional(tx)
        .await?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(Self {
            by: row.try_get::<Option<String>, _>(0)?.ok_or_else(invalid)?,
            until: row.try_get(1)?,
            reason: row.try_get(2)?,
        }))
    }

    fn matches(&self, row: &Value) -> bool {
        self.until.and_then(|end| end.checked_mul(1000)) == row["banUntil"].as_i64()
            && self.reason.as_deref() == row["banReason"].as_str()
    }
}

pub(super) struct Departure {
    pub author: Seat,
    subject: Seat,
    pub action: Action,
    present: bool,
}

impl Departure {
    pub async fn authorize(
        tx: &mut AnyConnection,
        room: &Room,
        author: Seat,
        subject: Seat,
        action: Action,
        now: i64,
    ) -> Result<Self, ApiError> {
        if subject.ik == room.owner {
            return Err(unavailable(
                "The owner must stop sharing before leaving this server.",
            ));
        }
        let row = entry(tx, room, &subject, None).await?;
        let present = subject.present(tx, room).await?;
        let prior = Ban::read(tx, room, &subject.name).await?;
        // A generation-bound relay notice can arrive before its signed
        // counterpart. It may already have revoked access at the local door.
        let detached = subject.local && !room.local_home() && !subject.joined && !present;
        if subject.joined != present
            || (row["m"] == "join" && !present && !detached)
            || (present && row["m"] != "join")
        {
            return Err(invalid());
        }
        // Validate the original enrollment at either end of a custody
        // link. A late removal must never consume a replacement seat.
        if subject.joined && subject.door != room.home && (room.local_home() || subject.local) {
            bindings::current(
                tx,
                room,
                subject.account()?,
                &subject.door,
                &subject.ik,
                &subject.dk,
            )
            .await?;
        }
        if let Action::Ban {
            host: Some(host),
            until,
            ..
        } = &action
            && (host != &subject.door
                || host == &room.home
                || until.is_some()
                || sqlx::query(
                    "SELECT 1 FROM server_fed_hosts WHERE server=$1 AND list='ban' AND host=$2",
                )
                .bind(&room.server)
                .bind(host)
                .fetch_optional(&mut *tx)
                .await?
                .is_none())
        {
            return Err(invalid());
        }
        if matches!(action, Action::Leave) {
            if author.ik != subject.ik || !present || prior.is_some() {
                return Err(not_found());
            }
        } else {
            if author.ik == subject.ik {
                return Err(not_found());
            }
            let need = if matches!(action, Action::Kick) {
                value("Kick")
            } else {
                value("BanMembers")
            };
            let actor = moderator(tx, room, &author, need, now).await?;
            if matches!(action, Action::Unban) {
                if row["m"] != "ban" {
                    return Err(invalid());
                }
                let banner = row["banner"].as_str().ok_or_else(invalid)?;
                match prior {
                    Some(old) if old.by == banner && old.matches(&row) => {}
                    // Catch-up can reach the signed unban after the local
                    // expiry sweep removed its corresponding timed row.
                    None if !author.local
                        && row["banUntil"]
                            .as_i64()
                            .is_some_and(|end| end <= now.saturating_mul(1000)) => {}
                    _ => return Err(invalid()),
                }
                lifts(tx, room, &actor, banner).await?;
            } else {
                if prior.is_some_and(|b| b.until.is_none_or(|end| end > now)) {
                    return Err(unavailable(
                        "Lift the existing shared ban before replacing it.",
                    ));
                }
                if row["m"] != "join"
                    && !(matches!(action, Action::Ban { .. }) && row["m"] == "leave")
                {
                    return Err(not_found());
                }
                let target = rank(tx, room, &subject.name).await?;
                let guard = access::ranks::guard_in(&mut *tx, &room.server).await?;
                if actor.rank.tier != hier::Tier::Owner
                    && !hier::may_moderate(&actor, &target, need, guard)
                {
                    return Err(not_found());
                }
            }
        }
        Ok(Self {
            author,
            subject,
            action,
            present,
        })
    }

    pub async fn body(&self, tx: &mut AnyConnection, room: &Room) -> Result<Value, ApiError> {
        let target = &self.subject;
        let mut body = if matches!(self.action, Action::Leave) {
            json!({})
        } else {
            json!({"to":target.ik})
        };
        if !matches!(self.action, Action::Unban) {
            body["seen"] = if target.joined {
                roles::seen(tx, room, &target.ik).await?
            } else {
                let seq: i64 = sqlx::query_scalar(
                    "SELECT seq FROM fed_room_log
                    WHERE room=$1 AND author=$2 AND dev=$3 ORDER BY seq DESC LIMIT 1",
                )
                .bind(&room.id)
                .bind(&target.ik)
                .bind(&target.dk)
                .fetch_optional(tx)
                .await?
                .ok_or_else(invalid)?;
                json!({(target.dk.clone()):seq})
            };
        }
        if let Action::Ban {
            until,
            reason,
            host,
        } = &self.action
        {
            if let Some(end) = until {
                body["until"] = json!(end.checked_mul(1000).ok_or_else(invalid)?);
            }
            if let Some(reason) = reason {
                body["reason"] = json!(reason);
            }
            if let Some(host) = host {
                body["host"] = json!(host);
            }
        }
        Ok(body)
    }

    fn expected(&self) -> Option<Ban> {
        if let Action::Ban { until, reason, .. } = &self.action {
            Some(Ban {
                by: self.author.name.clone(),
                until: *until,
                reason: reason.clone(),
            })
        } else {
            None
        }
    }

    pub async fn verify(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        event: &Event,
    ) -> Result<(), ApiError> {
        let row = entry(tx, room, &self.subject, Some(event)).await?;
        let expected = self.expected();
        if row["m"] != if expected.is_some() { "ban" } else { "leave" }
            || row["roles"] != json!([])
            || (!matches!(self.action, Action::Unban)
                && (row["rem"] != event.id
                    || row["by"] != self.author.ik
                    || row["remT"] != self.action.kind()))
            || expected.is_some_and(|ban| !ban.matches(&row))
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub async fn finish(self, tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
        if self.subject.present(tx, room).await?
            || Ban::read(tx, room, &self.subject.name).await? != self.expected()
        {
            return Err(invalid());
        }
        let retired = sqlx::query(
            "UPDATE fed_room_identities SET joined=0,secrets=NULL
             WHERE room=$1 AND ik=$2 AND member=$3 AND dk=$4 AND joined=$5",
        )
        .bind(&room.id)
        .bind(&self.subject.ik)
        .bind(&self.subject.name)
        .bind(&self.subject.dk)
        .bind(i64::from(self.subject.joined))
        .execute(&mut *tx)
        .await?;
        if retired.rows_affected() != 1 {
            return Err(invalid());
        }
        if !matches!(self.action, Action::Unban) {
            super::super::overwrites::depart(tx, room, &self.subject.name).await?;
        }
        roles::check(tx, room).await
    }
}

pub(super) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    author: Seat,
    event: &Event,
) -> Result<Effect, ApiError> {
    let action = Action::incoming(event)?;
    let subject = match action {
        Action::Leave => author.clone(),
        _ => Seat::key(tx, room, event.body("to")).await?,
    };
    let departure =
        Departure::authorize(tx, room, author, subject, action, state.clock.unix()).await?;
    // Reject extensions that imply unsupported effects (including wipes),
    // a different target or a watermark not backed by this device's log.
    let expected = departure.body(tx, room).await?;
    if !reconcile::matches_removal(tx, room, event, expected).await? {
        return Err(invalid());
    }
    append(tx, room, event, false, None).await?;
    departure.verify(tx, room, event).await?;
    let name = &departure.subject.name;
    let by = &departure.author.name;
    let at = event.ts() / 1000;
    let how = match &departure.action {
        Action::Leave => Some(Left::Leave),
        Action::Kick => Some(Left::Kick(by)),
        Action::Ban {
            until,
            reason,
            host,
        } => {
            sqlx::query(
                "INSERT INTO server_bans(server,username,banned_by,created_at,expires_at,reason)
                VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(server,username) DO UPDATE SET
                banned_by=excluded.banned_by,created_at=excluded.created_at,
                expires_at=excluded.expires_at,reason=excluded.reason",
            )
            .bind(&room.server)
            .bind(name)
            .bind(by)
            .bind(at)
            .bind(*until)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM server_fed_bans WHERE server=$1 AND username=$2")
                .bind(&room.server)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            if let Some(host) = host {
                sqlx::query("INSERT INTO server_fed_bans(server,username,host) VALUES($1,$2,$3)")
                    .bind(&room.server)
                    .bind(name)
                    .bind(host)
                    .execute(&mut *tx)
                    .await?;
            }
            Some(Left::Ban(by))
        }
        Action::Unban => {
            sqlx::query("DELETE FROM server_bans WHERE server=$1 AND username=$2")
                .bind(&room.server)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            None
        }
    };
    let effect = if let Some(how) = how {
        let ended = api::servers::end_membership(tx, &room.server, name, how, at).await?;
        if ended.is_some() != departure.present {
            return Err(invalid());
        }
        let relay = if departure.subject.local && departure.subject.joined && !room.local_home() {
            let status = if matches!(departure.action, Action::Ban { .. }) {
                "banned"
            } else {
                "removed"
            };
            // The generation-bound notice can arrive before or after this
            // event. Never mint another proposal while waiting for it.
            sqlx::query(
                "UPDATE fed_joined SET state=$4,reason=$4,updated_at=$5
                WHERE username=$1 AND host=$2 AND server=$3 AND state='active'",
            )
            .bind(name)
            .bind(&room.home)
            .bind(&room.original)
            .bind(status)
            .bind(state.clock.unix())
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3",
            )
            .bind(name)
            .bind(&room.home)
            .bind(&room.original)
            .execute(&mut *tx)
            .await?;
            Some(room.home.clone())
        } else {
            None
        };
        Effect::Ended(
            room.server.clone(),
            name.clone(),
            departure.action.kind(),
            departure.present,
            relay,
        )
    } else {
        Effect::None
    };
    let actor = audit::Actor::recorded(by, false);
    let action = match &departure.action {
        Action::Kick => Some(audit::Action::MemberKick),
        Action::Ban { .. } => Some(audit::Action::MemberBan),
        Action::Unban => Some(audit::Action::MemberUnban),
        Action::Leave => None,
    };
    if let Some(action) = action {
        let mut details = Details::new().set("was_member", departure.present);
        if let Some(ban) = departure.expected() {
            details = details
                .set("expires_at", ban.until)
                .set("reason", ban.reason);
        }
        audit::record(
            tx,
            Entry::new(&room.server, &actor, action)
                .target(audit::Target::user(name))
                .details(details),
        )
        .await?;
    }
    departure.finish(tx, room).await?;
    Ok(effect)
}
