//! Blob roots, the have filter, the gossip order, reconciliation, presence and contact cards,
//! for the page and the workers. Lists cross as JSON text.

use rchat_p2p::proto::card;
use rchat_p2p::proto::hashing::{self, Candidate};
use rchat_p2p::proto::presence::{self, Entry, Proof, Signed};
use rchat_p2p::proto::reconcile::{self, Range};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

fn val(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn strings(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

fn out(value: &Value) -> String {
    value.to_string()
}

#[wasm_bindgen(js_name = blobRootOf)]
pub fn blob_root_of(size: f64, flat: &[u8]) -> String {
    hashing::blob_root_of(size as u64, flat)
}

#[wasm_bindgen(js_name = haveFilter)]
pub fn have_filter(ids: &str) -> String {
    hashing::have_filter(&strings(ids))
}

/// A peer's filter of the event ids it holds.
#[wasm_bindgen]
pub struct HaveFilter {
    f: hashing::HaveFilter,
}

#[wasm_bindgen]
impl HaveFilter {
    pub fn read(raw: &str) -> Option<HaveFilter> {
        hashing::HaveFilter::read(raw).map(|f| HaveFilter { f })
    }

    #[wasm_bindgen(js_name = mayHave)]
    pub fn may_have(&self, id: &str) -> bool {
        self.f.may_have(id)
    }
}

#[wasm_bindgen]
pub fn salted(salt: &str, ik: &str) -> f64 {
    hashing::salted(salt, ik)
}

fn candidates(list: &str) -> Vec<Candidate> {
    match val(list) {
        Value::Array(items) => items
            .iter()
            .map(|c| Candidate {
                ik: c["ik"].as_str().unwrap_or("").to_string(),
                shared: c["shared"].as_f64().unwrap_or(0.0),
                moderator: c["moderator"] == Value::Bool(true),
                live: c["live"] == Value::Bool(true),
                up: c["up"].as_f64().unwrap_or(0.0),
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[wasm_bindgen(js_name = weightOf)]
pub fn weight_of(c: &str) -> f64 {
    candidates(&format!("[{c}]"))
        .first()
        .map_or(0.0, hashing::weight_of)
}

/// The places of `list` in the order gossip picks them.
#[wasm_bindgen(js_name = rankCandidates)]
pub fn rank_candidates(list: &str, salt: &str) -> String {
    let all = candidates(list);
    let ranked = hashing::rank_candidates(&all, salt);
    let mut taken = vec![false; all.len()];
    let order: Vec<usize> = ranked
        .iter()
        .map(|c| {
            let at = (0..all.len())
                .find(|i| !taken[*i] && all[*i].ik == c.ik)
                .expect("a candidate of the list");
            taken[at] = true;
            at
        })
        .collect();
    out(&json!(order))
}

// ----- Reconciliation -----

fn ranges_of(text: &str) -> Vec<Range> {
    reconcile::parse_ranges(&val(text), usize::MAX).unwrap_or_default()
}

fn ranges_text(ranges: &[Range]) -> String {
    out(&json!(ranges.iter().map(Range::value).collect::<Vec<_>>()))
}

/// A sorted set of event ids with their fingerprints.
#[wasm_bindgen]
pub struct IdSet {
    s: reconcile::IdSet,
}

#[wasm_bindgen]
impl IdSet {
    #[wasm_bindgen(constructor)]
    pub fn new(ids: &str) -> IdSet {
        IdSet {
            s: reconcile::IdSet::new(strings(ids)),
        }
    }

    pub fn ids(&self) -> String {
        out(&json!(self.s.ids))
    }

    pub fn size(&self) -> usize {
        self.s.len()
    }

    pub fn has(&self, id: &str) -> bool {
        self.s.has(id)
    }

    pub fn at(&self, bound: Option<String>) -> usize {
        self.s.at(bound.as_deref())
    }

    pub fn fp(&self, a: usize, b: usize) -> String {
        self.s.fp(a, b)
    }

    pub fn split(&self, lo: &str, hi: Option<String>) -> String {
        ranges_text(&self.s.split(lo, hi.as_deref()))
    }

    pub fn answer(&self, ranges: &str) -> String {
        ranges_text(&reconcile::answer(&self.s, &ranges_of(ranges)))
    }

    /// `{next, need, have}` of an answer.
    pub fn follow(&self, ranges: &str) -> String {
        let mut learned = reconcile::Learned::default();
        let next = reconcile::follow(&self.s, &ranges_of(ranges), &mut learned);
        let next: Vec<Value> = next.iter().map(Range::value).collect();
        out(&json!({ "next": next, "need": learned.need, "have": learned.have }))
    }
}

/// Ranges as a frame carries them: none when a known field is malformed.
#[wasm_bindgen(js_name = parseRanges)]
pub fn parse_ranges(x: &str, max: usize) -> Option<String> {
    reconcile::parse_ranges(&val(x), max).map(|r| ranges_text(&r))
}

/// The asking side of a reconciliation.
#[wasm_bindgen]
pub struct Reconciler {
    r: reconcile::Reconciler,
}

#[wasm_bindgen]
impl Reconciler {
    #[wasm_bindgen(constructor)]
    pub fn new(ids: &str) -> Reconciler {
        Reconciler {
            r: reconcile::Reconciler::new(reconcile::IdSet::new(strings(ids))),
        }
    }

    #[wasm_bindgen(js_name = next)]
    pub fn question(&mut self) -> Option<String> {
        self.r.question().map(|q| ranges_text(&q))
    }

    pub fn take(&mut self, answer: &str) {
        self.r.take(&ranges_of(answer));
    }

    /// `{need, have, levels, frames}`.
    pub fn learned(&self) -> String {
        let l = &self.r.learned;
        out(&json!({
            "need": l.need, "have": l.have, "levels": self.r.levels, "frames": self.r.frames,
        }))
    }
}

// ----- Presence -----

fn entries(text: &str) -> Vec<Entry> {
    match val(text) {
        Value::Array(items) => items
            .iter()
            .filter_map(|e| Some((e[0].as_str()?.to_string(), e[1].as_f64()?, e[2].as_f64()?)))
            .collect(),
        _ => Vec::new(),
    }
}

fn signed_of(e: &Value) -> Option<Signed> {
    Some((
        e[0].as_str()?.to_string(),
        e[1].as_f64()?,
        e[2].as_f64()?,
        e[3].as_f64()?,
        e[4].as_str()?.to_string(),
        e[5].as_str()?.to_string(),
    ))
}

/// Who is online in a room, as heard over its links.
#[wasm_bindgen]
pub struct Presence {
    p: presence::Presence,
}

#[wasm_bindgen]
impl Presence {
    #[wasm_bindgen(constructor)]
    pub fn new(me: &str, ttl: f64, max: usize, step: f64) -> Presence {
        Presence {
            p: presence::Presence::new(me, ttl, max, step),
        }
    }

    pub fn seen(&mut self, ik: &str, at: f64, hops: f64) {
        self.p.seen(ik, at, hops);
    }

    pub fn newer(&self, ik: &str, n: f64) -> bool {
        self.p.newer(ik, n)
    }

    pub fn proven(&mut self, ik: &str, at: f64, hops: f64, n: f64, dk: &str, sig: &str) -> bool {
        let proof = Proof {
            n,
            dk: dk.to_string(),
            sig: sig.to_string(),
        };
        self.p.proven(ik, at, hops, proof)
    }

    pub fn online(&self, now: f64) -> String {
        out(&json!(self.p.online(now)))
    }

    pub fn prune(&mut self, now: f64) -> bool {
        self.p.prune(now)
    }

    pub fn forget(&mut self, link: u32) {
        self.p.forget(link);
    }

    /// `only`: the members the link may hear of, as JSON, or none for all.
    pub fn frame(&mut self, link: u32, now: f64, me: bool, only: Option<String>) -> String {
        let allowed = only.map(|o| strings(&o));
        let check = |ik: &str| allowed.as_ref().is_none_or(|a| a.iter().any(|x| x == ik));
        let frame = self.p.frame(link, now, me, Some(&check));
        let rows: Vec<Value> = frame.iter().map(|(a, b, c)| json!([a, b, c])).collect();
        out(&json!(rows))
    }

    /// `mine`: our own claim `[n, dk, sig]`, or none when we appear offline.
    #[wasm_bindgen(js_name = signedFrame)]
    pub fn signed_frame(
        &mut self,
        link: u32,
        now: f64,
        mine: Option<String>,
        only: Option<String>,
    ) -> String {
        let mine = mine.map(|m| val(&m)).and_then(|m| {
            Some(Proof {
                n: m[0].as_f64()?,
                dk: m[1].as_str()?.to_string(),
                sig: m[2].as_str()?.to_string(),
            })
        });
        let allowed = only.map(|o| strings(&o));
        let check = |ik: &str| allowed.as_ref().is_none_or(|a| a.iter().any(|x| x == ik));
        let frame = self.p.signed_frame(link, now, mine.as_ref(), Some(&check));
        let rows: Vec<Value> = frame
            .iter()
            .map(|(a, b, c, d, e, f)| json!([a, b, c, d, e, f]))
            .collect();
        out(&json!(rows))
    }

    /// `ok`: the members whose entries count, as JSON, or none for all.
    pub fn take(&mut self, list: &str, now: f64, ok: Option<String>) -> bool {
        let allowed = ok.map(|o| strings(&o));
        let check = |ik: &str| allowed.as_ref().is_none_or(|a| a.iter().any(|x| x == ik));
        self.p.take(&entries(list), now, Some(&check))
    }

    /// The time a signed entry would be heard at, when it may be news before its proof is
    /// checked.
    #[wasm_bindgen(js_name = signedNews)]
    pub fn signed_news(&self, entry: &str, now: f64) -> Option<f64> {
        signed_of(&val(entry)).and_then(|e| self.p.signed_news(&e, now))
    }

    /// Takes a signed entry whose proof was checked: whether it is a member not heard of
    /// before.
    #[wasm_bindgen(js_name = takeProven)]
    pub fn take_proven(&mut self, entry: &str, at: f64) -> bool {
        signed_of(&val(entry)).is_some_and(|e| self.p.take_proven(&e, at))
    }

    /// Every member heard of, for the caller's `only` and `ok` lists.
    pub fn heard(&self) -> String {
        out(&json!(self.p.members()))
    }
}

// ----- Contact cards and verification codes -----

#[wasm_bindgen(js_name = inflateRaw)]
pub fn inflate_raw(input: &[u8], max: usize) -> Result<Vec<u8>, JsError> {
    card::inflate_raw(input, max).map_err(|e| JsError::new(e.text()))
}

#[wasm_bindgen(js_name = storeRaw)]
pub fn store_raw(data: &[u8]) -> Vec<u8> {
    card::store_raw(data)
}

#[wasm_bindgen(js_name = checkCard)]
pub fn check_card(x: &str) -> Option<String> {
    card::check_card(&val(x)).map(|c| out(&c))
}

#[wasm_bindgen(js_name = decodeCard)]
pub fn decode_card(text: &str) -> Option<String> {
    card::decode_card(text).map(|c| out(&c))
}

#[wasm_bindgen(js_name = verifyCode)]
pub fn verify_code(mine: &str, theirs: &str, nonce: &[u8]) -> Option<String> {
    card::verify_code(mine, theirs, nonce)
}

#[wasm_bindgen(js_name = parseVerifyCode)]
pub fn parse_verify_code(text: &str) -> Option<String> {
    card::parse_verify_code(text).map(|v| out(&v))
}
