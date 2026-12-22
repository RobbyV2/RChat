//! Sync decisions stay on the Rust link. Only identifiers and small frame fields cross here.
//! The page owns sessions, timers, the event payloads and its storage transactions.

use rchat_p2p::proto::reconcile::{self, Range};
use rchat_p2p::sync::{
    Events, Link,
    gossip::Overlay,
    heads::{Frontier, Received},
};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

fn ids(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

fn ranges(text: &str, max: usize) -> Option<Vec<Range>> {
    reconcile::parse_ranges(&serde_json::from_str(text).ok()?, max)
}

fn values(list: &[Range]) -> Vec<Value> {
    list.iter().map(Range::value).collect()
}

#[wasm_bindgen(js_name = headsDigest)]
pub fn heads_digest(frontier: &str) -> Result<String, JsError> {
    let lists: Frontier = serde_json::from_str(frontier)?;
    Ok(lists.digest())
}

#[wasm_bindgen]
pub struct SyncLink(Link);

#[wasm_bindgen]
impl SyncLink {
    #[wasm_bindgen(constructor)]
    pub fn new(limits: &str) -> Result<SyncLink, JsError> {
        Ok(Self(Link::new(serde_json::from_str(limits)?)))
    }

    pub fn announce(&mut self, frontier: &str, options: &str) -> Result<String, JsError> {
        let msg = self.0.heads.announce(
            serde_json::from_str(frontier)?,
            self.0.limits.heads_max,
            serde_json::from_str(options)?,
        );
        Ok(serde_json::to_string(&msg)?)
    }

    pub fn receive(&mut self, frame: &str, now: f64) -> String {
        let Ok(msg) = serde_json::from_str(frame) else {
            return "malformed".into();
        };
        match self.0.receive(msg, now) {
            Received::Ask => "ask",
            Received::Malformed => "malformed",
            Received::Answer => "answer",
            Received::Current => "current",
        }
        .to_owned()
    }

    pub fn peer(&self) -> String {
        json!(self.0.heads.peer).to_string()
    }
    pub fn hd(&self) -> bool {
        self.0.heads.hd
    }
    pub fn cp(&self) -> bool {
        self.0.heads.cp
    }
    pub fn rs(&self) -> bool {
        self.0.heads.rs
    }

    pub fn begin(&mut self, from: &str, state: bool, others: usize) -> Option<String> {
        self.0
            .begin(ids(from), state, others)
            .map(|t| json!(t).to_string())
    }

    #[wasm_bindgen(js_name = beginBulk)]
    pub fn begin_bulk(&mut self, from: &str, limit: usize) -> Option<String> {
        self.0
            .begin_bulk(ids(from), limit)
            .map(|t| json!(t).to_string())
    }

    pub fn want(&mut self, rid: f64, held: &str, others: &str) -> Option<String> {
        self.0
            .want(rid as u64, ids(held), ids(others))
            .map(|w| json!(w).to_string())
    }

    pub fn expand(&self, from: &str, have: &str, raw: &str, state: bool) -> Option<String> {
        self.0
            .expand(ids(from), ids(have), raw, state)
            .map(|v| json!(v).to_string())
    }

    pub fn get(&mut self, want: &str) -> Option<String> {
        self.0.get(ids(want)).map(|g| json!(g).to_string())
    }

    pub fn events(
        &mut self,
        rid: f64,
        count: usize,
        bytes: f64,
        more: bool,
        denied: bool,
    ) -> String {
        match self
            .0
            .events(rid as u64, count, bytes as usize, more, denied)
        {
            Events::Unentitled => "unentitled",
            Events::Volume => "volume",
            Events::State => "state",
            Events::History => "history",
        }
        .to_owned()
    }

    pub fn finish(&mut self, rid: f64, added: Option<usize>) -> String {
        json!(self.0.pulls.finish(rid as u64, added)).to_string()
    }

    pub fn pulling(&self) -> bool {
        self.0.pulls.pulling()
    }
    pub fn state(&self) -> bool {
        self.0.pulls.state()
    }
    pub fn held(&self) -> bool {
        self.0.pulls.held
    }
    pub fn horizon(&self) -> bool {
        self.0.at_horizon()
    }
    pub fn reset(&mut self) {
        self.0.pulls.pulled = 0;
    }
    pub fn unavailable(&self, id: &str) -> bool {
        self.0.pulls.unavailable.contains(id)
    }
    pub fn refuse(&mut self, id: String) {
        self.0.pulls.unavailable.insert(id);
    }
    pub fn clear(&mut self) {
        self.0.pulls.unavailable.clear();
    }
    pub fn later(&mut self, id: String) {
        self.0.pulls.later.insert(id);
    }
    pub fn retry(&mut self, list: Option<String>) {
        self.0.pulls.retry(list.as_deref().map(ids));
    }

    pub fn reconcile(&self, now: f64, heads: usize) -> bool {
        self.0.reconcile(now, heads)
    }
    pub fn asking(&self) -> bool {
        self.0.ranges.asking()
    }
    pub fn start(&mut self, now: f64, held: &str) -> bool {
        self.0.start(now, ids(held))
    }
    pub fn pending(&self) -> bool {
        self.0.ranges.pending()
    }
    pub fn need(&self) -> Option<String> {
        self.0.need().map(|n| json!(n).to_string())
    }
    #[wasm_bindgen(js_name = fetchNeed)]
    pub fn fetch_need(&mut self, held: &str) -> Option<String> {
        self.0.fetch_need(ids(held)).map(|g| json!(g).to_string())
    }
    pub fn question(&mut self) -> Option<String> {
        self.0
            .question()
            .map(|(rid, q)| json!({"rid": rid, "ranges": values(&q)}).to_string())
    }
    pub fn expects(&self, rid: f64) -> bool {
        self.0.ranges.expects(rid as u64)
    }
    pub fn take(&mut self, rid: f64, answer: &str) -> bool {
        ranges(answer, reconcile::RANGES_MAX).is_some_and(|a| self.0.ranges.take(rid as u64, &a))
    }
    pub fn valid(&self, query: &str) -> bool {
        ranges(query, reconcile::ASK_MAX).is_some()
    }
    pub fn fresh(&self, now: f64) -> bool {
        self.0.ranges.fresh(now)
    }
    pub fn answer(&mut self, now: f64, held: Option<String>, query: &str) -> Option<String> {
        let q = ranges(query, reconcile::ASK_MAX)?;
        let a = self.0.ranges.answer(now, held.as_deref().map(ids), &q)?;
        Some(json!(values(&a)).to_string())
    }

    pub fn serve(&mut self) -> bool {
        self.0.serve()
    }
    pub fn served(&mut self) {
        self.0.served();
    }
    #[wasm_bindgen(js_name = askCp)]
    pub fn ask_cp(&mut self, at: f64) {
        self.0.checkpoint.ask(at as u64);
    }
    #[wasm_bindgen(js_name = cpAt)]
    pub fn cp_at(&self) -> Option<f64> {
        self.0.checkpoint.at.map(|at| at as f64)
    }
    #[wasm_bindgen(js_name = cpDone)]
    pub fn cp_done(&mut self) {
        self.0.checkpoint.at = None;
    }
    #[wasm_bindgen(js_name = cpLate)]
    pub fn cp_late(&self) -> bool {
        self.0.checkpoint.late()
    }
    #[wasm_bindgen(js_name = serveCp)]
    pub fn serve_cp(&mut self, n: usize) -> bool {
        self.0.checkpoint.serve(n)
    }
    #[wasm_bindgen(js_name = inFlight)]
    pub fn in_flight(&self) -> String {
        json!(self.0.in_flight).to_string()
    }
    pub fn push(&mut self, id: String, bytes: f64) -> bool {
        self.0.push(id, bytes as usize)
    }
    pub fn ack(&mut self, list: &str) {
        self.0.ack(&ids(list));
    }
    pub fn enqueue(&mut self, bytes: f64) -> bool {
        self.0.enqueue(bytes as usize)
    }
    pub fn processed(&mut self, bytes: usize) {
        self.0.processed(bytes);
    }
}

#[wasm_bindgen]
pub struct GossipOverlay(Overlay);

#[wasm_bindgen]
impl GossipOverlay {
    #[wasm_bindgen(constructor)]
    pub fn new(limits: &str) -> Result<GossipOverlay, JsError> {
        Ok(Self(Overlay::new(serde_json::from_str(limits)?)))
    }

    pub fn prefer(&mut self, room: &str, ik: String, now: f64) {
        self.0.prefer(room, ik, now);
    }
    pub fn settled(&mut self, room: &str, ik: &str) {
        self.0.room(room).settled(ik);
    }
    pub fn preferred(&mut self, room: &str, now: f64) -> String {
        json!(self.0.room(room).preferred(now)).to_string()
    }
    pub fn prefers(&mut self, room: &str, ik: &str, now: f64) -> bool {
        self.0.room(room).prefers(ik, now)
    }
    pub fn keeps(&mut self, room: &str, ik: &str, now: f64, needs: bool) -> bool {
        let ms = self.0.limits.prefer_ms;
        self.0.room(room).keeps(ik, now, needs, ms)
    }
    pub fn ask(&mut self, room: &str, ik: String, now: f64) {
        let until = now + self.0.limits.ask_ms;
        self.0.room(room).ask(ik, until);
    }
    pub fn answered(&mut self, room: &str, ik: &str, now: f64, busy: bool) {
        let until = busy.then_some(now + self.0.limits.busy_ms);
        self.0.room(room).answered(ik, until);
    }
    pub fn busy(&mut self, room: &str, ik: &str, now: f64) -> bool {
        self.0.room(room).busy(ik, now)
    }
    pub fn requested(&mut self, room: &str, ik: &str, now: f64) -> bool {
        self.0.room(room).requested(ik, now)
    }
    pub fn outgoing(&mut self, room: &str, ik: &str, linked: bool) {
        self.0.room(room).outgoing(ik, linked);
    }
    pub fn need(
        &mut self,
        room: &str,
        now: f64,
        cap: usize,
        target: usize,
        live: usize,
        flying: usize,
    ) -> usize {
        self.0.room(room).need(now, cap, target, live, flying)
    }
    pub fn victims(
        &mut self,
        room: &str,
        ranked: &str,
        links: &str,
        count: usize,
    ) -> Result<String, JsError> {
        let links: Vec<(String, bool)> = serde_json::from_str(links)?;
        Ok(json!(self.0.room(room).victims(&ids(ranked), &links, count)).to_string())
    }
    pub fn resample(&mut self, room: &str, keep: &str, now: f64) -> String {
        json!(self.0.room(room).resample(&ids(keep), now)).to_string()
    }
    pub fn leave(&mut self, room: &str) {
        self.0.leave(room);
    }
    pub fn close(&mut self, ik: &str) {
        self.0.close(ik);
    }
    pub fn prune(&mut self, now: f64) {
        self.0.prune(now);
    }
    pub fn allow(&mut self, session: u32, now: f64, incoming: bool) -> bool {
        self.0.allow(session, now, incoming)
    }
    pub fn relay(&mut self, key: &str, now: f64, on: bool, changed: bool, direct: bool) -> bool {
        self.0.relay(key, now, on, changed, direct)
    }
    pub fn clear(&mut self, key: &str) {
        self.0.clear(key);
    }
}
