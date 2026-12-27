//! The hosted gate authorizes the edit first. Translate only the resulting
//! overwrite, and require its signed rules-6 register and projection to agree
//! in the same transaction. Numeric channel and role ids never cross holders.
use super::*;
use crate::api::access::perms::row_flags;
use crate::ws::WsEvent;
use rules::{Change, Rule};
use std::collections::BTreeMap;
use view::View;

mod rules;
#[cfg(test)]
mod tests;
mod view;

type Key = (String, String);
type Rows = BTreeMap<Key, Rule>;

/// A room without any overwrite history still has to reject a rogue local row.
pub(super) async fn check(tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
    if sqlx::query(
        "SELECT 1 FROM fed_room_log WHERE room=$1 AND layer='a' AND ch IS NOT NULL LIMIT 1",
    )
    .bind(&room.id)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return empty(tx, &room.server).await;
    }
    View::checked(tx, room).await?;
    Ok(())
}

async fn empty(tx: &mut AnyConnection, server: &str) -> Result<(), ApiError> {
    if sqlx::query("SELECT 1 FROM channel_perms p JOIN channels c ON c.id=p.channel_id WHERE c.server=$1 LIMIT 1")
        .bind(server).fetch_optional(tx).await?.is_some()
    {
        return Err(unsupported());
    }
    Ok(())
}

/// Initial conversion runs after the signed channel, identity and role maps.
pub(super) async fn seed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    at_ms: i64,
) -> Result<(), ApiError> {
    if !room.local_home() {
        return Err(invalid());
    }
    let view = View::load(tx, room).await?;
    if !view.signed.is_empty() {
        return Err(invalid());
    }
    let rows = view.hosted(tx, &room.server).await?;
    let existing: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a'")
            .bind(&room.id)
            .fetch_one(&mut *tx)
            .await?;
    if (existing as usize).saturating_add(rows.len()) > sharing::acl_limit(state) {
        return Err(unavailable(
            "This server has too many access changes to share.",
        ));
    }
    for (key, rule) in rows {
        sign(
            state,
            tx,
            room,
            &room.owner,
            "chperm",
            rule.body(&key),
            None,
            at_ms,
        )
        .await?;
    }
    check(tx, room).await
}

/// On a new holder install the evaluated register values, never peer SQL rows.
pub(super) async fn install(tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
    if room.local_home() {
        return Err(invalid());
    }
    empty(tx, &room.server).await?;
    let view = View::load(tx, room).await?;
    for (key, rule) in &view.signed {
        let (id, subject) = view.local(key)?;
        write(tx, id, subject, Some(*rule)).await?;
    }
    if view.hosted(tx, &room.server).await? != view.signed {
        return Err(invalid());
    }
    Ok(())
}

#[must_use = "finish the permission edit before commit"]
pub(crate) struct Edit(Option<(Room, View, Key)>);

/// Also serializes ordinary hosted edits with the first share and rejects
/// channels renamed into another server between authorization and the lock.
pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
    id: i64,
    subject: &str,
) -> Result<Edit, ApiError> {
    let shared = roles::acting(state, tx, server, user).await?;
    sqlx::query("SELECT 1 FROM channels WHERE id=$1 AND server=$2")
        .bind(id)
        .bind(server)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    let Some((room, ik)) = shared else {
        return Ok(Edit(None));
    };
    if ik != room.owner
        || access::ranks::rank_in(tx, server, &user.username)
            .await?
            .tier
            != rchat_perms::hier::Tier::Owner
    {
        return Err(not_found());
    }
    roles::check(tx, &room).await?;
    let before = View::checked(tx, &room).await?;
    let key = before.wire(id, subject)?;
    Ok(Edit(Some((room, before, key))))
}

impl Edit {
    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<(), ApiError> {
        let Some((room, mut before, key)) = self.0 else {
            return Ok(());
        };
        let mut after = before.hosted(tx, &room.server).await?;
        let old = before.signed.remove(&key);
        let new = after.remove(&key);
        if after != before.signed {
            return Err(invalid());
        }
        if old != new {
            sign(
                state,
                tx,
                &room,
                &room.owner,
                "chperm",
                new.unwrap_or_default().body(&key),
                None,
                state.clock.unix_ms(),
            )
            .await?;
            check(tx, &room).await?;
        }
        // A direct edit also clears permission sync, even when the masks
        // themselves did not change. Publish the placement after the rule.
        Box::pin(categories::sync(state, tx, &room)).await
    }
}

/// Called after a confirmed removal, before verifying the new projection.
/// An old room identity's rule can never become a grant to a reused name.
pub(super) async fn depart(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "DELETE FROM channel_perms WHERE subject=$1 AND channel_id IN
        (SELECT f.channel FROM fed_room_channels f JOIN channels c ON c.id=f.channel
         WHERE f.room=$2 AND c.server=$3)",
    )
    .bind(format!("u:{name}"))
    .bind(&room.id)
    .bind(&room.server)
    .execute(tx)
    .await?;
    Ok(())
}

async fn write(
    tx: &mut AnyConnection,
    id: i64,
    subject: &str,
    rule: Option<Rule>,
) -> Result<(), ApiError> {
    if let Some(rule) = rule {
        let (allow, deny) = rule.masks()?;
        let [view, send, history] = row_flags(allow as i64, deny as i64);
        sqlx::query("INSERT INTO channel_perms(channel_id,subject,can_view,can_send,can_read_history,restrict_set,allow,deny,mode)
            VALUES($1,$2,$3,$4,$5,1,$6,$7,'override') ON CONFLICT(channel_id,subject)
            DO UPDATE SET can_view=excluded.can_view,can_send=excluded.can_send,can_read_history=excluded.can_read_history,
            restrict_set=1,allow=excluded.allow,deny=excluded.deny,mode='override'")
            .bind(id).bind(subject).bind(i64::from(view)).bind(i64::from(send)).bind(i64::from(history))
            .bind(allow as i64).bind(deny as i64).execute(tx).await?;
    } else {
        sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1 AND subject=$2")
            .bind(id)
            .bind(subject)
            .execute(tx)
            .await?;
    }
    Ok(())
}

pub(super) struct Effect {
    server: String,
    id: i64,
}

impl Effect {
    pub(super) async fn notify(self, state: &AppState) {
        state.hub.broadcast(WsEvent::ChannelPermsChanged {
            server: self.server.clone(),
            channel_id: self.id,
        });
        crate::ws::voice_rules_changed(state, &self.server, Some(self.id)).await;
    }
}

/// project::receive has admitted this wire and checked the device sequence.
/// Apply the effective result after admission, including concurrent denies.
pub(super) async fn receive(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    room: &Room,
    event: &Event,
) -> Result<Effect, ApiError> {
    if room.local_home()
        || event.field("L") != "a"
        || event.field("t") != "chperm"
        || event.field("a") != room.owner
        || event.record.is_none()
    {
        return Err(invalid());
    }
    let actor: String = sqlx::query_scalar(
        "SELECT i.member FROM fed_room_identities i JOIN fed_people p ON p.name=i.member AND p.host=i.door
         WHERE i.room=$1 AND i.ik=$2 AND i.dk=$3 AND i.door=$4 AND i.uid IS NULL AND i.secrets IS NULL
           AND i.joined=1 AND p.gone_at IS NULL AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=i.member)",
    ).bind(&room.id).bind(&room.owner).bind(event.field("dev")).bind(&room.home)
        .fetch_optional(&mut **tx).await?.ok_or_else(not_found)?;
    member(tx, &room.server, &actor, state.clock.unix()).await?;
    let (key, _) = Change::parse(event.value["c"].clone())?;
    let before = View::checked(tx, room).await?;
    let (id, subject) = before.local(&key)?;
    append(tx, room, event, false, None).await?;
    let after = View::load(tx, room).await?;
    if after.local(&key)? != (id, subject) {
        return Err(invalid());
    }
    let next = after.signed.get(&key).copied();
    write(tx, id, subject, next).await?;
    if after.hosted(tx, &room.server).await? != after.signed {
        return Err(invalid());
    }
    let at = audit::channel_ref(&mut **tx, id)
        .await?
        .ok_or_else(invalid)?;
    let action = if next.is_some() {
        Action::ChannelPermSet
    } else {
        Action::ChannelPermClear
    };
    let actor = audit::Actor::recorded(&actor, false);
    let was = before
        .signed
        .get(&key)
        .copied()
        .map(Rule::masks)
        .transpose()?;
    let now = next.map(Rule::masks).transpose()?;
    let details = Details::new()
        .channel(&at)
        .set("subject", api::servers::rule_subject(tx, subject).await?)
        .change("allow", was.map(|m| m.0), now.map(|m| m.0))
        .change("deny", was.map(|m| m.1), now.map(|m| m.1));
    audit::record(
        tx,
        audit::channel_entry(&room.server, &actor, action, &at).details(details),
    )
    .await?;
    Ok(Effect {
        server: room.server.clone(),
        id,
    })
}
