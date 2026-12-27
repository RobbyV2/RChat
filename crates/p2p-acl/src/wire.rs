//! Checked v2 wires as the room engine reads them: ACL and content events, the claims a
//! delivered follow copy or edit carries (a receiving room authenticates the original message
//! without holding the source room), and the fields of content that admission and visibility
//! read (the rest stays in storage).

use std::rc::Rc;

use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::b64u;
use rchat_p2p_proto::canonical::canonical;
use rchat_p2p_proto::content::{content_max, is_event_id, size_of};
use rchat_p2p_proto::event2::{acl_ev_of, content_ev_of, wire_checks};
use rchat_p2p_proto::keys::is_key_id;
use rchat_p2p_proto::purge::read_purge;
use rchat_p2p_proto::registers::{follow_text, post_mark, valid_announcement};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::binding::{device_cert_ok, genesis_srv};
use crate::follow::{CopyClaim, EditClaim};
use crate::js::{self, Content, Id};
use crate::rules::AclEv;
use crate::switches::parts_of;
use crate::visibility::ContentEv;

fn id_of(v: &Value) -> Id {
    js::id(v.as_str().unwrap_or(""))
}

fn ids(v: Option<&Value>) -> Vec<Id> {
    v.and_then(Value::as_array)
        .map(|l| l.iter().map(id_of).collect())
        .unwrap_or_default()
}

fn int(v: &Value) -> i64 {
    v.as_f64().map_or(0, |n| n as i64)
}

/// An ACL event as the engine reads it, from its fields as `acl_ev_of` gives them.
pub fn acl_event_of(v: &Value) -> AclEv {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(js::id);
    AclEv {
        id: s("id").unwrap_or_else(js::blank),
        t: s("t").unwrap_or_else(js::blank),
        a: s("a").unwrap_or_else(js::blank),
        relay: s("relay"),
        dev: s("dev").unwrap_or_else(js::blank),
        seq: int(&v["seq"]),
        ap: ids(v.get("ap")),
        aprev: s("aprev"),
        iprev: s("iprev"),
        ts: int(&v["ts"]),
        c: Rc::new(
            v.get("c")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        ),
        ikh: s("ikh"),
    }
}

/// A content event as admission and visibility read it, from its fields as `content_ev_of`
/// gives them (or as stored).
pub fn content_event_of(v: &Value) -> ContentEv {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(js::id);
    let mut content = v.get("c").and_then(Value::as_object).cloned();
    // The browser stores its compact projection beside c. Peer wires never
    // supply this field: content_ev_of constructs the outer object.
    if let (Some(c), Some(forum)) = (&mut content, v.get("forum")) {
        match forum.get("kind").and_then(Value::as_str) {
            Some("root") => {
                for (name, key) in [("title", "title"), ("type", "ptype"), ("tags", "tags")] {
                    if let Some(value) = forum.get(name).filter(|v| !v.is_null()) {
                        c.insert(key.into(), value.clone());
                    }
                }
                if forum["closed"] == true {
                    c.insert("allow_replies".into(), json!(false));
                }
                for name in ["text", "link", "attachment", "media"] {
                    if let Some(value) = forum["has"][name].as_bool() {
                        c.insert(format!("forum_{name}"), json!(value));
                    }
                }
            }
            Some("fpost") => {
                let mut fields = Content::new();
                for change in forum["changes"].as_array().into_iter().flatten().take(12) {
                    if let Some(key) = change["field"].as_str() {
                        fields.insert(key.to_owned(), change["value"].clone());
                    }
                }
                c.insert("f".into(), Value::Object(fields));
            }
            Some("edit" | "wedit") => {
                c.insert("forum_text".into(), json!(true));
            }
            Some("vote") => {
                c.insert("val".into(), forum["value"].clone());
            }
            _ => {}
        }
        if let Some(v) = forum.get("v") {
            c.insert("v".into(), v.clone());
        }
    }
    ContentEv {
        id: s("id").unwrap_or_else(js::blank),
        t: s("t").unwrap_or_else(js::blank),
        a: s("a").unwrap_or_else(js::blank),
        dev: s("dev").unwrap_or_else(js::blank),
        seq: int(&v["seq"]),
        ap: ids(v.get("ap")),
        cprev: s("cprev"),
        prev: v.get("prev").map(|p| ids(Some(p))),
        // The worker's compact load format carries previously authenticated claims.
        // Raw peer input always passes through content_ev_of, which copies neither field.
        copy: v.get("copy").and_then(|c| CopyClaim::deserialize(c).ok()),
        follow_edit: v
            .get("followEdit")
            .and_then(|c| EditClaim::deserialize(c).ok()),
        ts: int(&v["ts"]),
        c: content,
        ikh: s("ikh"),
        parts: v.get("parts").and_then(Value::as_array).map(|l| {
            l.iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect()
        }),
    }
}

/// A validated v2 ACL event, with its id.
pub fn acl_ev(id: &str, w: &Value) -> AclEv {
    acl_event_of(&acl_ev_of(id, w))
}

/// A validated v2 content event, with its id.
pub fn content_ev(id: &str, w: &Value) -> ContentEv {
    let mut event = content_event_of(&content_ev_of(id, w));
    // Presence flags are computed locally. Never accept them from a peer.
    if let Some(c) = &mut event.c {
        for flag in [
            "forum_text",
            "forum_link",
            "forum_media",
            "forum_attachment",
        ] {
            c.remove(flag);
        }
    }
    event
}

/// A wire whose schema, sizes, id and signatures check, as server `srv`'s (none: a genesis on
/// its own).
fn checked<'w>(raw: &'w Value, srv: Option<&str>) -> Option<(String, &'w Value)> {
    wire_checks(raw, srv, None, true).ok().map(|c| (c.id, raw))
}

fn record(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

/// Whether the device that signed `wire` is certified by its identity in `room`, by `proof`: the
/// genesis bundle naming it, or a device certificate under the identity's primary key (after the
/// rotations the proof carries).
pub fn certified(wire: &Value, room: &str, proof: Option<&Value>) -> bool {
    let Some(proof) = record(proof) else {
        return false;
    };
    let Some(iprev) = proof.get("iprev").and_then(Value::as_str) else {
        return false;
    };
    if !iprev.is_empty() && !is_event_id(&json!(iprev)) {
        return false;
    }
    let ev = &wire["ev"];
    let (Some(a), Some(dev)) = (ev["a"].as_str(), ev["dev"].as_str()) else {
        return false;
    };
    if let Some(genesis) = proof.get("genesis") {
        if !iprev.is_empty() || proof.contains_key("rot") {
            return false;
        }
        let Some((gid, g)) = checked(genesis, None) else {
            return false;
        };
        let Some(gc) = g["c"].as_object() else {
            return false;
        };
        let Some(owners) = gc.get("owners").and_then(Value::as_array) else {
            return false;
        };
        if gid != room || g["ev"]["t"] != json!("genesis") || g["ev"]["L"] != json!("a") {
            return false;
        }
        let named = owners.iter().any(|o| {
            o.get("ik").and_then(Value::as_str) == Some(a)
                && o.get("dk").and_then(Value::as_str) == Some(dev)
                && o.get("dcert") == proof.get("dcert")
        });
        return named
            && genesis_srv(gc)
                .is_some_and(|srv| device_cert_ok(a, &srv, a, dev, "", proof.get("dcert")));
    }
    let mut primary = a.to_string();
    if let Some(rot) = proof.get("rot") {
        let Some(rot) = rot.as_array().filter(|l| !l.is_empty() && l.len() <= 4) else {
            return false;
        };
        let mut previous = -1.0;
        for raw in rot {
            let Some((_, w)) = checked(raw, Some(room)) else {
                return false;
            };
            let ts = w["ev"]["ts"].as_f64().unwrap_or(f64::NAN);
            let Some(c) = w["c"].as_object() else {
                return false;
            };
            if w["ev"]["L"] != json!("a")
                || w["ev"]["t"] != json!("primary_rotate")
                || w["ev"]["a"].as_str() != Some(a)
                || ts < previous
                || c.get("ik").and_then(Value::as_str) != Some(a)
                || !c.get("pcert").is_some_and(is_key_id)
            {
                return false;
            }
            primary = c["pcert"].as_str().unwrap_or("").to_string();
            previous = ts;
        }
    }
    device_cert_ok(&primary, room, a, dev, iprev, proof.get("dcert"))
}

/// A delivered copy whose original checks: its id, the source wire, its author's name and when
/// it was published.
pub struct VerifiedCopy<'c> {
    pub id: String,
    pub source: &'c Value,
    pub author_name: String,
    pub published_at: f64,
}

fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => canonical(a).is_some() && canonical(a) == canonical(b),
        _ => false,
    }
}

fn too_big(c: &Content) -> bool {
    let v = Value::Object(c.clone());
    size_of(&v).is_some_and(|n| n > content_max(&v))
}

/// The copy `c` delivers for the follow (`id`, `ch`) of source room `src`, channel `sch`.
pub fn verify_copy<'c>(
    id: &str,
    ch: &str,
    src: &str,
    sch: &str,
    c: &'c Content,
) -> Option<VerifiedCopy<'c>> {
    if c.get("f").and_then(Value::as_str) != Some(id)
        || c.get("ch").and_then(Value::as_str) != Some(ch)
        || too_big(c)
        || !follow_text(c.get("an"), 64)
    {
        return None;
    }
    let (oid, w) = checked(c.get("o")?, Some(src))?;
    let body = w["c"].as_object()?;
    if w["ev"]["L"] != json!("c")
        || w["ev"]["t"] != json!("msg")
        || body.get("ch").and_then(Value::as_str) != Some(sch)
        || body.contains_key("thread")
        || !certified(w, src, c.get("od"))
        || !same(c.get("body"), body.get("body"))
        || !same(c.get("att"), body.get("att"))
    {
        return None;
    }
    if c.contains_key("p") == c.contains_key("pa") {
        return None;
    }
    let (_, m) = checked(c.get("p").or_else(|| c.get("pa"))?, Some(src))?;
    let fields = m["c"].as_object()?;
    if fields.get("ch").and_then(Value::as_str) != Some(sch)
        || fields.get("on") != Some(&json!(true))
    {
        return None;
    }
    if c.contains_key("p") {
        if m["ev"]["L"] != json!("c")
            || m["ev"]["t"] != json!("publish")
            || fields.get("target").and_then(Value::as_str) != Some(&*oid)
        {
            return None;
        }
    } else if m["ev"]["L"] != json!("a")
        || m["ev"]["t"] != json!("annc")
        || m["ev"]["ts"].as_f64() > w["ev"]["ts"].as_f64()
        || !valid_announcement(fields)
        || fields.get("gone") == Some(&json!(true))
        || fields.get("auto") != Some(&json!(true))
    {
        return None;
    }
    let published_at = match c.contains_key("p") {
        true => m["ev"]["ts"].as_f64(),
        false => w["ev"]["ts"].as_f64(),
    };
    Some(VerifiedCopy {
        id: oid,
        source: w,
        author_name: c.get("an")?.as_str()?.to_string(),
        published_at: published_at.unwrap_or(0.0),
    })
}

fn carried(raw: Option<&Value>) -> Option<(String, String)> {
    let raw = record(raw)?;
    let ev = record(raw.get("ev"))?;
    let c = record(raw.get("c"))?;
    Some((
        ev.get("srv")?.as_str()?.to_string(),
        c.get("ch")?.as_str()?.to_string(),
    ))
}

/// What a delivered copy claims, when it checks.
pub fn copy_claim(c: &Content) -> Option<CopyClaim> {
    let (room, ch) = carried(c.get("o"))?;
    let f = c.get("f")?.as_str()?;
    let here = c.get("ch")?.as_str()?;
    let copy = verify_copy(f, here, &room, &ch, c)?;
    let (mark, _) = checked(c.get("p").or_else(|| c.get("pa"))?, Some(&room))?;
    let ev = &copy.source["ev"];
    Some(CopyClaim {
        original: js::id(&copy.id),
        room: js::id(&room),
        channel: js::id(&ch),
        author: id_of(&ev["a"]),
        device: id_of(&ev["dev"]),
        seq: int(&ev["seq"]),
        name: copy.author_name,
        published: copy.published_at,
        mark: js::id(&mark),
    })
}

/// What a delivered edit claims, when its signed edit checks.
pub fn edit_claim(c: &Content) -> Option<EditClaim> {
    let (room, ch) = carried(c.get("e"))?;
    if too_big(c) {
        return None;
    }
    let (eid, w) = checked(c.get("e")?, Some(&room))?;
    let target = w["c"].get("target")?;
    if w["ev"]["L"] != json!("c") || w["ev"]["t"] != json!("edit") || !is_event_id(target) {
        return None;
    }
    let ev = &w["ev"];
    Some(EditClaim {
        original: id_of(target),
        room: js::id(&room),
        channel: js::id(&ch),
        author: id_of(&ev["a"]),
        device: id_of(&ev["dev"]),
        seq: int(&ev["seq"]),
        certified: c.contains_key("od") && certified(w, &room, c.get("od")),
        edit: js::id(&eid),
    })
}

/// The receipt that ties a delivered copy's timer to its local delivery.
pub fn copy_receipt(follow: &str, original: &str) -> String {
    b64u(&sha256(
        format!("rchat-timed-copy\0{follow}\0{original}").as_bytes(),
    ))
}

/// A follow copy's or edit's receipt, when it delivers for a follow.
pub fn receipt_of(m: &ContentEv) -> Option<String> {
    let original = m
        .copy
        .as_ref()
        .map(|c| c.original.clone())
        .or_else(|| m.follow_edit.as_ref().map(|e| e.original.clone()))?;
    Some(copy_receipt(m.text("f")?, &original))
}

const ROLE_MENTIONS_MAX: usize = 20;

fn signed_roles(v: Option<&Value>) -> Vec<Value> {
    let Some(l) = v
        .and_then(Value::as_array)
        .filter(|l| l.len() <= ROLE_MENTIONS_MAX)
    else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for x in l {
        if let Some(s) = x.as_str()
            && !s.is_empty()
            && s.encode_utf16().count() <= 128
            && !out.iter().any(|o| o.as_str() == Some(s))
        {
            out.push(json!(s));
        }
    }
    out
}

/// The fields of a content event that admission and visibility read; the rest stays in storage.
pub fn trim_content(mut m: ContentEv) -> ContentEv {
    let Some(c) = m.c.take() else {
        return m;
    };
    let mut t = Content::new();
    let kind = m.t.clone();
    let k = &*kind;
    if matches!(k, "fcopy" | "fedit" | "fgone" | "fstate") {
        for key in ["f", "src", "why", "s", "mark"] {
            if let Some(v) = c.get(key).filter(|v| v.is_string()) {
                t.insert(key.into(), v.clone());
            }
        }
        if k == "fcopy" && m.copy.is_none() {
            m.copy = copy_claim(&c);
        }
        if k == "fedit" && m.follow_edit.is_none() {
            m.follow_edit = edit_claim(&c);
        }
    }
    if k == "msg"
        && let Some(th) = c
            .get("thread")
            .filter(|th| th.is_string() || **th == json!(true))
    {
        t.insert("thread".into(), th.clone());
    }
    if k == "purge" && read_purge(&Value::Object(c.clone())).is_some() {
        for key in ["thread", "ids", "range", "except"] {
            if let Some(v) = c.get(key) {
                t.insert(key.into(), v.clone());
            }
        }
    }
    if k == "publish"
        && let Some(a) = c.get("after").filter(|a| a.is_string())
    {
        t.insert("after".into(), a.clone());
    }
    for key in ["target", "ch", "key", "on", "everyone"] {
        if let Some(v) = c.get(key) {
            t.insert(key.into(), v.clone());
        }
    }
    if matches!(k, "msg" | "edit" | "wedit") && c.contains_key("ch") {
        if let Some(v) = c.get("v") {
            t.insert("v".into(), v.as_i64().map_or(Value::Null, Value::from));
        }
        if let Some(body) = c.get("body").and_then(Value::as_str) {
            let text = !body.trim().is_empty() && body.chars().count() <= 8000;
            t.insert("forum_text".into(), json!(text));
            if k == "msg" && text {
                let lower = body.to_ascii_lowercase();
                if ["https://", "http://"].into_iter().any(|scheme| {
                    lower.match_indices(scheme).any(|(i, _)| {
                        lower[i + scheme.len()..]
                            .chars()
                            .next()
                            .is_some_and(|ch| !ch.is_whitespace() && ch != '<' && ch != '>')
                    })
                }) {
                    t.insert("forum_link".into(), json!(true));
                }
            }
        } else if let Some(text) = c.get("forum_text").and_then(Value::as_bool) {
            t.insert("forum_text".into(), json!(text));
            if c.get("forum_link") == Some(&Value::Bool(true)) {
                t.insert("forum_link".into(), json!(true));
            }
        }
        if k == "msg" {
            let files = c.get("att").and_then(Value::as_array);
            if files.is_some_and(|a| !a.is_empty())
                || c.get("fwd").is_some_and(|f| !f.is_null())
                || c.get("forum_attachment") == Some(&Value::Bool(true))
            {
                t.insert("forum_attachment".into(), json!(true));
            }
            if files.into_iter().flatten().any(|file| {
                file["mime"].as_str().is_some_and(|mime| {
                    mime.get(..6).is_some_and(|prefix| {
                        prefix.eq_ignore_ascii_case("image/")
                            || prefix.eq_ignore_ascii_case("video/")
                    })
                })
            }) || c.get("forum_media") == Some(&Value::Bool(true))
            {
                t.insert("forum_media".into(), json!(true));
            }
        }
    }
    if k == "msg" {
        // Forum opening metadata is part of the bounded visibility projection. The full body
        // remains in the server's event store, while these fields let the host render a post.
        if let Some(title) = c
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| s.chars().count() <= 150)
        {
            t.insert("title".into(), json!(title));
        }
        if let Some(kind) = c
            .get("ptype")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 16)
        {
            t.insert("ptype".into(), json!(kind));
        }
        if let Some(tags) = c.get("tags").and_then(Value::as_array).filter(|tags| {
            tags.len() <= 5
                && tags
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| s.len() == 11))
        }) {
            t.insert("tags".into(), Value::Array(tags.clone()));
        }
        if let Some(value) = c.get("allow_replies").and_then(Value::as_bool) {
            t.insert("allow_replies".into(), json!(value));
        }
        if let Some(Value::Object(post)) = post_mark(&Value::Object(c.clone())) {
            t.extend(post);
        }
        if c.contains_key("poll") {
            t.insert("poll".into(), json!(true));
        }
        if c.get("here") == Some(&json!(true)) {
            t.insert("here".into(), json!(true));
        }
        if let Some(g) = c.get("g") {
            let short = g.as_str().is_some_and(|g| g.encode_utf16().count() <= 16);
            t.insert("g".into(), if short { g.clone() } else { json!(true) });
        }
        let roles = signed_roles(c.get("roles"));
        if !roles.is_empty() {
            t.insert("roles".into(), Value::Array(roles));
        }
    }
    if matches!(k, "vote" | "fpost")
        && let Some(v) = c.get("v")
    {
        t.insert("v".into(), v.as_i64().map_or(Value::Null, Value::from));
    }
    if k == "vote"
        && let Some(value) = c.get("val").and_then(Value::as_i64)
    {
        t.insert("val".into(), json!(value));
    }
    if k == "fpost"
        && let Some(fields) = c.get("f").and_then(Value::as_object)
    {
        let mut keep = Content::new();
        for (field, value) in fields {
            let keep_value = match field.as_str() {
                "title" => value.as_str().is_some_and(|s| s.chars().count() <= 150),
                "tags" => value.as_array().is_some_and(|tags| {
                    tags.len() <= 5
                        && tags
                            .iter()
                            .all(|t| t.as_str().is_some_and(|s| s.len() == 11))
                }),
                "ptype" => value.as_str().is_some_and(|s| s.len() <= 16),
                "answer" => value.is_null() || is_event_id(value),
                "closed" | "archived" | "locked" | "wiki" => value.is_boolean(),
                "pin" | "faq" | "slow" => value.is_null() || value.is_i64(),
                _ => false,
            };
            if keep_value {
                keep.insert(field.clone(), value.clone());
            }
        }
        t.insert("f".into(), Value::Object(keep));
    }
    if k == "edit" && c.contains_key("emb") {
        t.insert("emb".into(), json!(true));
    }
    if k == "edit" && c.contains_key("alts") {
        t.insert("alts".into(), json!(true));
    }
    if matches!(k, "edit" | "unembed")
        && let Some(hidden) = c.get("noemb").and_then(Value::as_bool)
    {
        t.insert("noemb".into(), json!(hidden));
        if let Some(a) = c.get("noemb_after").filter(|a| is_event_id(a)) {
            t.insert("noemb_after".into(), a.clone());
        }
    }
    let parts: Vec<String> = match m.parts.take() {
        Some(p) => p,
        None => parts_of(k, &c).into_iter().map(str::to_string).collect(),
    };
    m.c = Some(t);
    m.parts = (!parts.is_empty()).then_some(parts);
    m
}

/// A content event in the stored form the room keeps (what `trim_content` keeps, its claims and
/// parts).
pub fn content_json(m: &ContentEv) -> Value {
    let mut v = json!({
        "id": &*m.id, "t": &*m.t, "a": &*m.a, "dev": &*m.dev, "seq": m.seq,
        "ap": m.ap.iter().map(|p| &**p).collect::<Vec<_>>(), "ts": m.ts,
        "c": m.c.clone().map_or(Value::Null, Value::Object),
    });
    if let Some(p) = &m.cprev {
        v["cprev"] = json!(&**p);
    }
    if let Some(k) = &m.ikh {
        v["ikh"] = json!(&**k);
    }
    if let Some(copy) = &m.copy {
        v["copy"] = json!(copy);
    }
    if let Some(edit) = &m.follow_edit {
        v["followEdit"] = json!(edit);
    }
    if let Some(p) = &m.parts {
        v["parts"] = json!(p);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_follow_claims_survive_a_compact_restore_and_never_come_from_peer_fields() {
        let base = json!({"original":"post","room":"src","channel":"news","author":"a","device":"dk","seq":4});
        let mut copy = base.clone();
        copy["name"] = json!("Reporter");
        copy["published"] = json!(100.0);
        copy["mark"] = json!("publish");
        let mut edit = base;
        edit["certified"] = json!(true);
        edit["edit"] = json!("replacement");
        for (t, key, claim) in [("fcopy", "copy", copy), ("fedit", "followEdit", edit)] {
            let mut compact = json!({"id":"held","t":t,"a":"b","dev":"dk","seq":8,"ts":112,"ap":[],"c":{"f":"follow"}});
            compact[key] = claim.clone();
            let m = trim_content(content_event_of(&compact));
            assert_eq!(content_json(&m)[key], claim);
            assert_eq!(receipt_of(&m), Some(copy_receipt("follow", "post")));
            let mut raw = json!({"ev":{"t":t},"c":{"f":"follow"}});
            raw[key] = claim.clone();
            raw["c"][key] = claim;
            let from_peer = trim_content(content_ev("held", &raw));
            assert!(from_peer.copy.is_none() && from_peer.follow_edit.is_none());
        }
    }

    #[test]
    fn forum_projection_preserves_counters_and_type_checks_without_bodies() {
        let raw = json!({"ev":{"t":"msg"},"c":{"ch":"help","thread":"post","v":7,
            "body":"private HTTPS://example.com","att":[{"mime":"image/png","name":"private"}]}});
        let message = trim_content(content_ev("reply", &raw));
        let compact = content_json(&message);
        assert!(!compact.to_string().contains("private"));
        for key in [
            "forum_text",
            "forum_link",
            "forum_media",
            "forum_attachment",
        ] {
            assert_eq!(compact["c"][key], true);
        }
        assert_eq!(compact["c"]["v"], 7);
        assert_eq!(
            content_json(&trim_content(content_event_of(&compact))),
            compact
        );
        let forged = json!({"ev":{"t":"msg"},"c":{"ch":"help","body":"hello","forum_link":true,"forum_media":true},"forum":{"kind":"root","has":{"media":true}}});
        let m = trim_content(content_ev("msg", &forged));
        assert!(m.field("forum_link").is_none() && m.field("forum_media").is_none());
        let legacy = json!({"t":"msg","c":{"ch":"help","title":"A","ptype":"question"}});
        let old = trim_content(content_event_of(&legacy));
        assert_eq!(old.text("title"), Some("A"));
        assert!(old.field("forum_text").is_none());
    }

    #[test]
    fn browser_forum_records_restore_without_extra_fields() {
        let post = json!({"t":"fpost","c":{"ch":"help","target":"opening"},"forum":{"kind":"fpost","v":2,"changes":[{"field":"pin","value":3},{"field":"unexpected","value":"private"}]}});
        let compact = trim_content(content_event_of(&post));
        assert_eq!(compact.field("v"), Some(&json!(2)));
        assert_eq!(compact.field("f"), Some(&json!({"pin":3})));
        let body = json!({"t":"wedit","c":{"ch":"help","v":3,"body":"private"}});
        let edit = trim_content(content_event_of(&body));
        assert_eq!(edit.field("v"), Some(&json!(3)));
        assert_eq!(edit.field("forum_text"), Some(&json!(true)));
        assert!(edit.field("body").is_none());
    }

    #[test]
    fn forum_post_state_fields_survive_compaction() {
        let raw = json!({
            "id": "state",
            "t": "fpost",
            "a": "alice",
            "dev": "device",
            "seq": 1,
            "ts": 1,
            "ap": [],
            "c": {
                "ch": "channel",
                "target": "post",
                "v": 3,
                "f": { "pin": 0 },
            }
        });
        let m = trim_content(content_event_of(&raw));
        assert_eq!(m.text("ch"), Some("channel"));
        assert_eq!(m.text("target"), Some("post"));
        assert_eq!(m.field("v"), Some(&json!(3)));
        assert_eq!(m.field("f"), Some(&json!({ "pin": 0 })));
    }
}
