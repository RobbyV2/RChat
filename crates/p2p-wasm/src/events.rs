//! Event content, signed events of both formats and the content-layer registers, for the page
//! and the ACL workers. Values cross as JSON text.

use rchat_p2p::proto::content;
use rchat_p2p::proto::event1::{self, RoomAuth};
use rchat_p2p::proto::event2::{self, ChainFields, Job};
use rchat_p2p::proto::keys::KeyPair;
use rchat_p2p::proto::registers::{self as reg, Write};
use serde_json::{Map, Value, json};
use wasm_bindgen::prelude::*;

fn val(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn opt(text: Option<String>) -> Option<Value> {
    text.map(|t| val(&t))
}

fn out(value: &Value) -> String {
    value.to_string()
}

fn fields(text: &str) -> Map<String, Value> {
    match val(text) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn strings(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

fn pair(sk: &[u8]) -> Result<KeyPair, JsError> {
    let seed: [u8; 32] = sk.try_into().map_err(|_| JsError::new("bad key"))?;
    Ok(KeyPair::from_seed(seed))
}

fn int(x: f64) -> Result<i64, JsError> {
    match x.fract() == 0.0 && x.abs() <= rchat_p2p::proto::canonical::MAX_SAFE as f64 {
        true => Ok(x as i64),
        false => Err(JsError::new("not a whole number")),
    }
}

fn made(value: Option<Value>) -> Result<String, JsError> {
    value
        .map(|v| out(&v))
        .ok_or_else(|| JsError::new("not canonical"))
}

// ----- Content -----

#[wasm_bindgen(js_name = contentHash)]
pub fn content_hash(c: &str) -> Option<String> {
    content::content_hash(&val(c))
}

/// The canonical size of a value; infinite when it has no canonical form.
#[wasm_bindgen(js_name = sizeOf)]
pub fn size_of(x: &str) -> f64 {
    content::size_of(&val(x)).map_or(f64::INFINITY, |n| n as f64)
}

#[wasm_bindgen(js_name = isAttachment)]
pub fn is_attachment(x: &str) -> bool {
    content::is_attachment(&val(x))
}

#[wasm_bindgen(js_name = checkContent)]
pub fn check_content(kind: &str, c: &str) -> bool {
    content::check_content(kind, &val(c))
}

#[wasm_bindgen(js_name = contentMax)]
pub fn content_max(c: &str) -> f64 {
    content::content_max(&val(c)) as f64
}

#[wasm_bindgen(js_name = fitContent)]
pub fn fit_content(c: &str) -> Option<String> {
    content::fit_content(val(c)).map(|v| out(&v))
}

#[wasm_bindgen(js_name = fitForward)]
pub fn fit_forward(c: &str) -> String {
    out(&content::fit_forward(val(c)))
}

#[wasm_bindgen(js_name = filesOf)]
pub fn files_of(kind: &str, c: &str) -> String {
    out(&json!(content::files_of(kind, &val(c))))
}

#[wasm_bindgen(js_name = copyFiles)]
pub fn copy_files(c: &str) -> String {
    out(&json!(content::copy_files(&val(c))))
}

#[wasm_bindgen(js_name = readFwdSrc)]
pub fn read_fwd_src(fwd: &str) -> String {
    out(&content::read_fwd_src(&val(fwd)))
}

// ----- Format v1 -----

#[wasm_bindgen(js_name = eventId1)]
pub fn event_id1(core: &str) -> Option<String> {
    event1::event_id(&val(core))
}

#[wasm_bindgen(js_name = eventIdBytes1)]
pub fn event_id_bytes1(core: &str) -> Option<Vec<u8>> {
    event1::event_id_bytes(&val(core)).map(|b| b.to_vec())
}

/// `{id, wire}` of a new v1 event.
#[wasm_bindgen(js_name = buildEvent1)]
#[allow(clippy::too_many_arguments)]
pub fn build_event1(
    ik: &[u8],
    dk: &[u8],
    room: &str,
    kind: &str,
    c: &str,
    prev: &str,
    depth: f64,
    ts: f64,
) -> Result<String, JsError> {
    let built = event1::build_event(
        &pair(ik)?,
        &pair(dk)?,
        room,
        kind,
        &val(c),
        &strings(prev),
        int(depth)?,
        int(ts)?,
    );
    made(built.map(|(id, wire)| json!({ "id": id, "wire": wire })))
}

/// `{ok, id, revoked}` or `{ok: false, why}`. `devices`: `{certs, revocations}` of the sender,
/// or null when the room knows none.
#[wasm_bindgen(js_name = validate1)]
pub fn validate1(raw: &str, room: &str, members: Option<String>, devices: &str) -> String {
    let raw = val(raw);
    let members = members.map(|m| strings(&m));
    let devices = val(devices);
    let list = |k: &str| devices[k].as_array().cloned().unwrap_or_default();
    let (certs, revocations) = (list("certs"), list("revocations"));
    let auth = RoomAuth {
        room,
        members: members.as_deref(),
        certs: &certs,
        revocations: &revocations,
        known: devices.is_object(),
    };
    out(&match event1::validate(&raw, &auth) {
        Ok(c) => json!({ "ok": true, "id": c.id, "revoked": c.revoked }),
        Err(why) => json!({ "ok": false, "why": why.name() }),
    })
}

#[wasm_bindgen(js_name = claimedId1)]
pub fn claimed_id1(raw: &str) -> Option<String> {
    event1::claimed_id(&val(raw))
}

#[wasm_bindgen(js_name = authorizeTarget)]
pub fn authorize_target(ev: &str, target: Option<String>) -> bool {
    event1::authorize_target(&val(ev), opt(target).as_ref())
}

#[wasm_bindgen(js_name = targetOf)]
pub fn target_of(kind: &str, c: &str) -> Option<String> {
    event1::target_of(kind, &val(c))
}

#[wasm_bindgen(js_name = effTsOf)]
pub fn eff_ts_of(ts: f64, received_at: f64, prev: &[f64]) -> Result<f64, JsError> {
    let prev: Vec<i64> = prev.iter().map(|p| int(*p)).collect::<Result<_, _>>()?;
    Ok(event1::eff_ts_of(int(ts)?, int(received_at)?, &prev) as f64)
}

#[wasm_bindgen(js_name = sortKeyOf)]
pub fn sort_key_of(eff_ts: f64, depth: f64, id: &str) -> Result<String, JsError> {
    Ok(event1::sort_key_of(int(eff_ts)?, int(depth)?, id))
}

#[wasm_bindgen(js_name = newerEvent)]
pub fn newer_event(ev: &str) -> bool {
    event1::newer_event(&val(ev))
}

#[wasm_bindgen(js_name = refusedFor)]
pub fn refused_for(why: &str, id: Option<String>) -> String {
    out(&event1::refused_for(why, id.as_deref()))
}

// ----- Format v2 -----

#[wasm_bindgen(js_name = eventId2)]
pub fn event_id2(core: &str) -> Option<String> {
    event2::event_id2(&val(core))
}

#[wasm_bindgen(js_name = eventIdBytes2)]
pub fn event_id_bytes2(core: &str) -> Option<Vec<u8>> {
    event2::event_id_bytes2(&val(core)).map(|b| b.to_vec())
}

#[wasm_bindgen(js_name = identitySigned)]
pub fn identity_signed(rules: Option<String>, l: &str, t: &str) -> bool {
    event2::identity_signed(opt(rules).as_ref(), l, t)
}

/// `{id, wire}` of a new v2 event. `chain`: `{seq, ap?, aprev?, iprev?, prev?, cprev?}`.
#[wasm_bindgen(js_name = buildEvent2)]
#[allow(clippy::too_many_arguments)]
pub fn build_event2(
    ik: &[u8],
    dk: &[u8],
    srv: Option<String>,
    t: &str,
    l: &str,
    c: &str,
    chain: &str,
    ts: f64,
    rules: Option<String>,
) -> Result<String, JsError> {
    let ch = val(chain);
    let text = |k: &str| ch.get(k).and_then(Value::as_str).map(str::to_string);
    let ids = |k: &str| {
        ch.get(k).and_then(Value::as_array).map(|l| {
            l.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
    };
    let fields = ChainFields {
        seq: ch.get("seq").and_then(Value::as_i64).unwrap_or(0),
        ap: ids("ap"),
        aprev: text("aprev"),
        iprev: text("iprev"),
        prev: ids("prev"),
        cprev: text("cprev"),
    };
    let built = event2::build_event2(
        &pair(ik)?,
        &pair(dk)?,
        srv.as_deref(),
        t,
        l,
        &val(c),
        &fields,
        int(ts)?,
        opt(rules).as_ref(),
    );
    made(built.map(|(id, wire)| json!({ "id": id, "wire": wire })))
}

/// `{ok, id, quantum}` or `{ok: false, why}`. Without `signed` the signatures are left to the
/// jobs of [`sig_jobs`].
#[wasm_bindgen(js_name = checkWire2)]
pub fn check_wire2(raw: &str, srv: Option<String>, rules: Option<String>, signed: bool) -> String {
    let checked = event2::wire_checks(&val(raw), srv.as_deref(), opt(rules).as_ref(), signed);
    out(&match checked {
        Ok(c) => json!({ "ok": true, "id": c.id, "quantum": c.quantum }),
        Err(why) => json!({ "ok": false, "why": why.name() }),
    })
}

#[wasm_bindgen(js_name = claimedId2)]
pub fn claimed_id2(raw: &str) -> Option<String> {
    event2::claimed_id2(&val(raw))
}

/// The signature checks of a wire `checkWire2` passed without `signed`: `[{h1, key, msg, sig}]`
/// with the bytes as base64url.
#[wasm_bindgen(js_name = sigJobs)]
pub fn sig_jobs(id: &str, wire: &str) -> String {
    let b = rchat_p2p::proto::bytes::b64u;
    let jobs: Vec<Value> = event2::sig_jobs(id, &val(wire))
        .iter()
        .map(|j| {
            let (h1, key, msg, sig) = match j {
                Job::Ed25519 { key, msg, sig } => (false, key, msg, sig),
                Job::H1 { key, msg, sig } => (true, key, msg, sig),
            };
            json!({ "h1": h1, "key": b(key), "msg": b(msg), "sig": b(sig) })
        })
        .collect();
    out(&json!(jobs))
}

#[wasm_bindgen(js_name = headerOk)]
pub fn header_ok(id: &str, x: &str, srv: &str, rules: Option<String>) -> bool {
    event2::header_ok(id, &val(x), srv, opt(rules).as_ref())
}

#[wasm_bindgen(js_name = upgradeInput)]
pub fn upgrade_input(srv: &str, g: &str) -> Result<Vec<u8>, JsError> {
    event2::upgrade_input(srv, &val(g)).ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = signUpgrade)]
pub fn sign_upgrade(
    ik: &[u8],
    srv: &str,
    g: &str,
    rules: Option<String>,
) -> Result<String, JsError> {
    made(event2::sign_upgrade(
        &pair(ik)?,
        srv,
        &val(g),
        opt(rules).as_ref(),
    ))
}

#[wasm_bindgen(js_name = upgradeSigOk)]
pub fn upgrade_sig_ok(ik: &str, srv: &str, g: &str, sig: &str, rules: Option<String>) -> bool {
    event2::upgrade_sig_ok(ik, srv, &val(g), &val(sig), opt(rules).as_ref())
}

#[wasm_bindgen(js_name = revokeInput)]
pub fn revoke_input(srv: &str, c: &str) -> Result<Vec<u8>, JsError> {
    event2::revoke_input(srv, &val(c)).ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = signRevocation2)]
pub fn sign_revocation2(ik: &[u8], srv: &str, dk: &str, seen: f64) -> Result<String, JsError> {
    event2::sign_revocation2(&pair(ik)?, srv, dk, int(seen)?)
        .ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = ownRevocation)]
pub fn own_revocation(
    ik: &[u8],
    srv: &str,
    dk: &str,
    seen: f64,
    rules: Option<String>,
) -> Result<String, JsError> {
    made(event2::own_revocation(
        &pair(ik)?,
        srv,
        dk,
        int(seen)?,
        opt(rules).as_ref(),
    ))
}

#[wasm_bindgen(js_name = signRevocation6)]
pub fn sign_revocation6(ik: &[u8], srv: &str, dk: &str, seen: f64) -> Result<String, JsError> {
    made(event2::sign_revocation6(&pair(ik)?, srv, dk, int(seen)?))
}

#[wasm_bindgen(js_name = signRotation2)]
pub fn sign_rotation2(
    ik: &[u8],
    srv: &str,
    dev: &str,
    iprev: Option<String>,
    c: &str,
) -> Result<String, JsError> {
    event2::sign_rotation2(&pair(ik)?, srv, dev, iprev.as_deref(), &val(c))
        .ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = ownRotation)]
pub fn own_rotation(
    ik: &[u8],
    srv: &str,
    dev: &str,
    iprev: Option<String>,
    c: &str,
    rules: Option<String>,
) -> Result<String, JsError> {
    let rotation = event2::own_rotation(
        &pair(ik)?,
        srv,
        dev,
        iprev.as_deref(),
        &val(c),
        opt(rules).as_ref(),
    );
    made(rotation)
}

#[wasm_bindgen(js_name = aclEvOf)]
pub fn acl_ev_of(id: &str, wire: &str) -> String {
    out(&event2::acl_ev_of(id, &val(wire)))
}

#[wasm_bindgen(js_name = contentEvOf)]
pub fn content_ev_of(id: &str, wire: &str) -> String {
    out(&event2::content_ev_of(id, &val(wire)))
}

// ----- Registers -----

/// What a register value says, by kind: `{valid, read}`.
#[wasm_bindgen(js_name = registerRead)]
pub fn register_read(kind: &str, c: &str) -> String {
    let c = fields(c);
    let (valid, read) = match kind {
        "hook" => (reg::valid_hook(&c), reg::hook_of(&c)),
        "hook_out" => (reg::valid_out_hook(&c), reg::out_hook_of(&c)),
        "frame" => (reg::valid_frame(&c), reg::frame_of(&c)),
        "follow" => (reg::valid_follow(&c), reg::follow_of(&c)),
        "follower" => (reg::valid_follower(&c), reg::follower_of(&c)),
        "guest_mod" => (reg::valid_guest_mod(&c), reg::guest_mod_of(&c)),
        "intake" => (reg::valid_intake(&c), None),
        "announce" => (reg::valid_announcement(&c), None),
        _ => (false, None),
    };
    out(&json!({ "valid": valid, "read": read }))
}

/// The values a register keeps of `writes` (`[{id, ts, c}]`), as `[key, place in writes]`.
/// `intake`: a destination's per-channel limits, `{ch: n}`.
#[wasm_bindgen(js_name = registerKept)]
pub fn register_kept(kind: &str, writes: &str, intake: Option<String>) -> String {
    let values: Vec<Write> = match val(writes) {
        Value::Array(list) => list
            .into_iter()
            .map(|w| Write {
                id: w["id"].as_str().unwrap_or("").to_string(),
                ts: w["ts"].as_i64().unwrap_or(0),
                c: w["c"].as_object().cloned().unwrap_or_default(),
            })
            .collect(),
        _ => Vec::new(),
    };
    let limits = intake.map(|t| fields(&t));
    let per = |ch: &str| {
        limits
            .as_ref()
            .and_then(|l| l.get(ch))
            .and_then(Value::as_f64)
    };
    let kept = match kind {
        "hook" => reg::kept_hooks(&values),
        "hook_out" => reg::kept_out_hooks(&values),
        "frame" => reg::kept_frames(&values),
        "follower" => reg::kept_follows(&values, true, &per),
        "follow" => reg::kept_follows(&values, false, &per),
        "guest_mod" => reg::kept_guest_mods(&values),
        _ => Vec::new(),
    };
    out(&json!(kept))
}

#[wasm_bindgen(js_name = frameOrigin)]
pub fn frame_origin(text: &str) -> Option<String> {
    reg::frame_origin(text)
}

#[wasm_bindgen(js_name = frameLinksOf)]
pub fn frame_links_of(raw: &str) -> String {
    out(&json!(reg::frame_links_of(&val(raw))))
}

#[wasm_bindgen(js_name = postMark)]
pub fn post_mark(c: &str) -> Option<String> {
    reg::post_mark(&val(c)).map(|m| out(&m))
}

#[wasm_bindgen(js_name = intakeContent)]
pub fn intake_content(old: Option<String>, ch: &str, change: &str) -> String {
    let old = old.map(|o| fields(&o));
    out(&Value::Object(reg::intake_content(
        old.as_ref(),
        ch,
        &fields(change),
    )))
}

#[wasm_bindgen(js_name = announcementContent)]
pub fn announcement_content(old: Option<String>, ch: &str, change: &str) -> String {
    let old = old.map(|o| fields(&o));
    out(&Value::Object(reg::announcement_content(
        old.as_ref(),
        ch,
        &fields(change),
    )))
}

#[wasm_bindgen(js_name = parseVisitors)]
pub fn parse_visitors(raw: &str) -> String {
    out(&reg::parse_visitors(&val(raw)))
}

#[wasm_bindgen(js_name = visitorsContent)]
pub fn visitors_content(current: Option<String>, change: &str) -> Option<String> {
    let current = current.map(|c| fields(&c));
    reg::visitors_content(current.as_ref(), &fields(change)).map(|v| out(&Value::Object(v)))
}
