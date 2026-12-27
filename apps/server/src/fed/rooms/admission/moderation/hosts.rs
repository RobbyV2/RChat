//! The room treats host_ban as a register. Its authority has to be
//! established in the event's causal past as well as in the hosted gate.
use super::*;
use rchat_p2p_native::core::acl::{facts, rules};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Terms {
    host: String,
    on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl Terms {
    async fn authorize(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        author: &Seat,
        now: i64,
    ) -> Result<bool, ApiError> {
        if self.host == room.home
            || peers::origin(&self.host).is_none_or(|p| p.authority() != self.host)
            || self.reason.as_deref().is_some_and(|s| s.contains('\0'))
            || timeouts::clean_reason(self.reason.clone())? != self.reason
        {
            return Err(invalid());
        }
        let actor = moderator(tx, room, author, value("BanMembers"), now).await?;
        let by: Option<Option<String>> = sqlx::query_scalar(
            "SELECT set_by FROM server_fed_hosts WHERE server=$1 AND list='ban' AND host=$2",
        )
        .bind(&room.server)
        .bind(&self.host)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(name) = &by {
            lifts(tx, room, &actor, name.as_deref().ok_or_else(invalid)?).await?;
        }
        Ok(self.on != by.is_some())
    }

    async fn effective(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        event: &Event,
    ) -> Result<(), ApiError> {
        let replica = replica(tx, &room.id, None).await?;
        let host = self.host.clone();
        let id = event.id.clone();
        work(move || {
            let acl = replica.restore()?;
            let ix = &acl.r.acl.ix;
            let eval = acl.r.acl.evaluation(&acl.r.store);
            let checked = eval.borrow();
            let mut live = Vec::new();
            for (i, e) in ix.ev.iter().enumerate() {
                if &*e.t != "host_ban"
                    || e.c.get("host").and_then(Value::as_str) != Some(host.as_str())
                    || !checked.in_s(i)
                    || checked.is_void_i(i)
                {
                    continue;
                }
                let prior = facts::local_facts(ix, i);
                if prior.mem(&e.a) && rules::perms_q(&*prior, &e.a) & rules::BAN != 0 {
                    live.push(i);
                }
            }
            let (winner, _) = facts::register_of(ix, &live).ok_or_else(invalid)?;
            if *ix.ids[winner] != id {
                return Err(invalid());
            }
            Ok(())
        })
        .await?;
        roles::check(tx, room).await
    }
}

pub(crate) async fn host(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    actor: Option<&str>,
    host: &str,
    on: bool,
    reason: Option<&str>,
) -> Result<(), ApiError> {
    let Some(room) = active(tx, server).await? else {
        return Ok(());
    };
    if !room.local_home() || room.home != here(state)? {
        return Err(not_found());
    }
    let author = Seat::named(tx, &room, actor.ok_or_else(not_found)?).await?;
    let terms = Terms {
        host: host.into(),
        on,
        reason: reason.map(str::to_owned),
    };
    if !terms
        .authorize(tx, &room, &author, state.clock.unix())
        .await?
    {
        return Ok(());
    }
    let event = signed(state, tx, &room, &author.ik, "host_ban", json!(terms)).await?;
    terms.effective(tx, &room, &event).await
}

pub(in crate::fed::rooms::admission) async fn host_event(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    author: &Seat,
    event: &Event,
) -> Result<Effect, ApiError> {
    let terms: Terms = serde_json::from_value(event.value["c"].clone()).map_err(|_| invalid())?;
    if room.local_home()
        || json!(terms) != event.value["c"]
        || !terms
            .authorize(tx, room, author, state.clock.unix())
            .await?
    {
        return Err(invalid());
    }
    append(tx, room, event, false, None).await?;
    terms.effective(tx, room, event).await?;
    if terms.on {
        sqlx::query(
            "INSERT INTO server_fed_hosts(server,list,host,set_by,reason,created_at)
                     VALUES($1,'ban',$2,$3,$4,$5)",
        )
        .bind(&room.server)
        .bind(&terms.host)
        .bind(&author.name)
        .bind(&terms.reason)
        .bind(event.ts() / 1000)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM server_fed_hosts WHERE server=$1 AND list='ban' AND host=$2")
            .bind(&room.server)
            .bind(&terms.host)
            .execute(&mut *tx)
            .await?;
    }
    let actor = audit::Actor::recorded(&author.name, false);
    audit::record(
        tx,
        Entry::new(&room.server, &actor, audit::Action::ServerUpdate).details(
            Details::new()
                .set("list", "ban")
                .set("host", terms.host)
                .set("removed", !terms.on)
                .set("reason", terms.reason),
        ),
    )
    .await?;
    Ok(Effect::None)
}
