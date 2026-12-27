//! A shared pin belongs to a post. A reaction belongs to a post, member
//! identity and canonical emoji. Record removals as well as additions so
//! delayed delivery cannot resurrect an older selection.
use super::*;
use crate::ws::{At, WsEvent};
use rchat_p2p_native::core::acl::{js, room::Received};

#[derive(Clone, Copy)]
pub(crate) enum Change<'a> {
    Pin(bool),
    Reaction(&'a str, bool),
}

impl Change<'_> {
    fn from_event(event: &Event) -> Result<Self, ApiError> {
        let on = event.value["c"]["on"].as_bool().ok_or_else(invalid)?;
        let change = match event.field("t") {
            "react" => Self::Reaction(
                api::reactions::canonical_emoji(event.body("key")).ok_or_else(invalid)?,
                on,
            ),
            "pin" => Self::Pin(on),
            _ => return Err(invalid()),
        };
        if change.body(event.body("ch"), event.body("target")) != event.value["c"] {
            return Err(invalid());
        }
        Ok(change)
    }
    fn body(self, ch: &str, target: &str) -> Value {
        match self {
            Self::Pin(on) => json!({"target":target,"ch":ch,"on":on}),
            Self::Reaction(key, on) => json!({"target":target,"ch":ch,"key":key,"on":on}),
        }
    }
    fn index<'a>(&'a self, actor: &'a str) -> (&'a str, &'a str) {
        match self {
            Self::Pin(_) => ("", ""),
            Self::Reaction(key, _) => (actor, key),
        }
    }
}

pub(crate) struct Edit {
    room: Room,
    ch: String,
    target: String,
    actor: String,
}

// Take the placement lock before the hosted post or channel lock, in the
// same order as an incoming event. The caller then uses its normal grants.
pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: Option<&str>,
    message: i64,
    actor: &str,
) -> Result<Option<Edit>, ApiError> {
    let Some(server) = server else {
        return Ok(None);
    };
    if sqlx::query("SELECT 1 FROM fed_rooms WHERE server=$1")
        .bind(server)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    db::lock_server(tx, server).await?;
    let row=sqlx::query(links!(
        "SELECT l.room,l.home,l.original,l.host,r.owner_ik,l.state FROM links l
         JOIN fed_rooms r ON r.room=l.room WHERE l.server=$1 AND
           (l.state IN ('offered','joining','live') OR (l.home=l.host AND l.state IN ('stopped','leaving')))
         LIMIT 1"
    )).bind(server).fetch_optional(&mut *tx).await?;
    let Some(row) = row else { return Ok(None) };
    if matches!(row.try_get::<String, _>(5)?.as_str(), "stopped" | "leaving") {
        return Err(unavailable("This copy is read-only."));
    }
    let room = Room {
        id: row.try_get(0)?,
        server: server.into(),
        home: row.try_get(1)?,
        original: row.try_get(2)?,
        peer: row.try_get(3)?,
        owner: row.try_get(4)?,
    };
    sharing::supported(tx, server).await?;
    roles::check(tx, &room).await?;
    member(tx, server, actor, state.clock.unix()).await?;
    local_account(tx, &room, actor).await?;
    let (target, ch, ik): (String, String, String) = sqlx::query_as(
        "SELECT l.event,l.ch,i.ik FROM fed_room_log l JOIN fed_room_identities i ON i.room=l.room
         JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
         JOIN messages m ON m.id=l.message AND m.channel_id=k.channel
         WHERE l.room=$1 AND l.message=$2 AND i.member=$3 AND i.joined=1 AND i.secrets IS NOT NULL",
    )
    .bind(&room.id)
    .bind(message)
    .bind(actor)
    .fetch_optional(tx)
    .await?
    .ok_or_else(unsupported)?;
    Ok(Some(Edit {
        room,
        ch,
        target,
        actor: ik,
    }))
}

async fn current(
    tx: &mut AnyConnection,
    room: &Room,
    target: &str,
    actor: &str,
    change: Change<'_>,
) -> sqlx::Result<Option<(i64, String)>> {
    let (actor, emoji) = change.index(actor);
    sqlx::query_as("SELECT stamp,event FROM fed_room_choices WHERE room=$1 AND target=$2 AND actor=$3 AND emoji=$4")
        .bind(&room.id).bind(target).bind(actor).bind(emoji).fetch_optional(tx).await
}

async fn newest(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    change: Change<'_>,
) -> Result<bool, ApiError> {
    let target = event.body("target");
    let actor = event.field("a");
    if let Some((stamp, id)) = current(tx, room, target, actor, change).await?
        && (stamp, id.as_str()) >= (event.ts(), event.id.as_str())
    {
        return Ok(false);
    }
    let (actor, emoji) = change.index(actor);
    sqlx::query("INSERT INTO fed_room_choices(room,target,actor,emoji,stamp,event) VALUES($1,$2,$3,$4,$5,$6)
        ON CONFLICT(room,target,actor,emoji) DO UPDATE SET stamp=excluded.stamp,event=excluded.event")
        .bind(&room.id).bind(target).bind(actor).bind(emoji).bind(event.ts()).bind(&event.id).execute(tx).await?;
    Ok(true)
}

async fn latest(tx: &mut AnyConnection, room: &Room, actor: &str) -> Result<Event, ApiError> {
    let wire=sqlx::query_scalar("SELECT wire FROM fed_room_log WHERE room=$1 AND author=$2 AND layer='c' ORDER BY position DESC LIMIT 1")
        .bind(&room.id).bind(actor).fetch_optional(tx).await?.ok_or_else(invalid)?;
    Event::parse(wire)
}

impl Edit {
    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
        change: Change<'_>,
    ) -> Result<(), ApiError> {
        let Self {
            room,
            ch,
            target,
            actor,
        } = self;
        let kind = match change {
            Change::Pin(_) => "pin",
            Change::Reaction(..) => "react",
        };
        let previous = current(tx, &room, &target, &actor, change)
            .await?
            .map_or(0, |(stamp, _)| stamp.saturating_add(1));
        let at = state.clock.unix_ms().max(previous);
        if at > state.clock.unix_ms().saturating_add(300_000) {
            return Err(invalid());
        }
        sign(
            state,
            tx,
            &room,
            &actor,
            kind,
            change.body(&ch, &target),
            None,
            at,
        )
        .await?;
        let event = latest(tx, &room, &actor).await?;
        sign(state, tx, &room, &actor, "seal", json!({}), None, at).await?;
        let seal = latest(tx, &room, &actor).await?;
        verified(tx, &room, &event, &seal).await?;
        if !newest(tx, &room, &event, change).await? {
            return Err(invalid());
        }
        Ok(())
    }
}

/// The same proof is checked for a local write and its projection at a
/// partner. The log has already checked signatures and device sequence.
async fn verified(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    proof: &Event,
) -> Result<i64, ApiError> {
    if proof.field("t") != "seal"
        || proof.field("cprev") != event.id
        || proof.field("dev") != event.field("dev")
        || proof.field("a") != event.field("a")
        || proof.value["c"] != json!({})
        || proof.seq() <= event.seq()
    {
        return Err(invalid());
    }
    let (message,wire):(i64,Vec<u8>)=sqlx::query_as(
        "SELECT message,wire FROM fed_room_log WHERE room=$1 AND event=$2 AND ch=$3 AND message IS NOT NULL"
    ).bind(&room.id).bind(event.body("target")).bind(event.body("ch")).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    let replay = replica(tx, &room.id, None).await?;
    let mutation = event.wire.clone();
    let seal = proof.wire.clone();
    work(move || {
        let mut acl = replay.restore()?;
        let target = Event::parse(wire)?;
        let change = Event::parse(mutation)?;
        let seal = Event::parse(seal)?;
        if target.field("t") != "msg"
            || target.id != change.body("target")
            || target.body("ch") != change.body("ch")
        {
            return Err(invalid());
        }
        for e in [&target, &change, &seal] {
            if !matches!(
                acl.receive_content(&e.id, &e.value, f64::INFINITY),
                Received::C { timer: 0, .. }
            ) {
                return Err(invalid());
            }
        }
        let views = acl.display(&[js::id(&target.id)], None);
        let view = views.first().ok_or_else(invalid)?;
        if !view["hidden"].is_null() {
            return Err(invalid());
        }
        let valid = match Change::from_event(&change)? {
            Change::Pin(on) => view["pin"]["id"] == change.id && view["pin"]["on"] == on,
            Change::Reaction(_, on) => view["reactions"]
                .as_array()
                .is_some_and(|all| all.iter().any(|r| r["id"] == change.id) == on),
        };
        if !valid {
            return Err(invalid());
        }
        Ok(message)
    })
    .await
}

pub(super) async fn stage(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
) -> Result<(), ApiError> {
    Change::from_event(event)?;
    sqlx::query(
        "SELECT 1 FROM fed_room_log WHERE room=$1 AND event=$2 AND ch=$3 AND message IS NOT NULL",
    )
    .bind(&room.id)
    .bind(event.body("target"))
    .bind(event.body("ch"))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    append_content(state, tx, room, event, false, None).await
}

#[allow(clippy::large_enum_variant)]
pub(super) enum Projection {
    Redaction,
    Applied(Option<WsEvent>),
}

pub(super) async fn receive(
    tx: &mut AnyConnection,
    room: &Room,
    proof: &Event,
    name: &str,
) -> Result<Projection, ApiError> {
    let event = latest(tx, room, proof.field("a")).await?;
    if event.field("t") == "redact" {
        return Ok(Projection::Redaction);
    }
    let change = Change::from_event(&event)?;
    let id = verified(tx, room, &event, proof).await?;
    if !newest(tx, room, &event, change).await? {
        return Ok(Projection::Applied(None));
    }
    let row: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT k.channel,m.thread_root_id FROM fed_room_channels k
        JOIN channels c ON c.id=k.channel JOIN messages m ON m.channel_id=c.id
        WHERE k.room=$1 AND k.ch=$2 AND c.server=$3 AND m.id=$4",
    )
    .bind(&room.id)
    .bind(event.body("ch"))
    .bind(&room.server)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((channel, thread_root_id)) = row else {
        return Ok(Projection::Applied(None));
    };
    let at = At {
        server: Some(room.server.clone()),
        channel_id: Some(channel),
        dm_id: None,
        dm_users: None,
    };
    let ws = match change {
        Change::Pin(on) => {
            if thread_root_id.is_some() {
                return Err(invalid());
            }
            sqlx::query("UPDATE messages SET pinned_at=$2,pinned_by=$3 WHERE id=$1")
                .bind(id)
                .bind(on.then_some(event.ts()))
                .bind(on.then_some(name))
                .execute(&mut *tx)
                .await?;
            if on {
                WsEvent::MessagePinned {
                    at,
                    message_id: id,
                    pinned_at: event.ts() / 1000,
                    pinned_by: name.into(),
                }
            } else {
                WsEvent::MessageUnpinned { at, message_id: id }
            }
        }
        Change::Reaction(emoji, on) => {
            if on {
                sqlx::query("INSERT INTO reactions(message_id,username,emoji,created_at) VALUES($1,$2,$3,$4)
                    ON CONFLICT(message_id,username,emoji) DO UPDATE SET created_at=excluded.created_at")
                    .bind(id).bind(name).bind(emoji).bind(event.ts()).execute(&mut *tx).await?;
            } else {
                sqlx::query(
                    "DELETE FROM reactions WHERE message_id=$1 AND username=$2 AND emoji=$3",
                )
                .bind(id)
                .bind(name)
                .bind(emoji)
                .execute(&mut *tx)
                .await?;
            }
            let count = sqlx::query_scalar(
                "SELECT COUNT(*) FROM reactions WHERE message_id=$1 AND emoji=$2",
            )
            .bind(id)
            .bind(emoji)
            .fetch_one(&mut *tx)
            .await?;
            if on {
                WsEvent::ReactionAdded {
                    at,
                    message_id: id,
                    line: None,
                    thread_root_id,
                    emoji: emoji.into(),
                    username: name.into(),
                    count,
                }
            } else {
                WsEvent::ReactionRemoved {
                    at,
                    message_id: id,
                    line: None,
                    thread_root_id,
                    emoji: emoji.into(),
                    username: name.into(),
                    count,
                }
            }
        }
    };
    // Keep the durable projection so an unhide restores the latest state.
    let visible = hidden::event_visible(tx, &room.id, event.body("target")).await?;
    Ok(Projection::Applied(visible.then_some(ws)))
}

pub(super) async fn seed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
) -> Result<(), ApiError> {
    // Page the stable joined history using a key that distinguishes one
    // member's several reactions and a pin on the same message. Never
    // reintroduce content outside the operator's selected history window.
    let mut cursor = (0_i64, String::new(), String::new());
    loop {
        let items:Vec<(i64,String,String)>=sqlx::query_as(
            "SELECT message,actor,emoji FROM (
               SELECT l.message,r.username AS actor,r.emoji FROM fed_room_log l
                JOIN reactions r ON r.message_id=l.message WHERE l.room=$1 AND l.message>=$2
               UNION ALL
               SELECT l.message,COALESCE(m.pinned_by,''),CAST('' AS TEXT) FROM fed_room_log l
                JOIN messages m ON m.id=l.message WHERE l.room=$1 AND l.message>=$2 AND m.pinned_at IS NOT NULL
             ) AS choices
             WHERE (message,actor,emoji)>($2,$3,$4) ORDER BY message,actor,emoji LIMIT 64"
        ).bind(&room.id).bind(cursor.0).bind(&cursor.1).bind(&cursor.2).fetch_all(&mut *tx).await?;
        let full = items.len() == 64;
        for (id, actor, emoji) in items {
            let change = if emoji.is_empty() {
                Change::Pin(true)
            } else {
                Change::Reaction(&emoji, true)
            };
            let edit = begin(state, tx, Some(&room.server), id, &actor)
                .await?
                .ok_or_else(unsupported)?;
            edit.finish(state, tx, change).await?;
            cursor = (id, actor, emoji);
        }
        if !full {
            return Ok(());
        }
    }
}
