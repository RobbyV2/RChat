//! Format v2 (P2P servers): every server event, ACL (`L` "a") or content (`L` "c"), signed by a
//! device. Nothing the sender asserts about authority is in it; admission computes everything
//! from the position. Rules 6 control events also carry the identity's hybrid signature (`isig`
//! under `ikh`), and the core names the digest of that key (`ikd`).

use rchat_crypto::hash::sha256;
use serde_json::{Map, Value, json};

use crate::acl_content::{RULES_VERSION, acl_content_ok, known_rules, quantum_rules};
use crate::bytes::{b64u, bytes_of, from_b64u};
use crate::canonical::{canonical, int_at_least, is_int};
use crate::content::{
    check_content, content_hash, content_max, is_event_id, is_type_name, size_of,
};
use crate::keys::{
    KeyPair, hybrid_key_of, hybrid_public_of, hybrid_sign, is_hybrid_sig, is_key_id, key_bytes,
    pin_digest, sign, verify, verify_hybrid_sig,
};

/// The known content kinds, all posted in a channel; other kinds are opaque.
pub const CHANNEL_CONTENT: [&str; 8] = [
    "msg", "edit", "redact", "react", "pin", "call", "move", "app",
];
/// The kinds a timed-out member can't post: everything in a channel but deleting.
pub const TIMEOUT_CONTENT: [&str; 6] = ["msg", "edit", "react", "pin", "call", "app"];
/// What a device signs again from a new key when a rotation drops its old one.
pub const RESIGN_CONTENT: [&str; 10] = [
    "msg",
    "edit",
    "redact",
    "react",
    "pin",
    "unembed",
    "purge",
    "ballot",
    "poll_state",
    "poll_opt",
];

/// A content event that vouches for its device's earlier content.
pub const SEAL: &str = "seal";

pub const TAG_EVENT2: &str = "rchat-p2p-ev2\0";
pub const TAG_SIG2: &str = "rchat-p2p-sig2\0";
pub const TAG_UPGRADE: &str = "rchat-p2p-upgrade2\0";
pub const TAG_REVOKE: &str = "rchat-p2p-revoke2\0";
pub const TAG_ROTATE: &str = "rchat-p2p-rotate2\0";

pub const CORE: usize = 2048;
pub const ACL_CONTENT: usize = 4096;
pub const MIGRATE_CONTENT: usize = 16 * 1024;
/// ACL parents an event names: every replica agrees on it.
pub const AP: usize = 10;
pub const PREV: usize = 10;

/// From rules 6, the ACL types whose content carries hybrid signatures, and how big it may be.
fn hybrid_content(t: &str) -> Option<usize> {
    match t {
        "device_revoke" => Some(16 * 1024),
        "proof" => Some(32 * 1024),
        "upgrade" => Some(128 * 1024),
        _ => None,
    }
}

/// The ACL types whose content has a schema; others are stored and inert.
pub const KNOWN_ACL: [&str; 30] = [
    "genesis",
    "add",
    "uninvite",
    "join",
    "leave",
    "kick",
    "ban",
    "unban",
    "timeout",
    "role_create",
    "role_move",
    "role_bits",
    "role_del",
    "assign",
    "revoke",
    "channel",
    "chperm",
    "settings",
    "code",
    "code_revoke",
    "profile",
    "mark",
    "device_add",
    "device_revoke",
    "primary_rotate",
    "proof",
    "upgrade",
    "migrate",
    "admin",
    "join_mode",
];

/// How many characters a field members write into an ACL event may take as it is typed.
pub fn field_max(shown: usize) -> usize {
    shown.min(ACL_CONTENT / 4)
}

/// Whether an event of type `t` and layer `l` in a room of `rules` carries its identity's
/// hybrid signature: every ACL event but the genesis, and the seals.
pub fn identity_signed(rules: Option<&Value>, l: &str, t: &str) -> bool {
    quantum_rules(rules)
        && match l {
            "a" => t != "genesis",
            _ => t == SEAL,
        }
}

fn quantum_at(l: &str, t: &str) -> bool {
    identity_signed(Some(&json!(RULES_VERSION)), l, t)
}

pub fn event_id_bytes2(core: &Value) -> Option<[u8; 32]> {
    let text = canonical(core)?;
    Some(sha256(&[TAG_EVENT2.as_bytes(), text.as_bytes()].concat()))
}

pub fn event_id2(core: &Value) -> Option<String> {
    event_id_bytes2(core).map(|b| b64u(&b))
}

fn sig_input2(id: &[u8]) -> Vec<u8> {
    [TAG_SIG2.as_bytes(), id].concat()
}

/// An identity's hybrid key as records carry it, and its digest.
pub fn identity_texts(ik: &KeyPair) -> (String, String) {
    let key = hybrid_public_of(&ik.sk);
    (b64u(&key), pin_digest(&key))
}

/// The positions a new event takes: its sequence number and parents.
#[derive(Clone, Debug, Default)]
pub struct ChainFields {
    pub seq: i64,
    pub ap: Option<Vec<String>>,
    pub aprev: Option<String>,
    pub iprev: Option<String>,
    pub prev: Option<Vec<String>>,
    pub cprev: Option<String>,
}

/// Signs a new v2 event in a room of `rules`. `srv` is none for the genesis.
#[allow(clippy::too_many_arguments)]
pub fn build_event2(
    ik: &KeyPair,
    dk: &KeyPair,
    srv: Option<&str>,
    t: &str,
    l: &str,
    content: &Value,
    chain: &ChainFields,
    ts: i64,
    rules: Option<&Value>,
) -> Option<(String, Value)> {
    let mut core = json!({
        "v": 2, "t": t, "L": l, "a": ik.id(), "dev": dk.id(), "seq": chain.seq, "ts": ts,
        "ch": content_hash(content)?,
    });
    if let Some(srv) = srv {
        core["srv"] = srv.into();
    }
    if let Some(ap) = &chain.ap {
        core["ap"] = json!(ap.iter().take(AP).collect::<Vec<_>>());
    }
    if let Some(aprev) = &chain.aprev {
        core["aprev"] = aprev.as_str().into();
    }
    if let Some(iprev) = &chain.iprev {
        core["iprev"] = iprev.as_str().into();
    }
    if l == "c" {
        let prev = chain.prev.as_deref().unwrap_or(&[]);
        core["prev"] = json!(prev.iter().take(PREV).collect::<Vec<_>>());
    }
    if let Some(cprev) = &chain.cprev {
        core["cprev"] = cprev.as_str().into();
    }
    let texts = identity_signed(rules, l, t).then(|| identity_texts(ik));
    if let Some((_, d)) = &texts {
        core["ikd"] = d.as_str().into();
    }
    let id = event_id_bytes2(&core)?;
    let input = sig_input2(&id);
    let mut wire = json!({ "ev": core, "c": content, "sig": b64u(&sign(&dk.sk, &input)) });
    if let Some((h, _)) = texts {
        wire["isig"] = b64u(&hybrid_sign(&ik.sk, &input)).into();
        wire["ikh"] = h.into();
    }
    Some((b64u(&id), wire))
}

/// Why a v2 check refused an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid2 {
    Shape,
    Size,
    Server,
    Signature,
    Content,
    Newer,
}

impl Invalid2 {
    pub fn name(self) -> &'static str {
        match self {
            Invalid2::Shape => "shape",
            Invalid2::Size => "size",
            Invalid2::Server => "server",
            Invalid2::Signature => "signature",
            Invalid2::Content => "content",
            Invalid2::Newer => "newer",
        }
    }
}

fn ids(x: Option<&Value>, min: usize, max: usize) -> bool {
    let Some(list) = x.and_then(Value::as_array) else {
        return false;
    };
    let mut seen: Vec<&Value> = Vec::new();
    list.len() >= min
        && list.len() <= max
        && list.iter().all(|id| {
            let fresh = is_event_id(id) && !seen.contains(&id);
            seen.push(id);
            fresh
        })
}

fn digest(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|t| bytes_of::<32>(t).is_some())
}

/// A well-formed v2 core.
pub fn is_core2(x: &Value) -> bool {
    let Some(m) = x.as_object() else {
        return false;
    };
    let keys = ["v", "t", "L", "a", "dev", "seq", "ts", "ch"];
    if !keys.iter().all(|k| m.contains_key(*k)) {
        return false;
    }
    let genesis = m["t"] == json!("genesis");
    let acl = m["L"] == json!("a");
    let absent = |k: &str| !m.contains_key(k);
    is_int(&m["v"], 2)
        && is_type_name(&m["t"])
        && (acl || m["L"] == json!("c"))
        && (!genesis || acl)
        && is_key_id(&m["a"])
        && is_key_id(&m["dev"])
        && int_at_least(&m["seq"], 0).is_some()
        && int_at_least(&m["ts"], 0).is_some()
        && digest(m.get("ch"))
        && match genesis {
            true => absent("srv") && absent("ap") && is_int(&m["seq"], 0),
            false => digest(m.get("srv")) && ids(m.get("ap"), 1, AP),
        }
        && m.get("aprev").is_none_or(|p| acl && is_event_id(p))
        && m.get("iprev").is_none_or(|p| acl && is_event_id(p))
        && match acl {
            true => absent("prev"),
            false => m.get("prev").is_none_or(|p| ids(Some(p), 0, PREV)),
        }
        && m.get("cprev").is_none_or(|p| !acl && is_event_id(p))
        && m.get("ikd")
            .is_none_or(|d| (acl || m["t"] == json!(SEAL)) && digest(Some(d)))
}

/// The id a v2 event claims, when its core is well formed.
pub fn claimed_id2(raw: &Value) -> Option<String> {
    let ev = raw.get("ev").filter(|ev| is_core2(ev))?;
    event_id2(ev)
}

/// A signed core of the same server (one side of a proof), verified: its device's signature,
/// and its identity's hybrid signature, which `identity` asks for (rules 6) or not (earlier
/// rules); where the rules are unknown, one that comes is checked.
fn signed_header(x: &Value, srv: Option<&str>, identity: Option<bool>) -> bool {
    let Some(ev) = x.get("ev").filter(|ev| is_core2(ev)) else {
        return false;
    };
    let Some(srv) = srv else { return false };
    if ev["t"] == json!("genesis") || ev.get("srv").and_then(Value::as_str) != Some(srv) {
        return false;
    }
    let s = x
        .get("sig")
        .and_then(Value::as_str)
        .and_then(bytes_of::<64>);
    let pk = ev["dev"].as_str().and_then(key_bytes);
    let Some(id) = event_id_bytes2(ev) else {
        return false;
    };
    let input = sig_input2(&id);
    match (s, pk) {
        (Some(s), Some(pk)) if verify(&pk, &input, &s) => {}
        _ => return false,
    }
    let (isig, ikh) = (x.get("isig"), x.get("ikh"));
    if identity == Some(false) || (identity.is_none() && isig.is_none() && ikh.is_none()) {
        return true;
    }
    let (l, t) = (
        ev["L"].as_str().unwrap_or(""),
        ev["t"].as_str().unwrap_or(""),
    );
    if !quantum_at(l, t) {
        return false;
    }
    let key = hybrid_key_of(&ev["a"], ikh.unwrap_or(&Value::Null));
    let Some(key) = key else { return false };
    let Some(isig) = isig.filter(|s| is_hybrid_sig(s)).and_then(Value::as_str) else {
        return false;
    };
    ev.get("ikd") == Some(&json!(pin_digest(&key)))
        && from_b64u(isig).is_some_and(|sig| verify_hybrid_sig(&key, &input, &sig))
}

/// A dropped event's header or a proof side: the core of server `srv` with id `id`, signed by
/// its device, and in a room of rules 6 by its identity. `rules`: the room's, when known.
pub fn header_ok(id: &str, x: &Value, srv: &str, rules: Option<&Value>) -> bool {
    let identity = rules
        .filter(|r| !r.is_null())
        .map(|r| quantum_rules(Some(r)));
    signed_header(x, Some(srv), identity) && event_id2(&x["ev"]).as_deref() == Some(id)
}

pub fn upgrade_input(srv: &str, g: &Value) -> Option<Vec<u8>> {
    let body = canonical(g)?;
    Some(
        [
            TAG_UPGRADE.as_bytes(),
            srv.as_bytes(),
            b"\0",
            body.as_bytes(),
        ]
        .concat(),
    )
}

/// A co-owner's countersignature of an upgrade of server `srv` to the new genesis `g`: in a
/// room of rules 6 its identity's hybrid signature `s` with its hybrid key `k`, before an
/// Ed25519 one.
pub fn sign_upgrade(ik: &KeyPair, srv: &str, g: &Value, rules: Option<&Value>) -> Option<Value> {
    let msg = upgrade_input(srv, g)?;
    Some(match quantum_rules(rules) {
        true => json!({ "s": b64u(&hybrid_sign(&ik.sk, &msg)), "k": identity_texts(ik).0 }),
        false => b64u(&sign(&ik.sk, &msg)).into(),
    })
}

fn signed_by(ik: &Value, msg: Option<Vec<u8>>, sig: Option<&Value>) -> bool {
    let pk = ik.as_str().and_then(key_bytes);
    let s = sig.and_then(Value::as_str).and_then(bytes_of::<64>);
    match (pk, s, msg) {
        (Some(pk), Some(s), Some(msg)) => verify(&pk, &msg, &s),
        _ => false,
    }
}

/// A hybrid signature by identity `ik` under its hybrid key `keyh`.
fn hybrid_by(ik: &Value, keyh: Option<&Value>, msg: Option<Vec<u8>>, sig: Option<&Value>) -> bool {
    let Some(key) = hybrid_key_of(ik, keyh.unwrap_or(&Value::Null)) else {
        return false;
    };
    let Some(sig) = sig.filter(|s| is_hybrid_sig(s)).and_then(Value::as_str) else {
        return false;
    };
    match (msg, from_b64u(sig)) {
        (Some(msg), Some(sig)) => verify_hybrid_sig(&key, &msg, &sig),
        _ => false,
    }
}

/// Whether `sig` is identity `ik`'s countersignature in the form of the room's rules (either
/// form where they are unknown).
pub fn upgrade_sig_ok(ik: &str, srv: &str, g: &Value, sig: &Value, rules: Option<&Value>) -> bool {
    let hybrid = match rules {
        None => sig.is_object(),
        Some(r) => quantum_rules(Some(r)),
    };
    let msg = upgrade_input(srv, g);
    match hybrid {
        true => sig.is_object() && hybrid_by(&json!(ik), sig.get("k"), msg, sig.get("s")),
        false => sig.is_string() && signed_by(&json!(ik), msg, Some(sig)),
    }
}

/// What a device revocation signs. None when a field is missing: there is nothing to sign.
pub fn revoke_input(srv: &str, c: &Value) -> Option<Vec<u8>> {
    let field = |k: &str| c.get(k).cloned();
    let body =
        canonical(&json!({ "ik": field("ik")?, "dk": field("dk")?, "seen": field("seen")? }))?;
    Some(
        [
            TAG_REVOKE.as_bytes(),
            srv.as_bytes(),
            b"\0",
            body.as_bytes(),
        ]
        .concat(),
    )
}

fn rotate_input(srv: &str, dev: &str, iprev: Option<&str>, c: &Value) -> Option<Vec<u8>> {
    let or = |k: &str, d: Value| c.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(d);
    let body = canonical(&json!({
        "ik": c.get("ik")?, "dev": dev, "iprev": iprev.unwrap_or(""),
        "pcert": or("pcert", json!("")), "keep": or("keep", json!([])),
        "seen": or("seen", json!({})),
    }))?;
    Some(
        [
            TAG_ROTATE.as_bytes(),
            srv.as_bytes(),
            b"\0",
            body.as_bytes(),
        ]
        .concat(),
    )
}

pub fn sign_revocation2(ik: &KeyPair, srv: &str, dk: &str, seen: i64) -> Option<String> {
    let msg = revoke_input(srv, &json!({ "ik": ik.id(), "dk": dk, "seen": seen }))?;
    Some(b64u(&sign(&ik.sk, &msg)))
}

/// The content of a revocation an identity posts itself in server `srv` of `rules`: from rules
/// 6 the event's identity signature signs it.
pub fn own_revocation(
    ik: &KeyPair,
    srv: &str,
    dk: &str,
    seen: i64,
    rules: Option<&Value>,
) -> Option<Value> {
    let mut c = json!({ "ik": ik.id(), "dk": dk, "seen": seen });
    if !quantum_rules(rules) {
        c["rec"] = sign_revocation2(ik, srv, dk, seen)?.into();
    }
    Some(c)
}

/// A revocation another member relays in a room of rules 6.
pub fn sign_revocation6(ik: &KeyPair, srv: &str, dk: &str, seen: i64) -> Option<Value> {
    let msg = revoke_input(srv, &json!({ "ik": ik.id(), "dk": dk, "seen": seen }))?;
    Some(json!({ "rec": b64u(&hybrid_sign(&ik.sk, &msg)), "rkh": identity_texts(ik).0 }))
}

pub fn sign_rotation2(
    ik: &KeyPair,
    srv: &str,
    dev: &str,
    iprev: Option<&str>,
    c: &Value,
) -> Option<String> {
    let mut c = c.clone();
    c["ik"] = ik.id().into();
    Some(b64u(&sign(&ik.sk, &rotate_input(srv, dev, iprev, &c)?)))
}

/// The content of a rotation an identity posts from device `dev` at position `iprev`.
pub fn own_rotation(
    ik: &KeyPair,
    srv: &str,
    dev: &str,
    iprev: Option<&str>,
    c: &Value,
    rules: Option<&Value>,
) -> Option<Value> {
    let mut out = json!({ "ik": ik.id() });
    for k in ["pcert", "keep", "seen"] {
        if let Some(v) = c.get(k) {
            out[k] = v.clone();
        }
    }
    if !quantum_rules(rules) {
        out["rsig"] = sign_rotation2(ik, srv, dev, iprev, c)?.into();
    }
    Some(out)
}

/// `known`: whether the rules are the room's; `hybrid`: whether the event carries its
/// identity's signature.
fn content_ok2(
    ev: &Value,
    c: &Map<String, Value>,
    rules: &Value,
    known: bool,
    hybrid: bool,
) -> bool {
    if !known_rules(Some(rules)) {
        return true;
    }
    let t = ev["t"].as_str().unwrap_or("");
    let cv = Value::Object(c.clone());
    if ev["L"] == json!("c") {
        return check_content(t, &cv);
    }
    if !KNOWN_ACL.contains(&t) {
        return true;
    }
    if !acl_content_ok(t, &cv, Some(rules)) {
        return false;
    }
    let srv = ev.get("srv").and_then(Value::as_str);
    let quantum = known && quantum_rules(Some(rules));
    let field = |k: &str| c.get(k).unwrap_or(&Value::Null);
    match t {
        "device_revoke" => {
            let Some(srv) = srv else { return false };
            if *field("ik") == ev["a"] && (quantum || (!known && hybrid)) {
                return true;
            }
            let rec = revoke_input(srv, &cv);
            let hybrid_rec = match known {
                true => quantum,
                false => is_hybrid_sig(field("rec")),
            };
            match hybrid_rec {
                true => hybrid_by(field("ik"), c.get("rkh"), rec, c.get("rec")),
                false => signed_by(field("ik"), rec, c.get("rec")),
            }
        }
        "primary_rotate" => {
            let Some(srv) = srv else { return false };
            if *field("ik") != ev["a"] {
                return false;
            }
            if quantum || (!known && hybrid) {
                return true;
            }
            let dev = ev["dev"].as_str().unwrap_or("");
            let iprev = ev.get("iprev").and_then(Value::as_str);
            signed_by(
                field("ik"),
                rotate_input(srv, dev, iprev, &cv),
                c.get("rsig"),
            )
        }
        "proof" => {
            let identity = known.then_some(quantum);
            signed_header(field("x"), srv, identity)
                && signed_header(field("y"), srv, identity)
                && field("x")["ev"]["dev"] == field("y")["ev"]["dev"]
        }
        "upgrade" => {
            let (Some(g), Some(srv)) = (c.get("g").filter(|g| g.is_object()), srv) else {
                return false;
            };
            let empty = Map::new();
            let sigs = match c.get("sigs") {
                None | Some(Value::Null) => &empty,
                Some(Value::Object(sigs)) => sigs,
                Some(_) => return false,
            };
            let rules = known.then_some(rules);
            sigs.iter()
                .all(|(ik, sg)| upgrade_sig_ok(ik, srv, g, sg, rules))
        }
        _ => true,
    }
}

/// What a check found of a v2 event: its id, and whether it carries its identity's signature
/// (`isig` and `ikh` are part of the checked wire then).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked2 {
    pub id: String,
    pub quantum: bool,
}

/// One signature check, as a batch carries it to wherever it runs.
pub type Job = crate::keys::SigJob;

/// Schema, sizes, id, `ch` and the signatures: everything that needs no other event. `srv`: the
/// server the event must belong to; none to check a genesis on its own. `rules`: the server's
/// rules, when the caller knows them; a genesis is read under its own. Without `signed`, the
/// signatures are left to [`sig_jobs`].
pub fn wire_checks(
    raw: &Value,
    srv: Option<&str>,
    given: Option<&Value>,
    signed: bool,
) -> Result<Checked2, Invalid2> {
    let Some(w) = raw.as_object() else {
        return Err(Invalid2::Shape);
    };
    if !["ev", "c", "sig"].iter().all(|k| w.contains_key(*k)) {
        return Err(Invalid2::Shape);
    }
    let (ev, c, sig) = (&w["ev"], &w["c"], &w["sig"]);
    if crate::event1::newer_event(ev) {
        return Err(Invalid2::Newer);
    }
    if !is_core2(ev) || !(c.is_null() || c.is_object()) {
        return Err(Invalid2::Shape);
    }
    let t = ev["t"].as_str().unwrap_or("");
    let l = ev["L"].as_str().unwrap_or("");
    let genesis = t == "genesis";
    // The rules the event is read under: a genesis's own, else the room's when the caller knows
    // them.
    let known: Option<Value> = match genesis {
        true => c.get("rules").filter(|r| r.is_number()).cloned(),
        false => given.cloned(),
    };
    let rules = known.clone().unwrap_or(json!(RULES_VERSION));
    let hybrid_max = match l == "a" && known.as_ref().is_none_or(|k| quantum_rules(Some(k))) {
        true => hybrid_content(t),
        false => None,
    };
    let c_max = match (l, t) {
        ("a", "migrate") => MIGRATE_CONTENT,
        ("a", _) => hybrid_max.unwrap_or(ACL_CONTENT),
        _ => content_max(c),
    };
    let over = |x: &Value, max: usize| size_of(x).is_none_or(|n| n > max);
    if over(ev, CORE) || (!c.is_null() && over(c, c_max)) {
        return Err(Invalid2::Size);
    }
    let in_server = match genesis {
        true => srv.is_none(),
        false => ev.get("srv").and_then(Value::as_str) == srv,
    };
    if !in_server {
        return Err(Invalid2::Server);
    }
    let id = event_id_bytes2(ev).ok_or(Invalid2::Shape)?;
    let input = sig_input2(&id);
    let s = sig.as_str().and_then(bytes_of::<64>);
    let pk = ev["dev"].as_str().and_then(key_bytes);
    let device_ok = match (s, pk) {
        (Some(s), Some(pk)) => !signed || verify(&pk, &input, &s),
        _ => false,
    };
    if !device_ok {
        return Err(Invalid2::Signature);
    }
    let (isig, ikh) = (w.get("isig"), w.get("ikh"));
    let quantum = match &known {
        None => {
            let signs = match l {
                "a" => !genesis,
                _ => t == SEAL,
            };
            signs && (isig.is_some() || ikh.is_some())
        }
        Some(k) => identity_signed(Some(k), l, t),
    };
    if quantum {
        let key = hybrid_key_of(&ev["a"], ikh.unwrap_or(&Value::Null));
        let isig = isig.filter(|s| is_hybrid_sig(s)).and_then(Value::as_str);
        let (Some(key), Some(isig)) = (key, isig) else {
            return Err(Invalid2::Signature);
        };
        if ev.get("ikd") != Some(&json!(pin_digest(&key))) {
            return Err(Invalid2::Signature);
        }
        let ok =
            from_b64u(isig).is_some_and(|sig| !signed || verify_hybrid_sig(&key, &input, &sig));
        if !ok {
            return Err(Invalid2::Signature);
        }
    }
    match c.as_object() {
        Some(cm) => {
            if !content_ok2(ev, cm, &rules, known.is_some(), quantum)
                || content_hash(c).as_deref() != ev["ch"].as_str()
            {
                return Err(Invalid2::Content);
            }
        }
        None if l == "a" => return Err(Invalid2::Content),
        None => {}
    }
    Ok(Checked2 {
        id: b64u(&id),
        quantum,
    })
}

/// The signature checks [`wire_checks`] leaves out without `signed`, of an event it passed: its
/// device's, and its identity's when it carries one.
pub fn sig_jobs(id: &str, w: &Value) -> Vec<Job> {
    let Some(idb) = from_b64u(id) else {
        return Vec::new();
    };
    let msg = sig_input2(&idb);
    let mut jobs = Vec::new();
    let key = w["ev"]["dev"].as_str().and_then(key_bytes);
    let sig = w["sig"].as_str().and_then(bytes_of::<64>);
    if let (Some(key), Some(sig)) = (key, sig) {
        jobs.push(Job::Ed25519 {
            key: key.to_vec(),
            msg: msg.clone(),
            sig: sig.to_vec(),
        });
    }
    if let Some(isig) = w.get("isig").and_then(Value::as_str) {
        let key = hybrid_key_of(&w["ev"]["a"], w.get("ikh").unwrap_or(&Value::Null));
        if let (Some(key), Some(sig)) = (key, from_b64u(isig)) {
            jobs.push(Job::H1 { key, msg, sig });
        }
    }
    jobs
}

fn proof_header_of(x: &Value) -> Value {
    let ev = &x["ev"];
    let mut h = json!({
        "id": event_id2(ev), "a": ev["a"], "dev": ev["dev"], "seq": ev["seq"], "L": ev["L"],
    });
    for k in ["aprev", "cprev", "ap"] {
        if let Some(v) = ev.get(k) {
            h[k] = v.clone();
        }
    }
    if let Some(ikh) = x.get("ikh") {
        h["ikh"] = ikh.clone();
    }
    h
}

/// A validated v2 ACL event as the ACL core reads it: a proof's sides as headers, a relayed
/// device revocation acting for its `ik`.
pub fn acl_ev_of(id: &str, w: &Value) -> Value {
    let ev = &w["ev"];
    let ik = w["c"].get("ik").and_then(Value::as_str);
    let relay = ev["t"] == json!("device_revoke") && ik.is_some_and(|ik| ev["a"] != json!(ik));
    let c = match w["c"].is_object() {
        true => w["c"].clone(),
        false => json!({}),
    };
    let mut e = json!({
        "id": id, "t": ev["t"], "a": if relay { json!(ik) } else { ev["a"].clone() },
        "dev": ev["dev"], "seq": ev["seq"], "ap": ev.get("ap").cloned().unwrap_or(json!([])),
        "ts": ev["ts"], "c": c,
    });
    if ev["t"] == json!("proof") && w["c"].is_object() {
        e["c"]["x"] = proof_header_of(&w["c"]["x"]);
        e["c"]["y"] = proof_header_of(&w["c"]["y"]);
    }
    if relay {
        e["relay"] = ev["a"].clone();
    }
    if let Some(ikh) = w.get("ikh") {
        e["ikh"] = ikh.clone();
    }
    for k in ["aprev", "iprev"] {
        if let Some(v) = ev.get(k) {
            e[k] = v.clone();
        }
    }
    e
}

/// A validated v2 content event as content admission and visibility read it.
pub fn content_ev_of(id: &str, w: &Value) -> Value {
    let ev = &w["ev"];
    let mut m = json!({
        "id": id, "t": ev["t"], "a": ev["a"], "dev": ev["dev"], "seq": ev["seq"],
        "ap": ev.get("ap").cloned().unwrap_or(json!([])), "ts": ev["ts"], "c": w["c"],
    });
    if let Some(cprev) = ev.get("cprev") {
        m["cprev"] = cprev.clone();
    }
    if let Some(ikh) = w.get("ikh") {
        m["ikh"] = ikh.clone();
    }
    m
}
