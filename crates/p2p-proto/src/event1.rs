//! Format v1 (direct messages): signed room events. The hashed core links the event into its
//! room's DAG and binds the content through `ch`; the content sits outside the core, so a
//! redaction can drop it and the event stays verifiable.
//!
//! Fields this version doesn't know are kept (they are signed and hashed) but never read, and an
//! event of a type it doesn't know is checked, stored and synced like any other but never shown.

use rchat_crypto::hash::sha256;
use serde_json::{Value, json};

use crate::bytes::{b64u, bytes_of};
use crate::canonical::{canonical, int_at_least};
use crate::content::{
    CORE, DEPTH, FUTURE_MS, LATE_MS, PREV, TARGETED, check_content, content_hash, content_max,
    is_event_id, is_type_name, size_of,
};
use crate::keys::{KeyPair, is_key_id, key_bytes, sign, verify};

pub const TAG_EVENT: &str = "rchat-p2p-ev1\0";
pub const TAG_SIG: &str = "rchat-p2p-sig1\0";

/// Why a check refused an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Shape,
    Size,
    Room,
    Sender,
    Device,
    Revoked,
    Signature,
    Content,
    Prev,
    Depth,
    Auth,
    Newer,
}

impl Invalid {
    pub fn name(self) -> &'static str {
        match self {
            Invalid::Shape => "shape",
            Invalid::Size => "size",
            Invalid::Room => "room",
            Invalid::Sender => "sender",
            Invalid::Device => "device",
            Invalid::Revoked => "revoked",
            Invalid::Signature => "signature",
            Invalid::Content => "content",
            Invalid::Prev => "prev",
            Invalid::Depth => "depth",
            Invalid::Auth => "auth",
            Invalid::Newer => "newer",
        }
    }
}

/// The id bytes of a core: the SHA-256 of the tag and its canonical JSON.
pub fn event_id_bytes(core: &Value) -> Option<[u8; 32]> {
    let text = canonical(core)?;
    Some(sha256(&[TAG_EVENT.as_bytes(), text.as_bytes()].concat()))
}

pub fn event_id(core: &Value) -> Option<String> {
    event_id_bytes(core).map(|b| b64u(&b))
}

fn sig_input(id: &[u8; 32]) -> Vec<u8> {
    [TAG_SIG.as_bytes(), id].concat()
}

/// Signs a new event by `dk` of identity `ik`. `prev` are the room heads (deepest first),
/// `depth` one more than theirs. Gives the id and the wire.
#[allow(clippy::too_many_arguments)]
pub fn build_event(
    ik: &KeyPair,
    dk: &KeyPair,
    room: &str,
    kind: &str,
    content: &Value,
    prev: &[String],
    depth: i64,
    ts: i64,
) -> Option<(String, Value)> {
    let prev: Vec<&String> = prev.iter().take(PREV).collect();
    let core = json!({
        "v": 1, "room": room, "type": kind, "sender": ik.id(), "dev": dk.id(), "ts": ts,
        "depth": depth, "prev": prev, "ch": content_hash(content)?,
    });
    let id = event_id_bytes(&core)?;
    let sig = b64u(&sign(&dk.sk, &sig_input(&id)));
    Some((b64u(&id), json!({ "ev": core, "c": content, "sig": sig })))
}

/// The event an edit, redaction, reaction or pin is about. Decided by the type, so a field
/// named `target` that a newer version adds to another type is never read as one.
pub fn target_of(kind: &str, c: &Value) -> Option<String> {
    let about = kind == "line_react" || TARGETED.contains(&kind);
    match about {
        true => c.get("target").and_then(Value::as_str).map(str::to_string),
        false => None,
    }
}

fn is_core(x: &Value) -> bool {
    let Some(m) = x.as_object() else {
        return false;
    };
    let keys = [
        "v", "room", "type", "sender", "dev", "ts", "depth", "prev", "ch",
    ];
    if !keys.iter().all(|k| m.contains_key(*k)) {
        return false;
    }
    let digest = |k: &str| m[k].as_str().is_some_and(|t| bytes_of::<32>(t).is_some());
    crate::canonical::is_int(&m["v"], 1)
        && digest("room")
        && is_type_name(&m["type"])
        && is_key_id(&m["sender"])
        && is_key_id(&m["dev"])
        && int_at_least(&m["ts"], 0).is_some()
        && int_at_least(&m["depth"], 0).is_some_and(|d| d < DEPTH)
        && m["prev"].is_array()
        && digest("ch")
}

/// What a room says of who may write in it: its id, the two identities of a DM, and for the
/// sender the device certificates and revocations it holds.
pub struct RoomAuth<'a> {
    pub room: &'a str,
    pub members: Option<&'a [String]>,
    pub certs: &'a [Value],
    pub revocations: &'a [Value],
    /// Whether the room knows the sender's devices at all.
    pub known: bool,
}

/// A checked event: its id, and whether its device has since been revoked with a time after
/// the event (`revoked`). The signature alone can't tell that from a backdated event made with
/// a stolen key, so the caller keeps it only when it is already stored or a good device of the
/// sender vouches for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub id: String,
    pub revoked: bool,
}

/// The core of an event, when the event is `{ev, c, sig}`.
pub fn sender_of(raw: &Value) -> Option<&str> {
    raw.get("ev")?.get("sender")?.as_str()
}

/// Signature, schema, sizes and membership: everything that needs no other event. Content may
/// be null (redacted elsewhere). Prev ids are checked for shape and count; depth against known
/// prevs happens when it is stored.
pub fn validate(raw: &Value, auth: &RoomAuth) -> Result<Checked, Invalid> {
    let Some(w) = raw.as_object() else {
        return Err(Invalid::Shape);
    };
    if !["ev", "c", "sig"].iter().all(|k| w.contains_key(*k)) {
        return Err(Invalid::Shape);
    }
    let (ev, c, sig) = (&w["ev"], &w["c"], &w["sig"]);
    if newer_event(ev) {
        return Err(Invalid::Newer);
    }
    if !is_core(ev) {
        return Err(Invalid::Shape);
    }
    let over = |x: &Value, max: usize| size_of(x).is_none_or(|n| n > max);
    if over(ev, CORE) || (!c.is_null() && over(c, content_max(c))) {
        return Err(Invalid::Size);
    }
    if ev["room"] != json!(auth.room) {
        return Err(Invalid::Room);
    }
    let prev = ev["prev"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut seen: Vec<&Value> = Vec::new();
    let unique = prev.iter().all(|p| {
        let fresh = !seen.contains(&p);
        seen.push(p);
        fresh
    });
    let depth0 = crate::canonical::is_int(&ev["depth"], 0);
    if prev.len() > PREV || !unique || !prev.iter().all(is_event_id) || prev.is_empty() != depth0 {
        return Err(Invalid::Prev);
    }
    let sender = ev["sender"].as_str().unwrap_or("");
    let dev = ev["dev"].as_str().unwrap_or("");
    if auth.members.is_some_and(|m| !m.iter().any(|x| x == sender)) {
        return Err(Invalid::Sender);
    }
    // A revocation is signed by the identity, so it also proves the device was one of its own
    // (its cert is dropped once it is revoked).
    let named = |r: &Value| r["dk"] == json!(dev) && r["ik"] == json!(sender);
    let rev = auth.revocations.iter().find(|r| named(r));
    if !auth.known || (rev.is_none() && !auth.certs.iter().any(named)) {
        return Err(Invalid::Device);
    }
    if let Some(rev) = rev {
        let ts = int_at_least(&ev["ts"], 0).unwrap_or(0);
        if rev["revoked_at"].as_i64().is_some_and(|at| ts > at) {
            return Err(Invalid::Revoked);
        }
    }
    let id = event_id_bytes(ev).ok_or(Invalid::Shape)?;
    let s = sig.as_str().and_then(bytes_of::<64>);
    let pk = key_bytes(dev);
    match (s, pk) {
        (Some(s), Some(pk)) if verify(&pk, &sig_input(&id), &s) => {}
        _ => return Err(Invalid::Signature),
    }
    if !c.is_null()
        && (!check_content(ev["type"].as_str().unwrap_or(""), c)
            || content_hash(c).as_deref() != ev["ch"].as_str())
    {
        return Err(Invalid::Content);
    }
    Ok(Checked {
        id: b64u(&id),
        revoked: rev.is_some(),
    })
}

/// The id an event claims, when its core is well formed (so a refused event isn't asked for
/// again).
pub fn claimed_id(raw: &Value) -> Option<String> {
    let ev = raw.get("ev").filter(|ev| is_core(ev))?;
    event_id(ev)
}

/// Rules that need the target event, checked when both are known. A DM has two members and no
/// roles: edits and redactions only by the target's sender. A distinct kind for reactions on
/// shared lines lets peers that only read reactions on posts keep these as opaque events.
pub fn authorize_target(ev: &Value, target: Option<&Value>) -> bool {
    let Some(target) = target else { return true };
    let t = &target["ev"];
    let kind = ev["type"].as_str().unwrap_or("");
    let t_kind = t["type"].as_str().unwrap_or("");
    match kind {
        "msg" | "move" | "call" => true,
        "edit" => {
            let forwarded = target["c"].get("fwd").is_some_and(truthy);
            t_kind == "msg" && t["sender"] == ev["sender"] && !forwarded
        }
        "redact" => t["sender"] == ev["sender"],
        "line_react" => matches!(t_kind, "call" | "store" | "pin"),
        "react" | "pin" => t_kind == "msg",
        _ => true,
    }
}

fn truthy(x: &Value) -> bool {
    match x {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(t) => !t.is_empty(),
        _ => true,
    }
}

/// Display time: the sender's clock, at most [`FUTURE_MS`] ahead of when we got it, and never
/// before its parents.
pub fn eff_ts_of(ts: i64, received_at: i64, prev_eff_ts: &[i64]) -> i64 {
    let own = ts.min(received_at + FUTURE_MS);
    prev_eff_ts.iter().copied().fold(own.max(0), i64::max)
}

pub fn sort_key_of(eff_ts: i64, depth: i64, id: &str) -> String {
    format!("{eff_ts:016}.{depth:013}.{id}")
}

pub fn is_late(eff_ts: i64, received_at: i64) -> bool {
    received_at - eff_ts > LATE_MS
}

/// The newest event format this version reads.
const VERSION_MAX: i64 = 2;

/// Whether `ev`, the head of an event, is of a kind this version does not know: a newer format,
/// or a v2 event of an unknown layer. Such an event is dropped without a strike.
pub fn newer_event(ev: &Value) -> bool {
    let Some(m) = ev.as_object() else {
        return false;
    };
    let v = m.get("v");
    let newer_v = v
        .and_then(Value::as_f64)
        .is_some_and(|v| v.fract() == 0.0 && v > VERSION_MAX as f64);
    let v2 = v.is_some_and(|v| crate::canonical::is_int(v, 2));
    let odd_layer = m
        .get("L")
        .and_then(Value::as_str)
        .is_some_and(|l| l != "a" && l != "c");
    newer_v || (v2 && odd_layer)
}

/// The refusals that say the sender spoke for a room, member or device it may not.
const UNENTITLED: [&str; 6] = ["room", "sender", "device", "revoked", "auth", "server"];

/// The refusal of an event a validator turned down for `why`: `{ok, later, id, newer?,
/// unentitled?}`.
pub fn refused_for(why: &str, id: Option<&str>) -> Value {
    let mut out = json!({ "ok": false, "later": false, "id": id });
    match why {
        "newer" => out["newer"] = true.into(),
        _ => out["unentitled"] = UNENTITLED.contains(&why).into(),
    }
    out
}
