//! Re-evaluate the same admitted content on each side of an ACL arrival.
//! Only a change in the evaluator's display can remove a hosted post. Only
//! an existing parking record can restore one, under its original local id.
use super::*;
use crate::ws::{At, Updated, WsEvent};
use rchat_p2p_native::core::acl::{js, room::Received};
use std::collections::{BTreeMap, BTreeSet};

#[path = "reconcile_rows.rs"]
mod rows;
#[cfg(test)]
#[path = "reconcile_tests.rs"]
mod tests;

// Bound the second evaluation and the transaction. Refuse the entire
// operation on overflow, never publish a partial replay.
const MAX_EVENTS: i64 = 8192;
const MAX_BYTES: i64 = 32 * 1024 * 1024;

/// The sending door can have observed a shorter contiguous prefix of the
/// target's chain. Accept that case only for a verified home moderation
/// decision on a copy. It may omit content, never a join or ACL change.
pub(super) async fn matches_removal(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    mut expected: Value,
) -> Result<bool, ApiError> {
    let actual = &event.value["c"];
    if actual == &expected {
        return Ok(true);
    }
    if room.local_home()
        || event.record.is_none()
        || event.field("L") != "a"
        || !matches!(event.field("t"), "ban" | "kick" | "revoke")
        || event.body("to") == event.field("a")
    {
        return Ok(false);
    }
    let Some(seen) = actual
        .get("seen")
        .and_then(Value::as_object)
        .filter(|m| m.len() == 1)
    else {
        return Ok(false);
    };
    let (dk, low) = seen.iter().next().ok_or_else(invalid)?;
    let Some(low) = low.as_i64().filter(|v| *v >= 0) else {
        return Ok(false);
    };
    let Some(high) = expected["seen"][dk].as_i64().filter(|v| *v > low) else {
        return Ok(false);
    };
    expected["seen"] = actual["seen"].clone();
    if actual != &expected {
        return Ok(false);
    }
    // A generation-bound relay notice can have removed a local seat
    // before this signed ban arrived. Retain only the original account
    // binding, never custody, a replacement membership or a renamed key.
    let prefix = sqlx::query(
        "SELECT 1 FROM fed_room_identities a JOIN fed_room_identities t ON t.room=a.room
         WHERE a.room=$1 AND a.ik=$2 AND a.dk=$3 AND a.door=$4 AND a.joined=1 AND a.uid IS NULL
          AND t.ik=$5 AND t.dk=$6 AND (t.joined=1 OR (
             $10=1 AND t.joined=0 AND t.uid IS NOT NULL AND t.secrets IS NULL AND t.door<>a.door
             AND EXISTS(SELECT 1 FROM users u WHERE u.uid=t.uid AND u.username=t.member)
             AND NOT EXISTS(SELECT 1 FROM members m WHERE m.server=$9 AND m.username=t.member)))
          AND EXISTS(SELECT 1 FROM fed_room_log l WHERE l.room=t.room AND l.author=t.ik AND l.dev=t.dk AND l.seq=$7)
          AND (SELECT COUNT(*) FROM fed_room_log l WHERE l.room=t.room AND l.author=t.ik
               AND l.dev=t.dk AND l.seq>$7 AND l.seq<=$8 AND l.layer='c')=$8-$7",
    )
    .bind(&room.id)
    .bind(event.field("a"))
    .bind(event.field("dev"))
    .bind(&room.home)
    .bind(event.body("to"))
    .bind(dk)
    .bind(low)
    .bind(high)
    .bind(&room.server)
    .bind(i64::from(matches!(event.field("t"), "ban" | "kick")))
    .fetch_optional(tx)
    .await?;
    Ok(prefix.is_some())
}

struct Post {
    id: i64,
    event: String,
    channel: i64,
    thread: Option<i64>,
    before: Display,
    after: Display,
}

#[derive(PartialEq)]
struct Display {
    shown: bool,
    text: String,
    at: Option<i64>,
    choices: BTreeSet<String>,
}

type RowWire = (
    String,
    Vec<u8>,
    Option<i64>,
    Option<i64>,
    String,
    String,
    Option<String>,
);

/// Replay content into an isolated ACL evaluator. Every input must still
/// be a valid canonical event for the original room, layer and device.
fn evaluate(
    replica: &engine::Replica,
    events: &BTreeMap<String, Event>,
    order: &[String],
    messages: &[String],
) -> Result<Vec<Value>, ApiError> {
    let mut acl = replica.restore()?;
    for id in order {
        let e = events.get(id).ok_or_else(invalid)?;
        if !matches!(
            acl.receive_content(id, &e.value, f64::INFINITY),
            Received::C { timer: 0, .. }
        ) {
            return Err(invalid());
        }
    }
    let ids: Vec<_> = messages.iter().map(|id| js::id(id)).collect();
    let result = acl.display(&ids, None);
    if result.len() != ids.len() || result.iter().any(|v| v.get("hidden").is_none()) {
        return Err(invalid());
    }
    Ok(result)
}

fn display(
    view: &Value,
    msg: &Event,
    events: &BTreeMap<String, Event>,
) -> Result<Display, ApiError> {
    let (text, at) = if let Some(id) = view["edit"].as_str() {
        let edit = events.get(id).ok_or_else(invalid)?;
        if edit.field("t") != "edit"
            || edit.body("target") != msg.id
            || edit.body("ch") != msg.body("ch")
            || edit.field("a") != msg.field("a")
        {
            return Err(invalid());
        }
        (edit.body("body"), Some(edit.ts() / 1000))
    } else {
        (msg.body("body"), None)
    };
    let mut choices = BTreeSet::new();
    for reaction in view["reactions"].as_array().ok_or_else(invalid)? {
        choices.insert(reaction["id"].as_str().ok_or_else(invalid)?.to_owned());
    }
    if view["pin"]["on"] == true {
        choices.insert(view["pin"]["id"].as_str().ok_or_else(invalid)?.to_owned());
    }
    Ok(Display {
        shown: view["hidden"].is_null(),
        text: text.to_owned(),
        at,
        choices,
    })
}

fn plan(
    mut replica: engine::Replica,
    changed: String,
    wires: Vec<RowWire>,
) -> Result<Vec<Post>, ApiError> {
    let mut events = BTreeMap::new();
    let mut order = Vec::new();
    let mut messages = Vec::new();
    let mut mapped = BTreeMap::new();
    for (id, wire, message, channel, author, dev, ch) in wires {
        let e = Event::parse(wire)?;
        let checked = rchat_p2p_proto::event2::wire_checks(
            &e.value,
            Some(&replica.room),
            Some(&json!(engine::RULES)),
            true,
        )
        .map_err(|_| invalid())?;
        if checked.id != id
            || e.id != id
            || e.field("L") != "c"
            || e.field("a") != author
            || e.field("dev") != dev
            || e.value["c"]["ch"].as_str() != ch.as_deref()
        {
            return Err(invalid());
        }
        if let Some(local) = message {
            if e.field("t") != "msg" {
                return Err(invalid());
            }
            if let Some(channel) = channel {
                mapped.insert(id.clone(), (local, channel));
                messages.push(id.clone());
            }
        }
        order.push(id.clone());
        if events.insert(id, e).is_some() {
            return Err(invalid());
        }
    }
    let now = evaluate(&replica, &events, &order, &messages)?;
    let last = replica.acl.pop().ok_or_else(invalid)?;
    if last.0 != changed {
        return Err(invalid());
    }
    let prior = evaluate(&replica, &events, &order, &messages)?;
    let mut roots = BTreeMap::new();
    let mut posts = Vec::new();
    for ((event, old), new) in messages.into_iter().zip(prior).zip(now) {
        let (id, channel) = mapped[&event];
        let msg = &events[&event];
        let mut before = display(&old, msg, &events)?;
        let mut after = display(&new, msg, &events)?;
        let thread = if let Some(root) = msg.value["c"].get("thread") {
            let root = root.as_str().ok_or_else(invalid)?;
            let &(root_id, root_channel, was, is) = roots.get(root).ok_or_else(invalid)?;
            if root_channel != channel {
                return Err(invalid());
            }
            before.shown &= was;
            after.shown &= is;
            Some(root_id)
        } else {
            roots.insert(event.clone(), (id, channel, before.shown, after.shown));
            None
        };
        if before.shown != after.shown || (after.shown && before != after) {
            posts.push(Post {
                id,
                event,
                channel,
                thread,
                before,
                after,
            });
        }
    }
    Ok(posts)
}

enum Kind {
    Removed,
    Restored,
    Edited,
}
struct Notice {
    kind: Kind,
    event: String,
    channel: i64,
    id: i64,
    thread: Option<i64>,
}
impl Notice {
    fn new(post: &Post, kind: Kind) -> Self {
        Self {
            kind,
            event: post.event.clone(),
            channel: post.channel,
            id: post.id,
            thread: post.thread,
        }
    }
}

#[derive(Default)]
pub(super) struct Repairs(Vec<(String, Notice)>);
impl Repairs {
    pub(super) async fn notify(self, state: &AppState) {
        for (server, notice) in self.0 {
            let at = At {
                server: Some(server),
                channel_id: Some(notice.channel),
                dm_id: None,
                dm_users: None,
            };
            if matches!(notice.kind, Kind::Removed) {
                state.hub.broadcast(WsEvent::MessageDeleted {
                    at,
                    id: notice.id,
                    thread_root_id: notice.thread,
                    notice: Some(false),
                });
            } else if let Ok(Some(message)) =
                api::messages::load_broadcast(&state.db, notice.id).await
            {
                if matches!(notice.kind, Kind::Edited) {
                    state.hub.broadcast(WsEvent::MessageUpdated {
                        server: at.server,
                        channel_id: at.channel_id,
                        dm_users: Vec::new(),
                        update: Updated::stub(notice.id, message.thread_root_id, message.edited_at),
                    });
                } else {
                    state.hub.broadcast(WsEvent::Message {
                        at,
                        message: Box::new(api::messages::partial_quote(message)),
                    });
                }
            }
        }
    }
}

/// Called while the admission transaction and the server lock are live.
/// A duplicate event exits the receiver before any of these writes.
pub(super) async fn after(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
) -> Result<Repairs, ApiError> {
    let mut repairs = Repairs::default();
    if event.field("L") != "a"
        || !matches!(
            event.field("t"),
            "leave"
                | "ban"
                | "kick"
                | "unban"
                | "timeout"
                | "assign"
                | "revoke"
                | "role_move"
                | "role_del"
                | "role_bits"
                | "chperm"
        )
    {
        return Ok(repairs);
    }
    if event.record.is_none() {
        return Err(invalid());
    }
    // A removal at the end of a device's chain did not race any of its
    // content. Do not walk bulk history on ordinary, ordered departures.
    if matches!(event.field("t"), "leave" | "ban" | "kick" | "revoke") {
        let target = if event.field("t") == "leave" {
            event.field("a")
        } else {
            event.body("to")
        };
        if let Some((dev, stamp)) = event.value["c"]["seen"]
            .as_object()
            .filter(|m| m.len() == 1)
            .and_then(|m| m.iter().next())
            && let Some(seq) = stamp.as_i64()
        {
            let affected = sqlx::query(
                "SELECT 1 FROM fed_room_log WHERE room=$1 AND layer='c' AND author=$2 AND dev=$3 AND seq>$4
                 UNION ALL SELECT 1 FROM fed_room_parked WHERE room=$1 LIMIT 1",
            )
            .bind(&room.id)
            .bind(target)
            .bind(dev)
            .bind(seq)
            .fetch_optional(&mut *tx)
            .await?;
            if affected.is_none() {
                return Ok(repairs);
            }
        }
    }
    let (count, bytes): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),COALESCE(SUM(length(wire)),0) FROM fed_room_log WHERE room=$1 AND layer='c'",
    )
    .bind(&room.id)
    .fetch_one(&mut *tx)
    .await?;
    if count == 0 {
        return Ok(repairs);
    }
    let image = replica(tx, &room.id, None).await?;
    // Rules 6 evaluates ordinary channel rights at the content's signed
    // position. Without any membership denial in this room there is no
    // removal or cut for a later grant or rank change to re-evaluate.
    let image = work(move || {
        let acl = image.restore()?;
        let removed = acl.r.acl.ix.ev.iter().any(|e| {
            matches!(
                &*e.t,
                "kick" | "ban" | "leave" | "revoke" | "admin" | "device_revoke"
            )
        });
        Ok(removed.then_some(image))
    })
    .await?;
    let Some(image) = image else {
        return Ok(repairs);
    };
    if count > MAX_EVENTS || bytes > MAX_BYTES {
        return Err(unavailable(
            "This access change needs a larger verified history replay.",
        ));
    }
    let wires: Vec<RowWire> = sqlx::query_as(
        "SELECT l.event,l.wire,l.message,k.channel,l.author,l.dev,l.ch FROM fed_room_log l
         LEFT JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
         WHERE l.room=$1 AND l.layer='c' ORDER BY l.position LIMIT $2",
    )
    .bind(&room.id)
    .bind(MAX_EVENTS + 1)
    .fetch_all(&mut *tx)
    .await?;
    if wires.len() as i64 != count {
        return Err(invalid());
    }
    let changed = event.id.clone();
    let posts = work(move || plan(image, changed, wires)).await?;
    let mut notices = Vec::new();
    for post in posts.iter().rev().filter(|p| !p.after.shown) {
        notices.extend(rows::park(tx, room, post).await?);
    }
    for post in posts.iter().filter(|p| p.after.shown) {
        if post.before.shown {
            notices.extend(rows::edit(tx, room, post).await?);
        } else {
            notices.extend(rows::restore(tx, room, post).await?);
        }
    }
    for notice in notices {
        if hidden::event_visible(tx, &room.id, &notice.event).await? {
            repairs.0.push((room.server.clone(), notice));
        }
    }
    Ok(repairs)
}
