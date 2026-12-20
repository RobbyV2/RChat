//! The registers members write into a P2P server's content layer and what is read of them:
//! incoming and outgoing webhooks, frames, channel follows and their followers and intake,
//! guest moderation, announcements and visitors. A write that is not read is kept and inert.
//! Each register keeps one signed value per key; the caps apply after that, the oldest writes
//! (the newest for guest moderation) staying.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::bytes::{bytes_of, trim};
use crate::canonical::int_at_least;
use crate::keys::is_key_id;

pub const HOOKS_PER_CHANNEL: usize = 15;
pub const HOOKS_PER_ROOM: usize = 100;
pub const HOOK_NAME_MAX: usize = 80;
/// A post id, as the keeper's instance numbers its posts.
pub const HOOK_POST_MAX: usize = 24;
pub const OUT_HOOKS_PER_ROOM: usize = 10;
pub const OUT_EVENTS: [&str; 9] = [
    "message.created",
    "message.updated",
    "message.deleted",
    "member.joined",
    "member.left",
    "reaction.added",
    "reaction.removed",
    "poll.ended",
    "automation.action",
];
pub const FRAMES_PER_ROOM: usize = 50;
pub const FRAME_ORIGINS_MAX: usize = 20;
pub const FRAME_MODES: [&str; 4] = ["public_read", "public_chat", "read_link", "voice"];
const FRAME_ID_MAX: usize = 64;
const ORIGIN_MAX: usize = 300;
pub const FOLLOWERS_PER_CHANNEL: usize = 1000;
pub const FOLLOWS_PER_CHANNEL: usize = 50;
pub const FOLLOWS_PER_ROOM: usize = 500;
pub const GUEST_MODS_KEPT: usize = 500;
const GUEST_REASON_MAX: usize = 300;
pub const BRIDGES_MAX: usize = 4;
/// The most bytes a register value takes, as JSON.
const VALUE_MAX: usize = 4096;

type Fields = Map<String, Value>;

fn json_len(c: &Fields) -> usize {
    serde_json::to_string(c).map_or(usize::MAX, |t| t.len())
}

fn id_of<const N: usize>(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|t| bytes_of::<N>(t).is_some())
}

fn flag(x: Option<&Value>) -> bool {
    x == Some(&Value::Bool(true))
}

/// `gone` absent or false: a whole value, not a removal.
fn present(c: &Fields) -> bool {
    matches!(c.get("gone"), None | Some(Value::Bool(false)))
}

fn text(c: &Fields, k: &str) -> Option<String> {
    c.get(k).and_then(Value::as_str).map(str::to_string)
}

/// One signed write of a register: the event, its time and its value.
#[derive(Clone, Debug)]
pub struct Write {
    pub id: String,
    pub ts: i64,
    pub c: Fields,
}

fn oldest_first(values: &[Write]) -> Vec<(usize, &Write)> {
    let mut sorted: Vec<(usize, &Write)> = values.iter().enumerate().collect();
    sorted.sort_by(|(_, a), (_, b)| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
    sorted
}

/// The values a register keeps, each by its key and the place of its write in `values`.
pub type Kept = Vec<(String, usize)>;

/// Keeps one value per `key`, the oldest writes first, at most `per_room`, and at most
/// `per_channel(ch)` per channel when given.
fn kept_by(
    values: &[Write],
    key: &str,
    per_room: usize,
    per_channel: Option<&dyn Fn(&str) -> f64>,
) -> Kept {
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut kept: Kept = Vec::new();
    for (at, w) in oldest_first(values) {
        let c = &w.c;
        let (Some(id), true) = (text(c, key), !flag(c.get("gone"))) else {
            continue;
        };
        if let Some(cap) = per_channel {
            let Some(ch) = text(c, "ch") else { continue };
            let n = match counts.iter().position(|(x, _)| *x == ch) {
                Some(n) => n,
                None => {
                    counts.push((ch.clone(), 0));
                    counts.len() - 1
                }
            };
            if counts[n].1 as f64 >= cap(&ch) {
                continue;
            }
            counts[n].1 += 1;
        }
        match kept.iter_mut().find(|(x, _)| *x == id) {
            Some(slot) => slot.1 = at,
            None => kept.push((id, at)),
        }
        if kept.len() == per_room {
            break;
        }
    }
    kept
}

// ----- Incoming webhooks -----

pub fn hook_name(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|n| !trim(n).is_empty() && n.chars().count() <= HOOK_NAME_MAX)
}

fn color(x: &Value) -> bool {
    x.as_str().is_some_and(|c| {
        c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|d| d.is_ascii_hexdigit())
    })
}

/// A `hook` write that is read: a removal (`gone`), or a whole webhook.
pub fn valid_hook(c: &Fields) -> bool {
    if !id_of::<16>(c.get("id")) || !id_of::<8>(c.get("ch")) || json_len(c) > VALUE_MAX {
        return false;
    }
    if flag(c.get("gone")) {
        return true;
    }
    present(c)
        && hook_name(c.get("name"))
        && c.get("keeper").is_some_and(is_key_id)
        && c.get("av").is_none_or(color)
}

/// A webhook a room lists: `{id, name, ch, keeper, av?}`.
pub fn hook_of(c: &Fields) -> Option<Value> {
    if flag(c.get("gone")) || !valid_hook(c) {
        return None;
    }
    let mut h = json!({
        "id": text(c, "id")?, "name": text(c, "name")?, "ch": text(c, "ch")?,
        "keeper": text(c, "keeper")?,
    });
    if let Some(av) = text(c, "av") {
        h["av"] = av.into();
    }
    Some(h)
}

/// The room and channel caps, applied after one signed value per webhook was chosen.
pub fn kept_hooks(values: &[Write]) -> Kept {
    kept_by(
        values,
        "id",
        HOOKS_PER_ROOM,
        Some(&|_| HOOKS_PER_CHANNEL as f64),
    )
}

/// What a message says about the webhook post it carries: the webhook's id and the post's id.
pub fn post_mark(c: &Value) -> Option<Value> {
    let hook = c
        .get("hook")?
        .as_str()
        .filter(|h| bytes_of::<16>(h).is_some())?;
    let hp = c
        .get("hp")?
        .as_str()
        .filter(|p| !p.is_empty() && p.encode_utf16().count() <= HOOK_POST_MAX)?;
    Some(json!({ "hook": hook, "hp": hp }))
}

// ----- Outgoing webhooks -----

fn event_list(x: Option<&Value>) -> bool {
    x.and_then(Value::as_array).is_some_and(|l| {
        !l.is_empty()
            && l.len() <= OUT_EVENTS.len()
            && l.iter()
                .all(|e| e.as_str().is_some_and(|e| e.encode_utf16().count() <= 32))
    })
}

/// A `hook_out` write that is read: a removal (`gone`), or a whole webhook.
pub fn valid_out_hook(c: &Fields) -> bool {
    if !id_of::<16>(c.get("id")) || json_len(c) > VALUE_MAX {
        return false;
    }
    if flag(c.get("gone")) {
        return true;
    }
    present(c)
        && hook_name(c.get("name"))
        && c.get("keeper").is_some_and(is_key_id)
        && event_list(c.get("events"))
}

/// An outgoing webhook a room lists: `{id, name, keeper, events}`. Event names this version
/// does not know are left out, never refused.
pub fn out_hook_of(c: &Fields) -> Option<Value> {
    if flag(c.get("gone")) || !valid_out_hook(c) {
        return None;
    }
    let named: Vec<&Value> = c.get("events")?.as_array()?.iter().collect();
    let events: Vec<&str> = OUT_EVENTS
        .iter()
        .copied()
        .filter(|e| named.contains(&&json!(e)))
        .collect();
    Some(json!({
        "id": text(c, "id")?, "name": text(c, "name")?, "keeper": text(c, "keeper")?,
        "events": events,
    }))
}

pub fn kept_out_hooks(values: &[Write]) -> Kept {
    kept_by(values, "id", OUT_HOOKS_PER_ROOM, None)
}

// ----- Frames -----

fn frame_id(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty() && t.encode_utf16().count() <= FRAME_ID_MAX)
}

/// An HTTP or HTTPS origin without a path, as a browser names a parent page.
pub fn frame_origin(text: &str) -> Option<String> {
    if text.encode_utf16().count() > ORIGIN_MAX {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.path() == "/"
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty)
        && url.username().is_empty()
        && url.password().is_none_or(str::is_empty);
    plain.then(|| url.origin().ascii_serialization())
}

fn origin_list(x: Option<&Value>) -> bool {
    x.and_then(Value::as_array).is_some_and(|l| {
        l.len() <= FRAME_ORIGINS_MAX
            && l.iter()
                .all(|o| o.as_str().and_then(frame_origin).is_some())
    })
}

/// A `frame` write that is read: a removal (`gone`), or a whole frame.
pub fn valid_frame(c: &Fields) -> bool {
    if !frame_id(c.get("id")) || json_len(c) > VALUE_MAX {
        return false;
    }
    if flag(c.get("gone")) {
        return true;
    }
    let mode = c.get("mode").and_then(Value::as_str);
    present(c)
        && frame_id(c.get("ch"))
        && mode.is_some_and(|m| FRAME_MODES.contains(&m))
        && c.get("on").is_some_and(Value::is_boolean)
        && c.get("composer").is_some_and(Value::is_boolean)
        && origin_list(c.get("origins"))
        && c.get("rev").and_then(|r| int_at_least(r, 0)).is_some()
        && (mode != Some("read_link")
            || c.get("origins")
                .and_then(Value::as_array)
                .is_some_and(|o| !o.is_empty()))
}

/// A frame a room lists: `{id, ch, mode, on, composer, origins, rev}`, its origins as a browser
/// names them, once each, in order.
pub fn frame_of(c: &Fields) -> Option<Value> {
    if flag(c.get("gone")) || !valid_frame(c) {
        return None;
    }
    let origins: BTreeSet<String> = c
        .get("origins")?
        .as_array()?
        .iter()
        .filter_map(|o| o.as_str().and_then(frame_origin))
        .collect();
    Some(json!({
        "id": text(c, "id")?, "ch": text(c, "ch")?, "mode": text(c, "mode")?,
        "on": flag(c.get("on")), "composer": flag(c.get("composer")), "origins": origins,
        "rev": c.get("rev")?,
    }))
}

pub fn kept_frames(values: &[Write]) -> Kept {
    kept_by(values, "id", FRAMES_PER_ROOM, None)
}

fn hex_of(t: &str, n: usize) -> bool {
    t.len() == n
        && t.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The links a bridge answered with; entries that do not hold together are left out.
pub fn frame_links_of(raw: &Value) -> Vec<Value> {
    let Some(list) = raw.as_array() else {
        return Vec::new();
    };
    list.iter()
        .take(FRAMES_PER_ROOM)
        .filter_map(|x| {
            let x = x.as_object()?;
            let frame = x.get("frame").filter(|f| frame_id(Some(f)))?;
            let id = x
                .get("id")?
                .as_str()
                .filter(|id| id.strip_prefix('r').is_some_and(|h| hex_of(h, 32)))?;
            let mut link = json!({ "frame": frame, "id": id });
            if let Some(key) = x
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| hex_of(k, 64))
            {
                link["key"] = key.into();
            }
            Some(link)
        })
        .collect()
}

// ----- Channel follows -----

pub fn follow_text(x: Option<&Value>, max: usize) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty() && t.chars().count() <= max)
}

fn follow_key(c: &Fields) -> bool {
    id_of::<16>(c.get("id")) && id_of::<8>(c.get("ch")) && json_len(c) <= VALUE_MAX
}

/// A subscription of a channel to a channel of another server.
pub fn valid_follow(c: &Fields) -> bool {
    follow_key(c)
        && (flag(c.get("gone"))
            || (present(c)
                && id_of::<32>(c.get("src"))
                && id_of::<8>(c.get("sch"))
                && follow_text(c.get("rn"), 96)
                && follow_text(c.get("cn"), 96)
                && c.get("keeper").is_some_and(is_key_id)))
}

/// A follower a source channel lists.
pub fn valid_follower(c: &Fields) -> bool {
    follow_key(c) && (flag(c.get("gone")) || (present(c) && follow_text(c.get("dn"), 96)))
}

pub fn follow_of(c: &Fields) -> Option<Value> {
    if flag(c.get("gone")) || !valid_follow(c) {
        return None;
    }
    let mut out = Map::new();
    for k in ["id", "ch", "src", "sch", "rn", "cn", "keeper"] {
        out.insert(k.to_string(), text(c, k)?.into());
    }
    Some(Value::Object(out))
}

pub fn follower_of(c: &Fields) -> Option<Value> {
    if flag(c.get("gone")) || !valid_follower(c) {
        return None;
    }
    Some(json!({ "id": text(c, "id")?, "ch": text(c, "ch")?, "dn": text(c, "dn")? }))
}

/// The agreed room and channel limits after one signed value per subscription was chosen. On
/// the destination side a channel's own intake limit (`intake`) may lower its cap.
pub fn kept_follows(values: &[Write], source: bool, intake: &dyn Fn(&str) -> Option<f64>) -> Kept {
    let cap = |ch: &str| match source {
        true => FOLLOWERS_PER_CHANNEL as f64,
        false => match intake(ch) {
            Some(n) if n > 0.0 => n.min(FOLLOWS_PER_CHANNEL as f64),
            _ => FOLLOWS_PER_CHANNEL as f64,
        },
    };
    let per_room = match source {
        true => usize::MAX,
        false => FOLLOWS_PER_ROOM,
    };
    kept_by(values, "id", per_room, Some(&cap))
}

/// A channel's intake of follows: who may add one and how many it takes.
pub fn valid_intake(c: &Fields) -> bool {
    if json_len(c) > VALUE_MAX || c.get("gone").is_some_and(|g| !g.is_boolean()) {
        return false;
    }
    if flag(c.get("gone")) {
        return true;
    }
    c.get("members").is_none_or(Value::is_boolean)
        && c.get("max")
            .is_none_or(|m| int_at_least(m, 0).is_some_and(|m| m <= FOLLOWS_PER_CHANNEL as i64))
        && c.get("by")
            .is_none_or(|b| *b == json!("any") || *b == json!("managers"))
}

/// The intake register's value after `change` in channel `ch`.
pub fn intake_content(old: Option<&Fields>, ch: &str, change: &Fields) -> Fields {
    let mut value = old.cloned().unwrap_or_default();
    value.extend(change.clone());
    value.insert("ch".into(), ch.into());
    value.remove("gone");
    if value.get("max") == Some(&Value::Null) {
        value.remove("max");
    }
    value
}

// ----- Guest moderation -----

/// A guest's id in a room: 16 lowercase hex characters, which name nobody.
pub fn is_guest_id(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str).is_some_and(|g| hex_of(g, 16))
}

fn time(x: Option<&Value>) -> bool {
    x.is_none_or(|t| int_at_least(t, 0).is_some())
}

/// A `guest_mod` write that is read: a guest id and well-formed times and reason.
pub fn valid_guest_mod(c: &Fields) -> bool {
    is_guest_id(c.get("g"))
        && json_len(c) <= VALUE_MAX
        && time(c.get("chat_until"))
        && time(c.get("voice_until"))
        && time(c.get("muted_until"))
        && c.get("reason").is_none_or(|r| {
            r.as_str()
                .is_some_and(|r| r.chars().count() <= GUEST_REASON_MAX)
        })
}

/// What a guest's moderation says: `{g, chat_until?, voice_until?, muted_until?, reason?}`.
pub fn guest_mod_of(c: &Fields) -> Option<Value> {
    if !valid_guest_mod(c) {
        return None;
    }
    let mut out = json!({ "g": text(c, "g")? });
    for k in ["chat_until", "voice_until", "muted_until"] {
        if let Some(t) = c.get(k) {
            out[k] = t.clone();
        }
    }
    if let Some(r) = text(c, "reason") {
        out["reason"] = r.into();
    }
    Some(out)
}

/// The room keeps the newest records, one signed value per guest chosen first.
pub fn kept_guest_mods(values: &[Write]) -> Kept {
    let mut sorted: Vec<(usize, &Write)> = values.iter().enumerate().collect();
    sorted.sort_by(|(_, a), (_, b)| b.ts.cmp(&a.ts).then_with(|| b.id.cmp(&a.id)));
    let mut kept: Kept = Vec::new();
    for (at, w) in sorted {
        let Some(g) = text(&w.c, "g") else { continue };
        match kept.iter_mut().find(|(x, _)| *x == g) {
            Some(slot) => slot.1 = at,
            None => kept.push((g, at)),
        }
        if kept.len() == GUEST_MODS_KEPT {
            break;
        }
    }
    kept
}

// ----- Announcements -----

pub fn valid_announcement(c: &Fields) -> bool {
    if json_len(c) > VALUE_MAX || c.get("gone").is_some_and(|g| !g.is_boolean()) {
        return false;
    }
    flag(c.get("gone"))
        || (c.get("on").is_some_and(Value::is_boolean)
            && c.get("auto").is_none_or(Value::is_boolean))
}

/// The announcement register's value after `change` in channel `ch`.
pub fn announcement_content(old: Option<&Fields>, ch: &str, change: &Fields) -> Fields {
    let mut value = Fields::new();
    value.insert("on".into(), false.into());
    value.extend(old.cloned().unwrap_or_default());
    value.extend(change.clone());
    value.insert("ch".into(), ch.into());
    value.remove("gone");
    if change.get("on") == Some(&Value::Bool(false)) {
        value.insert("auto".into(), false.into());
    }
    value
}

// ----- Visitors -----

/// Who outside a room may see or join in it: `{bridges, read, chat, voice, members}`. A register
/// nobody wrote, or a malformed field, leaves that field off.
pub fn parse_visitors(raw: &Value) -> Value {
    let Some(v) = raw.as_object() else {
        return json!({
            "bridges": [], "read": false, "chat": false, "voice": false, "members": true,
        });
    };
    let bridges: Vec<&str> = match v.get("bridges").and_then(Value::as_array) {
        Some(l) if l.len() <= BRIDGES_MAX && l.iter().all(is_key_id) => {
            let mut out: Vec<&str> = Vec::new();
            for ik in l.iter().filter_map(Value::as_str) {
                if !out.contains(&ik) {
                    out.push(ik);
                }
            }
            out
        }
        _ => Vec::new(),
    };
    json!({
        "bridges": bridges, "read": flag(v.get("read")), "chat": flag(v.get("chat")),
        "voice": flag(v.get("voice")), "members": v.get("members") != Some(&Value::Bool(false)),
    })
}

/// The register's content after `change` (flags, and `publish`/`unpublish` of a bridge), with
/// the fields it does not change; none when the change lists more bridges than a room may.
pub fn visitors_content(current: Option<&Fields>, change: &Fields) -> Option<Fields> {
    let now = parse_visitors(&current.map_or(Value::Null, |c| Value::Object(c.clone())));
    let (publish, unpublish) = (change.get("publish"), change.get("unpublish"));
    let mut bridges: Vec<Value> = now["bridges"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|ik| Some(ik) != unpublish && Some(ik) != publish)
        .collect();
    if let Some(p) = publish {
        bridges.push(p.clone());
    }
    if bridges.len() > BRIDGES_MAX {
        return None;
    }
    let mut out = current.cloned().unwrap_or_default();
    out.insert("bridges".into(), Value::Array(bridges));
    for k in ["read", "chat", "voice", "members"] {
        let v = change.get(k).filter(|v| !v.is_null()).unwrap_or(&now[k]);
        out.insert(k.into(), v.clone());
    }
    Some(out)
}
