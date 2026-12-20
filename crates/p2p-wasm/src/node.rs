//! Node policy and state. The host retains the sockets, signing keys and store transactions.
use rchat_p2p::node::{
    self,
    contacts::{self, Contact},
    dial::{self, Dialer},
    hello::{self, Peer},
};
use serde_json::{Value, from_str, json, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = dmRoomId)]
pub fn dm_room_id(a: &str, b: &str) -> Option<String> {
    node::room_id(a, b)
}

#[wasm_bindgen(js_name = peerConversations)]
pub fn conversations(me: &str, rows: &str, pins: &str) -> Result<String, JsError> {
    let list = node::conversations(me, &from_str::<Vec<_>>(rows)?, &from_str::<Vec<_>>(pins)?)
        .ok_or_else(|| JsError::new("bad identity key"))?;
    Ok(list.to_string())
}

#[wasm_bindgen(js_name = pipeAsk)]
pub fn pipe_ask(payload: &str) -> Option<String> {
    node::pipe_ask(&from_str(payload).ok()?).map(|ask| ask.to_string())
}

#[wasm_bindgen(js_name = foldName)]
pub fn fold_name(value: &str) -> String {
    contacts::fold(value)
}

#[wasm_bindgen(js_name = cleanIntro)]
pub fn clean_intro(raw: &str, max: usize) -> String {
    contacts::clean_intro(raw, max)
}

#[wasm_bindgen(js_name = contactLookalike)]
pub fn contact_lookalike(
    rows: &str,
    contact: &str,
    before: Option<String>,
) -> Result<Option<String>, JsError> {
    let before = before.as_deref().map(from_str).transpose()?;
    Ok(contacts::lookalike(
        &from_str::<Vec<_>>(rows)?,
        &from_str(contact)?,
        before.as_ref(),
    ))
}

fn values(s: &str) -> Result<Vec<Value>, JsError> {
    Ok(from_str(s)?)
}

#[wasm_bindgen(js_name = mergeCerts)]
pub fn merge_certs(
    have: &str,
    add: &str,
    ik: &str,
    revs: &str,
    max: usize,
) -> Result<String, JsError> {
    Ok(to_string(&contacts::merge_certs(
        values(have)?,
        values(add)?,
        ik,
        &values(revs)?,
        max,
    ))?)
}

#[wasm_bindgen(js_name = mergeRevocations)]
pub fn merge_revocations(have: &str, add: &str, ik: &str, max: usize) -> Result<String, JsError> {
    Ok(to_string(&contacts::merge_revocations(
        values(have)?,
        values(add)?,
        ik,
        max,
    ))?)
}

#[wasm_bindgen(js_name = blankContact)]
pub fn blank_contact(ik: String, now: f64, host: String) -> String {
    json!(Contact::blank(ik, now, host)).to_string()
}

#[wasm_bindgen(js_name = changeContact)]
pub fn change_contact(have: &str, change: &str) -> Result<Option<String>, JsError> {
    let contact: Contact = from_str(have)?;
    Ok(contact
        .apply(from_str(change)?)
        .map(|updated| json!(updated).to_string()))
}

#[wasm_bindgen(js_name = contactRequest)]
pub fn contact_request(
    have: Option<String>,
    request: &str,
    now: f64,
    limits: &str,
) -> Result<String, JsError> {
    let have = have.as_deref().map(from_str).transpose()?;
    let out = match contacts::request(have, from_str(request)?, now, &from_str(limits)?) {
        Ok((kind, contact)) => json!({"kind":kind,"contact":contact}),
        Err(why) => json!({"kind":"dropped","why":why}),
    };
    Ok(out.to_string())
}

#[wasm_bindgen(js_name = overflowRequests)]
pub fn overflow_requests(rows: &str, max: usize) -> Result<String, JsError> {
    Ok(to_string(&contacts::overflow(
        &from_str::<Vec<_>>(rows)?,
        max,
    ))?)
}

#[wasm_bindgen(js_name = identityConflict)]
pub fn identity_conflict(dk: &str, ours: &str, certs: &str, revs: &str) -> Result<bool, JsError> {
    Ok(hello::conflict(
        dk,
        &values(ours)?,
        &values(certs)?,
        &values(revs)?,
    ))
}

#[wasm_bindgen(js_name = sendHello)]
pub fn send_hello(peer: &str, fields: &str, max: usize) -> Result<String, JsError> {
    Ok(from_str::<Peer>(peer)?
        .hello(&from_str(fields)?, max)
        .to_string())
}

#[wasm_bindgen(js_name = sendProfile)]
pub fn send_profile(peer: &str, fields: &str) -> Result<String, JsError> {
    Ok(from_str::<Peer>(peer)?
        .profile(&from_str(fields)?)
        .to_string())
}

#[wasm_bindgen(js_name = readHello)]
pub fn read_hello(msg: &str, ik: &str, dk: &str, cert: &str, max: usize) -> Option<String> {
    hello::read(&from_str(msg).ok()?, ik, dk, from_str(cert).ok()?, max)
        .map(|answer| answer.to_string())
}

#[wasm_bindgen(js_name = sendYours)]
pub fn send_yours(certs: &str, revs: &str, max: usize) -> Result<String, JsError> {
    Ok(hello::yours(&from_str(certs)?, &from_str(revs)?, max).to_string())
}

#[wasm_bindgen(js_name = checkYours)]
pub fn check_yours(
    msg: &str,
    ik: &str,
    dk: &str,
    ours: &str,
    max: usize,
) -> Result<String, JsError> {
    Ok(hello::check_yours(
        &from_str(msg).unwrap_or_default(),
        ik,
        dk,
        &values(ours)?,
        max,
    )
    .to_string())
}

#[wasm_bindgen(js_name = offerDevice)]
pub fn offer_device(
    src: &str,
    to: &str,
    proof: &str,
    relays: &str,
    now: f64,
    skew: f64,
) -> Option<String> {
    hello::offer_device(
        src,
        to,
        &from_str(proof).ok()?,
        &from_str::<Vec<_>>(relays).ok()?,
        now,
        skew,
    )
}

#[wasm_bindgen(js_name = sasRoute)]
pub fn sas_route(start: bool, live: bool, mutual: bool, same_peer: bool, same_txn: bool) -> String {
    hello::sas_route(start, live, mutual, same_peer, same_txn).into()
}

#[wasm_bindgen(js_name = nodeBudget)]
pub fn node_budget(limits: &str, rooms: usize) -> Result<String, JsError> {
    Ok(to_string(&from_str::<dial::Limits>(limits)?.budget(rooms))?)
}

#[wasm_bindgen(js_name = nodeVictim)]
pub fn node_victim(held: &str, new: &str, budget: &str) -> Result<Option<i32>, JsError> {
    Ok(from_str::<dial::Budget>(budget)?.victim(&from_str::<Vec<_>>(held)?, &from_str(new)?))
}

#[wasm_bindgen(js_name = probeOld)]
pub fn probe_old(
    mine: &str,
    peer: &str,
    initiated: bool,
    other: &str,
    old_initiated: bool,
) -> bool {
    dial::probe_old(mine, peer, initiated, other, old_initiated)
}

#[wasm_bindgen]
#[derive(Default)]
pub struct NodeDialer(Dialer);
#[wasm_bindgen]
impl NodeDialer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn dialing(&self, ik: &str) -> bool {
        self.0.dialing(ik)
    }
    pub fn available(&self, ik: &str, now: f64, immediate: bool) -> bool {
        self.0.available(ik, now, immediate)
    }
    pub fn slots(&self, live: usize, max: usize, in_flight: usize, priority: bool) -> usize {
        self.0.slots(live, max, in_flight, priority)
    }
    pub fn begin(&mut self, ik: &str) -> Option<u32> {
        self.0.begin(ik)
    }
    pub fn current(&self, ik: &str, generation: u32) -> bool {
        self.0.current(ik, generation)
    }
    pub fn end(
        &mut self,
        ik: &str,
        generation: u32,
        retry: bool,
        now: f64,
        backoff: &str,
    ) -> Result<(), JsError> {
        self.0
            .end(ik, generation, retry, now, &from_str::<Vec<_>>(backoff)?);
        Ok(())
    }
    pub fn ready(&mut self, ik: &str) {
        self.0.ready(ik)
    }
    pub fn forget(&mut self, ik: &str) {
        self.0.forget(ik)
    }
    pub fn halt(&mut self) {
        self.0.halt()
    }
    pub fn reset(&mut self) {
        self.0.reset()
    }
    pub fn offered(&mut self, peer: &str, now: f64, pinned: bool) -> u8 {
        self.0.offered(peer, now, pinned)
    }
    pub fn fallback(&mut self, peer: String, until: f64) {
        self.0.fallback(peer, until)
    }
    pub fn remember(&mut self, ik: String, nonce: String) {
        self.0.remember(ik, nonce)
    }
    pub fn verified(&mut self, ik: &str, nonce: &str) -> bool {
        self.0.verified(ik, nonce)
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct OfferGate(dial::OfferGate);
#[wasm_bindgen]
impl OfferGate {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn check(&mut self, now: f64, per_minute: usize) -> bool {
        self.0.check(now, per_minute)
    }
    pub fn hold(&mut self, who: String, max: usize, per_peer: usize) -> bool {
        self.0.hold(who, max, per_peer)
    }
    pub fn release(&mut self, who: &str) {
        self.0.release(who)
    }
}
