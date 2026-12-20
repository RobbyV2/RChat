//! Inbox, identity badges and scheduled sends. Boxes, clocks, requests and database handles
//! remain with the host.
use rchat_p2p::inbox::{badge, rows, scheduled, threads};
use serde_json::{from_str, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = pingWhat)]
pub fn ping_what(raw: &str) -> Option<String> {
    Some(rows::what(&from_str(raw).ok()?)?.to_string())
}
#[wasm_bindgen(js_name = pingLog)]
pub fn ping_log(raw: &str) -> Result<String, JsError> {
    Ok(to_string(&rows::log(&from_str::<Vec<_>>(raw)?))?)
}
#[wasm_bindgen(js_name = pingUnread)]
pub fn ping_unread(seen: bool, thread: bool, seq: f64, read: f64) -> bool {
    rows::unread(seen, thread, seq, read)
}
#[wasm_bindgen(js_name = pingVisible)]
pub fn ping_visible(
    direct: bool,
    blocked: bool,
    peer: bool,
    contact: bool,
    joined: bool,
    channel: bool,
) -> bool {
    rows::visible(direct, blocked, peer, contact, joined, channel)
}
#[wasm_bindgen(js_name = pingInView)]
pub fn ping_in_view(
    kind: &str,
    filter: Option<String>,
    direct: bool,
    place: Option<String>,
) -> bool {
    rows::in_view(kind, filter.as_deref(), direct, place.as_deref())
}
#[wasm_bindgen(js_name = pingPage)]
pub fn ping_page(list: &str, cursor: Option<String>, size: usize) -> Result<String, JsError> {
    Ok(to_string(&rows::page(
        &from_str::<Vec<_>>(list)?,
        cursor.as_deref(),
        size,
    ))?)
}
#[wasm_bindgen(js_name = pingTargets)]
pub fn ping_targets(
    list: &str,
    shown: &str,
    filter: Option<String>,
    place: Option<String>,
) -> Result<String, JsError> {
    Ok(to_string(&rows::targets(
        &from_str::<Vec<_>>(list)?,
        &from_str::<Vec<_>>(shown)?,
        filter.as_deref(),
        place.as_deref(),
    ))?)
}
#[wasm_bindgen(js_name = pingCounts)]
pub fn ping_counts(keys: &str) -> Result<String, JsError> {
    Ok(to_string(&rows::counts(from_str(keys)?))?)
}
#[wasm_bindgen(js_name = pingDeltas)]
pub fn ping_deltas(entries: &str) -> Result<String, JsError> {
    Ok(to_string(&rows::deltas(from_str(entries)?))?)
}
#[wasm_bindgen(js_name = signedRoles)]
pub fn signed_roles(raw: &str) -> Result<String, JsError> {
    Ok(to_string(&rows::signed_roles(&from_str(raw)?))?)
}
#[wasm_bindgen(js_name = threadCandidates)]
pub fn thread_candidates(pings: &str, events: &str) -> Result<String, JsError> {
    Ok(to_string(&threads::candidates(
        &from_str::<Vec<_>>(pings)?,
        &from_str::<Vec<_>>(events)?,
    ))?)
}
#[wasm_bindgen(js_name = liveThreadPings)]
pub fn live_thread_pings(rows: &str, shown: &str) -> Result<String, JsError> {
    Ok(to_string(&threads::live(
        from_str(rows)?,
        &from_str(shown)?,
    ))?)
}
#[wasm_bindgen(js_name = deadThreadCounts)]
pub fn dead_thread_counts(counts: &str, pings: &str, live: &str) -> Result<String, JsError> {
    Ok(to_string(&threads::dead(
        from_str(counts)?,
        from_str(pings)?,
        &from_str(live)?,
    ))?)
}

#[wasm_bindgen(js_name = badgeState, unchecked_return_type = "'confirmed' | 'unchecked' | 'expired' | undefined")]
pub fn badge_state(exp: Option<f64>, waiting: bool, now: f64) -> Option<String> {
    badge::state(exp, waiting, now).map(str::to_owned)
}
#[wasm_bindgen(js_name = badgeSlot)]
pub fn badge_slot(raw: &str) -> Option<String> {
    to_string(&badge::Slot::parse(from_str(raw).ok()?)?).ok()
}
#[wasm_bindgen(js_name = badgeVerdict)]
pub fn badge_verdict(
    slot: &str,
    token: String,
    verdict: &str,
    now: f64,
) -> Result<String, JsError> {
    Ok(to_string(&from_str::<badge::Slot>(slot)?.apply(
        token,
        from_str(verdict)?,
        now as i64,
    ))?)
}
#[wasm_bindgen(js_name = badgeTwin)]
pub fn badge_twin(contacts: &str, ik: &str, sub: &str) -> Result<Option<String>, JsError> {
    Ok(badge::twin(&from_str::<Vec<_>>(contacts)?, ik, sub).map(str::to_owned))
}
#[wasm_bindgen(js_name = badgeAction, unchecked_return_type = "'warn' | 'check' | 'todo' | 'recheck' | 'forget' | undefined")]
pub fn badge_action(
    slot: &str,
    limits: &str,
    now: f64,
    offer: Option<String>,
) -> Result<Option<String>, JsError> {
    Ok(from_str::<badge::Policy>(limits)?
        .action(&from_str(slot)?, now, offer.as_deref())
        .map(str::to_owned))
}
#[wasm_bindgen(js_name = ownBadgeAction, unchecked_return_type = "'disable' | 'refresh' | undefined")]
pub fn own_badge_action(
    own: &str,
    ik: &str,
    sub: Option<String>,
    now: f64,
    refresh_ms: f64,
) -> Result<Option<String>, JsError> {
    Ok(badge::own_action(&from_str(own)?, ik, sub.as_deref(), now, refresh_ms).map(str::to_owned))
}

#[wasm_bindgen(js_name = draftTarget)]
pub fn draft_target(key: &str) -> Option<String> {
    to_string(&scheduled::target(key)?).ok()
}
#[wasm_bindgen(js_name = readScheduled)]
pub fn read_scheduled(raw: &str) -> Option<String> {
    Some(scheduled::read(&from_str(raw).ok()?)?.to_string())
}
#[wasm_bindgen(js_name = changeScheduled)]
pub fn change_scheduled(row: &str, action: &str) -> Result<String, JsError> {
    Ok(to_string(&scheduled::change(
        from_str(row)?,
        from_str(action)?,
    ))?)
}
#[wasm_bindgen(js_name = scheduledWake)]
pub fn scheduled_wake(rows: &str, now: f64) -> Result<Option<f64>, JsError> {
    Ok(scheduled::wake(&from_str::<Vec<_>>(rows)?, now))
}
#[wasm_bindgen(js_name = scheduledDue, unchecked_return_type = "'send' | 'missed' | undefined")]
pub fn scheduled_due(state: &str, next: f64, now: f64, late: f64) -> Option<String> {
    scheduled::due(state, next, now, late).map(str::to_owned)
}
#[wasm_bindgen(js_name = scheduledSplit)]
pub fn scheduled_split(row: &str) -> Result<String, JsError> {
    Ok(to_string(&scheduled::split(from_str(row)?))?)
}
