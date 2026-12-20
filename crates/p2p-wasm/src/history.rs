//! Synchronous decisions for a transaction over the browser's room history. Blobs,
//! sealed event bodies and non-extractable keys stay in the browser.
use rchat_p2p::history::{self, dag, inbox, search, shares};
use rchat_p2p::proto::purge::{self, Purge, PurgeTarget};
use serde_json::{from_str, json, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = historyPosition)]
pub fn position(entry: &str) -> Result<Option<String>, JsError> {
    let entry: dag::Insertion = from_str(entry)?;
    Ok(entry.position().map(|p| to_string(&p)).transpose()?)
}

#[wasm_bindgen(js_name = historyFrontier)]
pub fn frontier(current: &str, arrival: &str) -> Result<String, JsError> {
    let current: dag::Frontier = from_str(current)?;
    Ok(to_string(&current.insert(from_str(arrival)?))?)
}

#[wasm_bindgen(js_name = historyFull)]
pub fn full(current: &str, incoming: Option<f64>) -> Result<Option<String>, JsError> {
    let current: dag::Budget = from_str(current)?;
    Ok(current.full(incoming).map(str::to_owned))
}

#[wasm_bindgen(js_name = historyChain)]
pub fn chain(current: &str, id: String, seq: f64, acl: bool) -> Result<String, JsError> {
    let current: Option<dag::Chain> = from_str(current)?;
    Ok(to_string(
        &current.unwrap_or_default().insert(id, seq as i64, acl),
    )?)
}

#[wasm_bindgen(js_name = evictionOrder)]
pub fn eviction(keys: &str, amounts: &str, me: &str) -> Result<String, JsError> {
    Ok(to_string(&dag::eviction_order(
        from_str(keys)?,
        from_str(amounts)?,
        me,
    ))?)
}

#[wasm_bindgen]
pub struct HistoryWalk(dag::Walk);

#[wasm_bindgen]
impl HistoryWalk {
    #[wasm_bindgen(constructor)]
    pub fn new(
        start: &str,
        stop: &str,
        targets: &str,
        steps: f64,
        count: f64,
        bytes: f64,
    ) -> Result<HistoryWalk, JsError> {
        Ok(Self(dag::Walk::new(
            from_str(start)?,
            from_str(stop)?,
            from_str(targets)?,
            steps as usize,
            count as usize,
            bytes as usize,
        )))
    }
    pub fn request(&mut self) -> Option<String> {
        self.0.request()
    }
    pub fn visit(
        &mut self,
        id: String,
        depth: f64,
        parents: &str,
        size: Option<f64>,
    ) -> Result<(), JsError> {
        self.0.visit(
            dag::Head {
                id,
                depth: depth as i64,
            },
            from_str(parents)?,
            size.map(|n| n as usize),
        );
        Ok(())
    }
    pub fn finish(self) -> Result<String, JsError> {
        Ok(to_string(&self.0.finish())?)
    }
}

#[wasm_bindgen(js_name = copyReceipt)]
pub fn copy_receipt(follow: &str, original: &str) -> String {
    history::copy_receipt(follow, original)
}

#[wasm_bindgen(js_name = expiresMs)]
pub fn expires_ms(sent: f64, received: f64, seconds: f64) -> Option<f64> {
    history::expires_ms(sent, received, seconds)
}

#[wasm_bindgen(js_name = historyExpired)]
pub fn expired(deadline: Option<f64>, already: bool, now: f64) -> bool {
    history::expired(deadline, already, now)
}

#[wasm_bindgen(js_name = historyShorten)]
pub fn shorten(deadline: Option<f64>, until: Option<f64>) -> Option<f64> {
    history::shorten(deadline, until)
}

#[wasm_bindgen(js_name = historyCopyStep, unchecked_return_type = "'target' | 'thread' | 'omit' | 'keep'")]
pub fn copy_step(
    #[wasm_bindgen(unchecked_param_type = "'event' | 'target' | 'thread'")] relation: &str,
    same_room: bool,
    timed: bool,
    expired: bool,
    follow_edit: bool,
    target: bool,
    thread: bool,
) -> String {
    history::copy_step(
        relation,
        same_room,
        timed,
        expired,
        follow_edit,
        target,
        thread,
    )
    .into()
}

#[wasm_bindgen(js_name = shareLive)]
pub fn live(rows: &str, now: f64, hour_ms: f64, hours: f64) -> Result<String, JsError> {
    Ok(to_string(&shares::live(
        &from_str(rows)?,
        now,
        hour_ms,
        hours,
    ))?)
}

#[wasm_bindgen(js_name = shareTotal)]
pub fn total(rows: &str) -> Result<String, JsError> {
    let rows: shares::Share = from_str(rows)?;
    let (n, b) = shares::total(&rows);
    Ok(json!({"n":n,"b":b}).to_string())
}

#[wasm_bindgen(js_name = shareAdd)]
pub fn add(rows: &str, now: f64, bytes: f64, hour_ms: f64) -> Result<String, JsError> {
    Ok(to_string(&shares::add(
        from_str(rows)?,
        now,
        bytes,
        hour_ms,
    ))?)
}

#[wasm_bindgen(js_name = withinShare)]
pub fn within(
    rows: &str,
    bytes: f64,
    fraction: f64,
    cap: f64,
    space: f64,
) -> Result<bool, JsError> {
    let rows: shares::Share = from_str(rows)?;
    Ok(shares::within(&rows, bytes, fraction, cap, space))
}

#[wasm_bindgen]
pub struct PurgeRule(Purge);

#[wasm_bindgen]
impl PurgeRule {
    pub fn read(content: &str) -> Option<PurgeRule> {
        purge::read_purge(&from_str(content).ok()?).map(Self)
    }
    pub fn fields(&self) -> String {
        let p = &self.0;
        let range = p
            .range
            .as_ref()
            .map(|r| json!({"from":r.from,"to":r.to,"by":r.by}));
        json!({"thread":p.thread,"ids":p.ids,"range":range,"except":p.except}).to_string()
    }
    pub fn names(&self, at: f64, id: &str, ts: f64, author: &str, thread: Option<String>) -> bool {
        purge::purge_names(
            &self.0,
            at,
            &PurgeTarget {
                id,
                ts,
                author,
                thread: thread.as_deref(),
            },
        )
    }
}

#[wasm_bindgen(js_name = searchRowBytes)]
pub fn row_bytes(room: &str, token: &str, id: &str, head: &str) -> usize {
    search::row_bytes(room, token, id, head)
}

#[wasm_bindgen(js_name = searchPlanned)]
pub fn planned(words: &str, held: &str, max: usize) -> Result<String, JsError> {
    Ok(to_string(&search::planned(
        from_str(words)?,
        from_str(held)?,
        max,
    ))?)
}

#[wasm_bindgen]
pub struct SearchScan(search::Pool, search::Filter);

#[wasm_bindgen]
impl SearchScan {
    #[wasm_bindgen(constructor)]
    pub fn new(max: usize, filters: &str) -> Result<SearchScan, JsError> {
        Ok(Self(search::Pool::new(max), from_str(filters)?))
    }
    pub fn recent(&mut self, room: String, id: String, sk: String) {
        self.0.insert(search::Match { room, id, sk });
    }
    pub fn merge(&mut self, indexed: &str, more: bool) -> Result<(), JsError> {
        self.0.merge(from_str(indexed)?, more);
        Ok(())
    }
    pub fn take(&mut self) -> Result<String, JsError> {
        Ok(to_string(&self.0.take())?)
    }
    pub fn allows(&self, ch: &str, sender: &str, file: bool, ms: f64) -> bool {
        self.1.allows(ch, sender, file, ms)
    }
}

#[wasm_bindgen]
pub struct SearchCandidates(search::Candidates);

#[wasm_bindgen]
impl SearchCandidates {
    #[wasm_bindgen(constructor)]
    pub fn new(rows: &str, before: Option<String>) -> Result<SearchCandidates, JsError> {
        Ok(Self(search::Candidates::start(
            from_str(rows)?,
            before.as_deref(),
        )))
    }
    pub fn intersect(&mut self, ids: &str) -> Result<(), JsError> {
        self.0.intersect(&from_str(ids)?);
        Ok(())
    }
    pub fn any(&self) -> bool {
        self.0.any()
    }
    pub fn finish(self, room: &str, max: f64) -> Result<String, JsError> {
        let (list, more) = self.0.finish(room, max as usize);
        Ok(json!({"list":list,"more":more}).to_string())
    }
}

#[wasm_bindgen(js_name = pingRetention)]
pub fn ping_retention(
    rows: &str,
    existing: usize,
    now: f64,
    keep_ms: f64,
    max: usize,
) -> Result<String, JsError> {
    let rows: Vec<(String, f64)> = from_str(rows)?;
    Ok(to_string(&inbox::keep(&rows, existing, now, keep_ms, max))?)
}

#[wasm_bindgen(js_name = markablePings)]
pub fn markable(log: &str, opened: &str, counters: &str) -> Result<String, JsError> {
    Ok(to_string(&inbox::markable(
        from_str(log)?,
        from_str(opened)?,
        from_str(counters)?,
    ))?)
}

#[wasm_bindgen]
pub struct EvictionScan {
    scan: dag::Eviction,
    pending: Option<dag::Body>,
}

#[wasm_bindgen]
impl EvictionScan {
    #[wasm_bindgen(constructor)]
    pub fn new(
        ballots: bool,
        need: f64,
        max: usize,
        walk: usize,
        grace: f64,
        now: f64,
    ) -> EvictionScan {
        Self {
            scan: dag::Eviction::new(ballots, need, max, walk, grace, now),
            pending: None,
        }
    }
    pub fn more(&self) -> bool {
        self.scan.more()
    }
    pub fn consider(&mut self, body: &str) -> Result<bool, JsError> {
        let row = from_str(body)?;
        self.pending = self.scan.consider(&row).then_some(row);
        Ok(self.pending.is_some())
    }
    pub fn take(&mut self, bytes: f64) {
        if let Some(row) = self.pending.take() {
            self.scan.take(row, bytes)
        }
    }
    pub fn finish(self) -> Result<String, JsError> {
        Ok(to_string(&self.scan.finish())?)
    }
}

#[wasm_bindgen(js_name = historyRemoval)]
pub fn removal(mode: &str, unreadable: bool, timed: bool, purged: bool) -> Result<String, JsError> {
    Ok(to_string(&dag::removal(mode, unreadable, timed, purged))?)
}

#[wasm_bindgen(js_name = pingRecord)]
pub fn ping_record(input: &str) -> Result<String, JsError> {
    let arrival: inbox::Arrival = from_str(input)?;
    Ok(arrival.record().to_string())
}
