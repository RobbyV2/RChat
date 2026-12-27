//! A wire is never a hosted row. Resolve its device through the room's own
//! binding, its channel through the local mapping, and any target through
//! the admitted event id. A peer cannot supply a local row id or a role.
use super::*;
use crate::ws::{At, Updated, WsEvent};

struct Changed {
    kind: String,
    id: i64,
    channel: i64,
    thread: Option<i64>,
    server: String,
}

impl Changed {
    async fn notify(self, state: &AppState) {
        let at = At {
            server: Some(self.server),
            channel_id: Some(self.channel),
            dm_id: None,
            dm_users: None,
        };
        if self.kind == "redact" {
            state.hub.broadcast(WsEvent::MessageDeleted {
                at,
                id: self.id,
                thread_root_id: self.thread,
                notice: Some(false),
            });
        } else if let Ok(Some(message)) = api::messages::load_broadcast(&state.db, self.id).await {
            if self.kind == "msg" {
                state.hub.broadcast(WsEvent::Message {
                    at,
                    message: Box::new(api::messages::partial_quote(message)),
                });
            } else {
                state.hub.broadcast(WsEvent::MessageUpdated {
                    server: at.server,
                    channel_id: at.channel_id,
                    dm_users: Vec::new(),
                    update: Updated::stub(self.id, message.thread_root_id, message.edited_at),
                });
            }
        }
    }
}

async fn target(tx: &mut AnyConnection, room: &Room, event: &Event) -> Result<i64, ApiError> {
    let (id,creator):(i64,String)=sqlx::query_as(
        "SELECT message,author FROM fed_room_log WHERE room=$1 AND event=$2 AND ch=$3 AND message IS NOT NULL")
        .bind(&room.id).bind(event.body("target")).bind(event.body("ch"))
        .fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    let actor = event.field("a");
    if event.field("t") == "redact" {
        roles::allow_redaction(tx, room, actor, &creator, event.body("ch")).await?;
    } else if creator != actor {
        return Err(invalid());
    }
    Ok(id)
}

/// A root or quote must resolve to an admitted post in this very same
/// channel. A reply outside a thread cannot quote a post in a thread.
async fn references(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    channel: i64,
    name: &str,
    settings: &Settings,
) -> Result<(Option<i64>, Option<i64>, bool), ApiError> {
    let c = &event.value["c"];
    if !c.as_object().is_some_and(|m| {
        m.keys().all(|k| {
            matches!(
                k.as_str(),
                "ch" | "body" | "thread" | "reply" | "noping" | "att" | "orig_ts"
            )
        })
    }) || c
        .get("noping")
        .is_some_and(|quiet| !quiet.is_boolean() || c.get("reply").is_none())
        || (c.get("thread").is_some() && !settings.threads)
        || (c.get("reply").is_some() && !settings.replies)
    {
        return Err(invalid());
    }
    let mut root = None;
    let mut reply = None;
    let mut mention = false;
    for field in ["thread", "reply"] {
        let Some(target) = c.get(field) else {
            continue;
        };
        let (id,parent,author):(i64,Option<i64>,String)=sqlx::query_as(
            "SELECT m.id,m.thread_root_id,m.author FROM fed_room_log l JOIN messages m ON m.id=l.message
             WHERE l.room=$1 AND l.event=$2 AND l.ch=$3 AND m.channel_id=$4 AND m.kind='user'"
        ).bind(&room.id).bind(target.as_str().ok_or_else(invalid)?).bind(event.body("ch")).bind(channel)
        .fetch_optional(&mut *tx).await?.ok_or_else(||unavailable("Waiting for the referenced message."))?;
        if field == "thread" {
            if parent.is_some() {
                return Err(invalid());
            }
            root = Some(id);
        } else {
            if Some(id) != root && parent != root {
                return Err(invalid());
            }
            reply = Some(id);
            mention = author != name && rchat_p2p_proto::content::reply_pings(c);
        }
    }
    Ok((root, reply, mention))
}

async fn content(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    e: &Event,
    name: &str,
    settings: &Settings,
) -> Result<Changed, ApiError> {
    let kind = e.field("t");
    let ch = e.body("ch");
    let channel: i64 = sqlx::query_scalar(
        "SELECT k.channel FROM fed_room_channels k JOIN channels c ON c.id=k.channel
        WHERE k.room=$1 AND k.ch=$2 AND c.server=$3",
    )
    .bind(&room.id)
    .bind(ch)
    .bind(&room.server)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    let body = e.body("body");
    let attachment = e.value["c"].get("att").is_some();
    if kind != "msg" && attachment {
        return Err(invalid());
    }
    if kind != "redact" {
        if (body.trim().is_empty() && !attachment)
            || body.contains('\0')
            || body.chars().count() > state.limits.message_max_chars
        {
            return Err(invalid());
        }
        if !body.is_empty() {
            api::text::Text::screened(settings, body.to_owned())?;
        }
    }
    // A migrated message may predate the current ACL. The admission
    // timestamp remains signed and unchanged, only display uses orig_ts.
    let at = match e.value["c"].get("orig_ts") {
        Some(value) if kind == "msg" => {
            let original = value
                .as_i64()
                .filter(|v| *v >= 0 && *v <= e.ts() / 1000)
                .ok_or_else(invalid)?;
            sqlx::query("SELECT 1 FROM fed_room_identities WHERE room=$1 AND ik=$2 AND door=$3 AND joined=1")
                .bind(&room.id).bind(e.field("a")).bind(&room.home).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
            original
        }
        Some(_) => return Err(invalid()),
        None => e.ts() / 1000,
    };
    let thread;
    let id = if kind == "msg" {
        let (root, reply, mention) = references(tx, room, e, channel, name, settings).await?;
        thread = root;
        sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at,kind,no_previews,
            thread_root_id,reply_to,reply_mention) VALUES($1,$2,$3,$4,'user',1,$5,$6,$7) RETURNING id")
            .bind(channel).bind(name).bind(body).bind(at).bind(root).bind(reply).bind(i64::from(mention))
            .fetch_one(&mut *tx).await?
    } else {
        let id = target(tx, room, e).await?;
        thread = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT thread_root_id FROM messages WHERE id=$1 AND channel_id=$2",
        )
        .bind(id)
        .bind(channel)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        if kind == "redact" {
            sqlx::query("DELETE FROM messages WHERE id=$1 AND channel_id=$2")
                .bind(id)
                .bind(channel)
                .execute(&mut *tx)
                .await?;
        } else {
            // A concurrent redaction wins, including when it arrived first.
            sqlx::query("UPDATE messages SET content=$3,edited_at=$4 WHERE id=$1 AND channel_id=$2 AND author=$5")
                .bind(id).bind(channel).bind(body).bind(at).bind(name).execute(&mut *tx).await?;
        }
        id
    };
    Ok(Changed {
        kind: kind.into(),
        id,
        channel,
        thread,
        server: room.server.clone(),
    })
}

async fn grant(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
) -> Result<(), ApiError> {
    let name = event.body("account");
    let ik = event.body("to");
    let door = event.body("host");
    if room.local_home() || event.field("a") != room.owner || door == room.home || !account(name) {
        return Err(not_found());
    }
    if door != here(state)? {
        holders::require_source(tx, &room.id, door).await?;
        let member = format!("{name}@{door}");
        admission::retire(tx, room, &member).await?;
        let size: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM fed_room_identities WHERE room=$1 AND member NOT LIKE '%@'",
        )
        .bind(&room.id)
        .fetch_one(&mut *tx)
        .await?;
        if size >= sharing::member_limit(state) as i64 {
            return Err(unsupported());
        }
        // No membership until the named instance proves its own signed join.
        identity(tx, room, &member, door, ik, event.body("dk"), None, false).await?;
        return append(tx, room, event, false, None).await;
    }
    local_account(tx, room, name).await?;
    let binding = bindings::enrollment(tx, room, name, door, ik, event.body("dk")).await?;
    if event.body("seat") != binding {
        return Err(not_found());
    }
    let added=sqlx::query("UPDATE fed_room_identities SET joined=1 WHERE room=$1 AND member=$2 AND ik=$3 AND dk=$4 AND door=$5 AND joined=0 AND secrets IS NOT NULL")
        .bind(&room.id).bind(name).bind(ik).bind(event.body("dk")).bind(event.body("host")).execute(&mut *tx).await?;
    if added.rows_affected() != 1 {
        return Err(invalid());
    }
    bindings::register(tx, room, ik, &binding).await?;
    append(tx, room, event, false, None).await?;
    sign(
        state,
        tx,
        room,
        ik,
        "join",
        json!({}),
        None,
        state.clock.unix() * 1000,
    )
    .await?;
    sharing::project_member(tx, room, name, state.clock.unix()).await?;
    Ok(())
}

pub(super) async fn receive(
    state: &AppState,
    peer: &Origin,
    id: &str,
    event: Event,
    settings: &Settings,
) -> Result<(), ApiError> {
    let at = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let room = lock(&mut tx, id, peer.authority()).await?;
    if let Some(known) =
        sqlx::query_scalar::<_, Vec<u8>>("SELECT wire FROM fed_room_log WHERE room=$1 AND event=$2")
            .bind(id)
            .bind(&event.id)
            .fetch_optional(&mut *tx)
            .await?
    {
        return if known == event.wire {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    sharing::supported(&mut tx, &room.server).await?;
    roles::check(&mut tx, &room).await?;
    let (name,joined,door):(String,i64,String)=sqlx::query_as(
        "SELECT member,joined,door FROM fed_room_identities WHERE room=$1 AND ik=$2 AND dk=$3 AND uid IS NULL AND secrets IS NULL")
        .bind(id).bind(event.field("a")).bind(event.field("dev"))
        .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let previous: Option<i64> =
        sqlx::query_scalar("SELECT MAX(seq) FROM fed_room_log WHERE room=$1 AND dev=$2")
            .bind(id)
            .bind(event.field("dev"))
            .fetch_one(&mut *tx)
            .await?;
    if event.seq() != previous.unwrap_or(-1) + 1 {
        return Err(unavailable("A room event is missing."));
    }
    if room.local_home() {
        // A non-home partner can push only for its own enrolled accounts.
        if door != peer.authority() {
            return Err(not_found());
        }
        let user = name.strip_suffix(&format!("@{door}")).ok_or_else(invalid)?;
        if !(event.field("L") == "a" && event.field("t") == "leave") {
            if protocol::enrolled(state, &mut tx, &room, peer, user).await? != name {
                return Err(not_found());
            }
            bindings::current(
                &mut tx,
                &room,
                user,
                &door,
                event.field("a"),
                event.field("dev"),
            )
            .await?;
        }
    } else if door == here(state)? {
        return Err(not_found());
    }
    let replica = replica(&mut tx, id, None).await?;
    let event = work(move || replica.receive(event, at * 1000)).await?;
    if door != room.home && (!room.local_home() || event.field("t") == "join") {
        bindings::check(state, &mut tx, &room, &door, &name, &event, settings).await?;
    }
    if admission::handles(&room, &event) {
        let effect = Box::pin(admission::receive(state, &mut tx, &room, &event)).await?;
        let repairs = Box::pin(reconcile::after(&mut tx, &room, &event)).await?;
        tx.commit().await?;
        repairs.notify(state).await;
        effect.notify(state).await;
        return Ok(());
    }
    if !room.local_home() {
        member(&mut tx, &room.server, &name, at).await?;
    }
    let mut changed = None;
    let mut role_change = None;
    let mut interaction = None;
    let mut overwrite = None;
    let mut layout = None;
    let mut settings_change = false;
    let mut profile = None;
    let mut channel_change = None;
    match (event.field("L"), event.field("t"), joined) {
        ("a", "settings" | "about" | "member_list" | "profile_mode" | "colors", 1) => {
            Box::pin(settings::receive(&mut tx, &room, &event, settings)).await?;
            settings_change = true;
        }
        ("a", "profile" | "profile_reset", 1) => {
            profile =
                Some(Box::pin(profiles::receive(state, &mut tx, &room, &event, settings)).await?);
        }
        ("a", "channel", 1) => {
            channel_change =
                Some(Box::pin(channels::receive(state, &mut tx, &room, &event, settings)).await?);
        }
        ("a", "category" | "chcat" | "chsep", 1) => {
            layout =
                Some(Box::pin(categories::receive(state, &mut tx, &room, &event, settings)).await?);
        }
        ("a", "chperm", 1) => {
            overwrite = Some(Box::pin(overwrites::receive(state, &mut tx, &room, &event)).await?);
        }
        ("a", "add", 1) => grant(state, &mut tx, &room, &event).await?,
        ("a", "join", 0) if door != room.home => {
            append(&mut tx, &room, &event, false, None).await?;
            sqlx::query("UPDATE fed_room_identities SET joined=1 WHERE room=$1 AND ik=$2")
                .bind(id)
                .bind(event.field("a"))
                .execute(&mut *tx)
                .await?;
        }
        ("a", "partner", 1) if !room.local_home() && event.field("a") == room.owner => {
            let active = event.value["c"]["on"].as_bool().ok_or_else(invalid)?;
            holders::source(&mut tx, &room, event.body("host"), active).await?;
            append(&mut tx, &room, &event, false, None).await?;
        }
        ("a", kind, 1) if roles::handles(kind) => {
            role_change =
                Some(Box::pin(roles::receive(state, &mut tx, &room, &event, settings)).await?);
        }
        ("a", "mark", 1) => append(&mut tx, &room, &event, false, None).await?,
        ("c", "react" | "pin", 1) => {
            interactions::stage(state, &mut tx, &room, &event).await?;
        }
        ("c", "redact", 1) => {
            // In rules 6 this event alone cannot hide a message. Admission
            // may span two pushes, so persist it pending its device seal.
            target(&mut tx, &room, &event).await?;
            append(&mut tx, &room, &event, false, None).await?;
        }
        ("c", "seal", 1) => {
            match Box::pin(interactions::receive(&mut tx, &room, &event, &name)).await? {
                interactions::Projection::Applied(result) => interaction = result,
                interactions::Projection::Redaction => {
                    let prior = Box::pin(roles::redaction(&mut tx, &room, &event)).await?;
                    changed = Some(content(state, &mut tx, &room, &prior, &name, settings).await?);
                }
            }
            append(&mut tx, &room, &event, false, None).await?;
        }
        ("c", "msg" | "edit", 1) => {
            let effect = content(state, &mut tx, &room, &event, &name, settings).await?;
            let message = (event.field("t") == "msg").then_some(effect.id);
            append_content(state, &mut tx, &room, &event, false, message).await?;
            changed = Some(effect);
        }
        _ => return Err(invalid()),
    }
    let repairs = Box::pin(reconcile::after(&mut tx, &room, &event)).await?;
    // A later edit, pin or deletion has its own signed id. The local
    // moderation rule can instead name the original post on this copy.
    if let Some(change) = &changed
        && change.kind != "msg"
    {
        let original: String =
            sqlx::query_scalar("SELECT event FROM fed_room_log WHERE room=$1 AND message=$2")
                .bind(&room.id)
                .bind(change.id)
                .fetch_one(&mut *tx)
                .await?;
        if !hidden::event_visible(&mut tx, &room.id, &original).await? {
            changed = None;
        }
    }
    if (changed.is_some() || interaction.is_some())
        && !hidden::event_visible(&mut tx, &room.id, &event.id).await?
    {
        changed = None;
        interaction = None;
    }
    tx.commit().await?;
    repairs.notify(state).await;
    if settings_change {
        settings::announce(state, &room.server).await;
    }
    if let Some(profile) = profile {
        profile.notify(state).await;
    }
    if let Some(change) = channel_change {
        change.announce(state, &room.server).await;
    }
    if let Some(layout) = layout {
        layout.announce(state, &room.server);
    }
    if event.field("t") == "add" && event.body("host") == here(state)? {
        // Let the account's other sessions discover their new local copy.
        // The durable grant is already committed even if an announcement fails.
        if let Err(e) =
            api::servers::announce_join(state, &room.server, None, event.body("account"), None)
                .await
        {
            tracing::warn!(%e, "could not announce a shared server membership");
        }
    }
    if let Some(effect) = overwrite {
        effect.notify(state).await;
    }
    if let Some(change) = role_change {
        change.notify(state).await;
    }
    if let Some(change) = changed {
        change.notify(state).await;
    }
    if let Some(event) = interaction {
        state.hub.broadcast(event);
    }
    Ok(())
}
