//! The content of room events, as both formats carry it (v1 in DMs, v2 in P2P servers): its
//! kinds, size limits and checks.
//!
//! `move` is written by a new device right after a device move, on top of the room heads it
//! brought along, so the old device's events before the move stay vouched for. `call` is the log
//! row of a call, written by the caller once it is over. `purge` deletes many messages at once.

use rchat_crypto::hash::sha256;
use serde_json::{Map, Value, json};

use crate::bytes::{b64u, bytes_of, from_b64u, trim};
use crate::canonical::{canonical, int_at_least};
use crate::keys::is_key_id;

pub const POLL_EVENTS: [&str; 3] = ["ballot", "poll_state", "poll_opt"];

/// The content kinds about another event (`target`).
pub const TARGETED: [&str; 8] = [
    "edit",
    "redact",
    "react",
    "pin",
    "unembed",
    "ballot",
    "poll_state",
    "poll_opt",
];

pub const CALL_OUTCOMES: [&str; 3] = ["ended", "missed", "declined"];

pub const CORE: usize = 2048;
pub const CONTENT: usize = 16 * 1024;
pub const BODY: usize = 4000;
pub const PREV: usize = 10;
pub const MENTIONS: usize = 20;
pub const NAME: usize = 64;
/// Files per message, and the content size a message with files may reach (thumbnails).
pub const ATT: usize = 50;
pub const ATT_CONTENT: usize = 64 * 1024;
pub const ATT_NAME: usize = 255;
pub const ATT_NAME_BYTES: usize = 1024;
pub const MIME: usize = 127;
pub const THUMB: usize = 6 * 1024;
pub const DIMS: i64 = 100_000;
/// Events shown more than this before they arrived get the "arrived later" marker.
pub const LATE_MS: i64 = 60_000;
/// A sender's clock may run at most this far ahead.
pub const FUTURE_MS: i64 = 5 * 60_000;
pub const DEPTH: i64 = 1 << 40;
/// The longest call a log row may claim (seconds).
pub const CALL_DUR: i64 = 7 * 24 * 60 * 60;

pub const ID_LEN: usize = 32;
/// Calls are named by 16 random bytes.
pub const CALL_ID_LEN: usize = 16;

/// The block size files are hashed in.
pub const BLOCK: u64 = 1024 * 1024;
/// The root hash of an empty file.
pub const EMPTY_ROOT: &str = "JIWYWrg2GHFUC4uIw8s10CCw-4Je33bXK9jAHeuhmK4";

pub fn block_count(size: u64) -> u64 {
    size.div_ceil(BLOCK)
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

fn text(x: &Value) -> Option<&str> {
    x.as_str()
}

fn whole(x: &Value, min: i64) -> Option<i64> {
    int_at_least(x, min)
}

/// A type name a newer version may use.
pub fn is_type_name(x: &Value) -> bool {
    let Some(s) = x.as_str() else { return false };
    let mut cs = s.chars();
    cs.next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 32
        && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub fn is_event_id(x: &Value) -> bool {
    x.as_str().is_some_and(|t| bytes_of::<ID_LEN>(t).is_some())
}

pub fn is_call_id(x: &Value) -> bool {
    x.as_str()
        .is_some_and(|t| bytes_of::<CALL_ID_LEN>(t).is_some())
}

/// A channel or role id of a P2P server: 8 bytes.
pub fn is_short_id(x: &Value) -> bool {
    x.as_str().is_some_and(|t| bytes_of::<8>(t).is_some())
}

/// The digest of a content, over its canonical JSON.
pub fn content_hash(c: &Value) -> Option<String> {
    canonical(c).map(|t| b64u(&sha256(t.as_bytes())))
}

/// The canonical size of a value; none when it has no canonical form.
pub fn size_of(x: &Value) -> Option<usize> {
    canonical(x).map(|t| t.len())
}

fn fits(x: &Value) -> bool {
    size_of(x).is_some_and(|n| n <= content_max(x))
}

/// Whether a reply pings the author of the message it answers: unless its sender turned that
/// off.
pub fn reply_pings(c: &Value) -> bool {
    c.get("noping") != Some(&Value::Bool(true))
}

/// The card a `card_rm` removes, read only when shown.
pub fn removed_card_key(c: &Value) -> Option<&str> {
    c.get("key").filter(|k| is_event_id(k)).and_then(text)
}

/// Whether an edit only hides or shows the link previews, read only when shown.
pub fn preview_hidden(c: &Value) -> Option<bool> {
    c.get("noemb").and_then(Value::as_bool)
}

fn is_dim(x: Option<&Value>) -> bool {
    x.is_none_or(|x| whole(x, 1).is_some_and(|n| n <= DIMS))
}

/// A file in a message: its root hash over the block hashes, its size and block count, and what
/// the sender says about it.
pub fn is_attachment(x: &Value) -> bool {
    let Some(a) = x.as_object() else { return false };
    if !["h", "size", "blocks", "name", "mime"]
        .iter()
        .all(|k| a.contains_key(*k))
    {
        return false;
    }
    if let Some(thumb) = a.get("thumb") {
        let len = thumb.as_str().and_then(from_b64u).map(|b| b.len());
        if !len.is_some_and(|n| n > 0 && n <= THUMB) {
            return false;
        }
    }
    let h = a["h"].as_str().filter(|h| bytes_of::<32>(h).is_some());
    let size = whole(&a["size"], 0);
    let blocks = whole(&a["blocks"], 0);
    let name = text(&a["name"]);
    let mime = text(&a["mime"]);
    let (Some(h), Some(size), Some(blocks), Some(name), Some(mime)) = (h, size, blocks, name, mime)
    else {
        return false;
    };
    (size > 0 || h == EMPTY_ROOT)
        && blocks as u64 == block_count(size as u64)
        && !trim(name).is_empty()
        && chars(name) <= ATT_NAME
        && name.len() <= ATT_NAME_BYTES
        && mime.encode_utf16().count() <= MIME
        && mime.bytes().all(|b| (0x21..=0x7e).contains(&b))
        && a.get("spoiler").is_none_or(|s| *s == Value::Bool(true))
        && is_dim(a.get("w"))
        && is_dim(a.get("h_px"))
        && a.get("dur").is_none_or(|d| whole(d, 0).is_some())
}

fn is_atts(x: &Value) -> bool {
    let Some(list) = x.as_array() else {
        return false;
    };
    let mut seen: Vec<&Value> = Vec::new();
    !list.is_empty()
        && list.len() <= ATT
        && list.iter().all(|a| {
            let fresh = is_attachment(a) && !seen.contains(&&a["h"]);
            seen.push(&a["h"]);
            fresh
        })
}

fn is_body(x: &Value) -> bool {
    x.as_str().is_some_and(|b| chars(b) <= BODY)
}

fn is_fwd(x: &Value) -> bool {
    let Some(f) = x.as_object() else { return false };
    ["name", "ts", "body"].iter().all(|k| f.contains_key(*k))
        && text(&f["name"]).is_some_and(|n| chars(n) <= NAME)
        && whole(&f["ts"], 0).is_some()
        && is_body(&f["body"])
        && f.get("att").is_none_or(is_atts)
}

fn place_name(x: Option<&Value>) -> Value {
    match x.and_then(Value::as_str) {
        Some(n) if !trim(n).is_empty() && chars(n) <= NAME => n.into(),
        _ => Value::Null,
    }
}

/// What a forwarded copy says of where it is from and of its original, each part null when it
/// is missing or malformed: `{ev, dm, rn, cn, ts, body, atts}`. Read without a strike.
pub fn read_fwd_src(fwd: &Value) -> Value {
    let empty = Map::new();
    let f = fwd.as_object().unwrap_or(&empty);
    let src = f.get("src").and_then(Value::as_object).unwrap_or(&empty);
    let dm = src.get("dm") == Some(&Value::Bool(true));
    let atts = match f.get("att") {
        None => json!([]),
        Some(Value::Array(list)) if list.iter().all(is_attachment) => Value::Array(list.clone()),
        Some(_) => Value::Null,
    };
    json!({
        "ev": f.get("ev").filter(|e| is_event_id(e)).cloned().unwrap_or(Value::Null),
        "dm": dm,
        "rn": if dm { Value::Null } else { place_name(src.get("rn")) },
        "cn": if dm { Value::Null } else { place_name(src.get("cn")) },
        "ts": f.get("ts").and_then(|t| whole(t, 0)).unwrap_or(0),
        "body": f.get("body").and_then(Value::as_str).unwrap_or(""),
        "atts": atts,
    })
}

/// A message forwarding a copy: when it would be too big, it leaves out where the copy is from,
/// then the original's event id.
pub fn fit_forward(c: Value) -> Value {
    let mut out = c;
    for drop in ["src", "ev"] {
        if !out.get("fwd").is_some_and(Value::is_object) || fits(&out) {
            return out;
        }
        if let Some(fwd) = out.get_mut("fwd").and_then(Value::as_object_mut) {
            fwd.remove(drop);
        }
    }
    out
}

fn hashes(list: Option<&Value>) -> impl Iterator<Item = &str> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("h").and_then(Value::as_str))
}

/// Root hashes of the files a message carries, its own and forwarded ones.
pub fn atts_of(c: &Value) -> Vec<String> {
    let Some(m) = c.as_object() else {
        return Vec::new();
    };
    if !m.contains_key("body") || m.contains_key("target") {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let own = hashes(m.get("att"));
    let forwarded = hashes(m.get("fwd").and_then(|f| f.get("att")));
    for h in own.chain(forwarded) {
        if !out.iter().any(|x| x == h) {
            out.push(h.to_string());
        }
    }
    out
}

/// The files a delivered copy carries with its original, read without a strike.
pub fn copy_files(c: &Value) -> Vec<Value> {
    match c.get("att") {
        Some(att) if is_atts(att) => att.as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Root hashes of the files an event of `kind` carries: a message's own and forwarded files,
/// and a delivered copy's files, which its receiving room serves.
pub fn files_of(kind: &str, c: &Value) -> Vec<String> {
    match kind {
        "msg" => atts_of(c),
        "fcopy" => copy_files(c)
            .iter()
            .filter_map(|a| a["h"].as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_mentions(x: &Value) -> bool {
    let Some(list) = x.as_array() else {
        return false;
    };
    let mut seen: Vec<&Value> = Vec::new();
    list.len() <= MENTIONS
        && list.iter().all(|m| {
            let fresh = is_key_id(m) && !seen.contains(&m);
            seen.push(m);
            fresh
        })
}

fn opt(c: &Map<String, Value>, key: &str, ok: impl Fn(&Value) -> bool) -> bool {
    c.get(key).is_none_or(ok)
}

/// Whether `c` is content of kind `kind`. A kind this version doesn't know takes any object.
pub fn check_content(kind: &str, c: &Value) -> bool {
    let Some(m) = c.as_object() else {
        return false;
    };
    let target = || m.get("target").is_some_and(is_event_id);
    let on = || m.get("on").is_some_and(Value::is_boolean);
    match kind {
        "msg" => {
            let Some(body) = m.get("body") else {
                return false;
            };
            is_body(body)
                && opt(m, "ch", is_short_id)
                && opt(m, "everyone", |e| *e == Value::Bool(true))
                && opt(m, "reply", is_event_id)
                && opt(m, "thread", is_event_id)
                && opt(m, "mentions", is_mentions)
                && opt(m, "fwd", is_fwd)
                && opt(m, "att", |a| !m.contains_key("fwd") && is_atts(a))
                && (!trim(body.as_str().unwrap_or("")).is_empty()
                    || m.contains_key("fwd")
                    || m.contains_key("att"))
        }
        "edit" => {
            target()
                && m.get("body")
                    .is_some_and(|b| is_body(b) && !trim(b.as_str().unwrap_or("")).is_empty())
        }
        "redact" => target(),
        "line_react" | "react" => {
            target()
                && m.get("key")
                    .and_then(Value::as_str)
                    .is_some_and(|k| !k.is_empty())
                && on()
        }
        "pin" => target() && on(),
        "move" => true,
        "call" => {
            m.get("id").is_some_and(is_call_id)
                && m.get("video").is_some_and(Value::is_boolean)
                && m.get("outcome").is_some_and(is_type_name)
                && (m.get("outcome") != Some(&json!("ended"))
                    || m.get("dur")
                        .and_then(|d| whole(d, 0))
                        .is_some_and(|d| d <= CALL_DUR))
        }
        _ => true,
    }
}

/// Messages with files may be larger (names and thumbnails); everything else stays small.
pub fn content_max(c: &Value) -> usize {
    let files = c.get("att").is_some_and(Value::is_array)
        || c.get("fwd")
            .and_then(|f| f.get("att"))
            .is_some_and(Value::is_array);
    match files {
        true => ATT_CONTENT,
        false => CONTENT,
    }
}

/// Drops thumbnails until the content fits, the link previews' first and then the files', each
/// from the last one back, and then the previews themselves; none when it still can't.
pub fn fit_content(c: Value) -> Option<Value> {
    if fits(&c) {
        return Some(c);
    }
    let mut out = c;
    if let Some(prev) = out.get("prev").and_then(Value::as_array).cloned() {
        let mut prev = prev;
        for i in (0..prev.len()).rev() {
            out["prev"] = Value::Array(prev.clone());
            if fits(&out) {
                break;
            }
            if let Some(p) = prev[i].as_object_mut() {
                for k in ["thumb", "w", "h"] {
                    p.remove(k);
                }
            }
        }
        out["prev"] = Value::Array(prev.clone());
        while !prev.is_empty() && !fits(&out) {
            prev.pop();
            out["prev"] = Value::Array(prev.clone());
        }
        if prev.is_empty()
            && let Some(o) = out.as_object_mut()
        {
            o.remove("prev");
        }
    }
    let has_att = out
        .get("att")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if !fits(&out) && has_att {
        let len = out["att"].as_array().map_or(0, Vec::len);
        for i in (0..len).rev() {
            if fits(&out) {
                break;
            }
            if let Some(a) = out["att"][i].as_object_mut() {
                a.remove("thumb");
            }
        }
    }
    fits(&out).then_some(out)
}
