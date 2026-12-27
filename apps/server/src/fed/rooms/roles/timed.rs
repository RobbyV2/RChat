//! Timeouts are a rules-6 register in milliseconds. Keep the hosted second
//! boundary exact and check the winning value before projecting it.
use super::*;
use crate::api::timeouts::{self, MemberTimeout};
use rchat_perms::registry::value;
use snapshot::View;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Terms {
    to: String,
    until: i64,
    reason: Option<String>,
}

impl Terms {
    fn check(&self, at_ms: i64) -> Result<(), ApiError> {
        if self.until != 0
            && (self.until <= at_ms
                || self.until > at_ms.saturating_add(timeouts::TIMEOUT_MAX * 1000)
                || self.until % 1000 != 0)
            || self.until == 0 && self.reason.is_some()
            || self.reason.as_deref().is_some_and(|v| v.contains('\0'))
            || timeouts::clean_reason(self.reason.clone())? != self.reason
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn effective(&self, actor: &str, view: &View) -> Result<(), ApiError> {
        let m = view.members.get(&self.to).ok_or_else(invalid)?;
        if m["m"] != "join"
            || (self.until == 0 && !m["timeoutUntil"].is_null())
            || (self.until != 0
                && (m["timeoutUntil"] != self.until
                    || m["timeoutBy"] != actor
                    || m["timeoutReason"].as_str() != self.reason.as_deref()))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Both identities must be on the home device chain. Doors with independent
/// signing clocks need late-content projection before they can participate.
async fn authority(
    tx: &mut AnyConnection,
    room: &Room,
    actor: &str,
    target: &str,
    now: i64,
) -> Result<(String, String), ApiError> {
    if actor == target || target == room.owner {
        return Err(not_found());
    }
    let (by,name):(String,String) = sqlx::query_as(
        "SELECT a.member,t.member FROM fed_room_identities a
         JOIN fed_room_identities t ON t.room=a.room AND t.ik=$3 AND t.joined=1
         JOIN members m ON m.server=$5 AND m.username=t.member AND m.gate=0 AND m.is_admin=0
         WHERE a.room=$1 AND a.ik=$2 AND a.joined=1 AND a.door=$4 AND t.door=$4
           AND (t.uid IS NULL OR EXISTS(SELECT 1 FROM users u WHERE u.uid=t.uid AND u.username=t.member))"
    ).bind(&room.id).bind(actor).bind(target).bind(&room.home).bind(&room.server)
    .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    member(tx, &room.server, &by, now).await?;
    if actor == room.owner && !room.local_home() {
        return Ok((by, name));
    }
    let me = hier::Actor {
        rank: access::ranks::rank_in(tx, &room.server, &by).await?,
        bits: access::plain_member_perms_in(tx, &room.server, &by).await? as Mask,
    };
    let them = hier::Actor {
        rank: access::ranks::rank_in(tx, &room.server, &name).await?,
        bits: access::plain_member_perms_in(tx, &room.server, &name).await? as Mask,
    };
    let guard = access::ranks::guard_in(&mut *tx, &room.server).await?;
    if !hier::may_moderate(&me, &them, value("TimeoutMembers"), guard) {
        return Err(not_found());
    }
    Ok((by, name))
}

/// The hosted timeout API runs the usual grant and hierarchy checks, then
/// calls this before its member lock and its normal row and audit writes.
pub(crate) async fn timeout(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
    target: &str,
    set: Option<(i64, Option<&str>)>,
) -> Result<(), ApiError> {
    let Some((room, ik)) = edits::acting(state, tx, server, user).await? else {
        return Ok(());
    };
    check(tx, &room).await?;
    let to: String = sqlx::query_scalar(
        "SELECT ik FROM fed_room_identities WHERE room=$1 AND member=$2 AND joined=1
           AND uid IS NOT NULL AND door=$3",
    )
    .bind(&room.id)
    .bind(target)
    .bind(&room.home)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(fixed)?;
    let now = state.clock.unix();
    authority(tx, &room, &ik, &to, now).await?;
    let (until, reason) = set.unwrap_or((0, None));
    let terms = Terms {
        to,
        until: until.checked_mul(1000).ok_or_else(invalid)?,
        reason: reason.map(str::to_owned),
    };
    terms.check(now * 1000)?;
    let mut body = json!({"to":terms.to,"until":terms.until});
    if let Some(reason) = &terms.reason {
        body["reason"] = json!(reason);
    }
    sign(state, tx, &room, &ik, "timeout", body, None, now * 1000).await?;
    let view = View::checked(tx, &room, Some(&terms.to)).await?;
    terms.effective(&ik, &view)?;
    if view.snapshot != Snapshot::hosted(tx, &room).await? {
        return Err(unsupported());
    }
    Ok(())
}

pub(super) async fn project(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    now: i64,
) -> Result<(String, Option<MemberTimeout>), ApiError> {
    let terms: Terms = serde_json::from_value(event.value["c"].clone()).map_err(|_| invalid())?;
    terms.check(event.ts())?;
    let ik = event.field("a");
    let (by, name) = authority(tx, room, ik, &terms.to, now).await?;
    append(tx, room, event, false, None).await?;
    let view = View::checked(tx, room, Some(&terms.to)).await?;
    terms.effective(ik, &view)?;
    if view.snapshot != Snapshot::hosted(tx, room).await? {
        return Err(invalid());
    }
    let until = terms.until / 1000;
    let actor = audit::Actor::recorded(&by, false);
    let action = if until == 0 {
        Action::MemberUntimeout
    } else {
        Action::MemberTimeout
    };
    if until == 0 {
        sqlx::query("DELETE FROM member_timeouts WHERE server=$1 AND username=$2")
            .bind(&room.server)
            .bind(&name)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("INSERT INTO member_timeouts(server,username,until,reason,set_by,created_at)
                     VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(server,username) DO UPDATE SET
                     until=excluded.until,reason=excluded.reason,set_by=excluded.set_by,created_at=excluded.created_at")
            .bind(&room.server).bind(&name).bind(until).bind(&terms.reason).bind(&by)
            .bind(event.ts()/1000).execute(&mut *tx).await?;
    }
    audit::record(
        tx,
        Entry::new(&room.server, &actor, action)
            .target(audit::Target::user(&name))
            .details(
                Details::new()
                    .set("until", until)
                    .set_some("reason", terms.reason.clone()),
            ),
    )
    .await?;
    Ok((
        name,
        (until > now).then_some(MemberTimeout {
            until,
            remaining: until.saturating_sub(now),
            reason: terms.reason,
        }),
    ))
}
