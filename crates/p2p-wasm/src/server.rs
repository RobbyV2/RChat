//! One room's local state and storage choices. Keep checked wires opaque so resuming a
//! held delivery cannot reconstruct or drop any fields in the host's original object.
use rchat_p2p::server::{receive, storage};
use serde_json::{from_str, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerQueue(receive::Waiting<JsValue>);

#[wasm_bindgen]
impl ServerQueue {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerQueue {
        Self::default()
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn pending(&self) -> usize {
        self.0.pending()
    }
    pub fn held(&self) -> usize {
        self.0.held()
    }
    pub fn rejected(&self, id: &str) -> bool {
        self.0.rejected(id)
    }
    pub fn waiting(&self, id: &str) -> bool {
        self.0.waiting(id)
    }
    pub fn barrier(&self, id: &str) -> bool {
        self.0.barrier(id)
    }
    pub fn first(&self, id: &str, now: f64) -> f64 {
        self.0.first(id, now)
    }
    pub fn missing(&self) -> Result<String, JsError> {
        Ok(to_string(&self.0.missing())?)
    }
    pub fn park(
        &mut self,
        id: String,
        wire: JsValue,
        received: f64,
        request: &str,
    ) -> Result<(), JsError> {
        self.0.park(id, wire, received, from_str(request)?);
        Ok(())
    }
    pub fn reject(&mut self, id: String, keep: usize) {
        self.0.reject(id, keep);
    }
    pub fn release(&mut self, id: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.release(id))?)
    }
    pub fn take(&mut self, id: &str) -> Option<JsValue> {
        self.0.take(id)
    }
    pub fn hold(
        &mut self,
        id: String,
        wire: JsValue,
        received: f64,
        device: String,
        due: f64,
        max: usize,
    ) {
        self.0.hold(id, wire, received, device, due, max);
    }
    pub fn due(&self, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.due(now))?)
    }
    pub fn resume(&mut self, id: &str) -> Option<JsValue> {
        self.0.resume(id)
    }
}

#[wasm_bindgen(js_name=serverPurge)]
pub fn purge(
    hidden: &str,
    previous: &str,
    partial: bool,
    pressure: bool,
    now: f64,
    after: f64,
) -> Result<String, JsError> {
    Ok(to_string(&from_str::<storage::Hidden>(hidden)?.plan(
        from_str(previous)?,
        partial,
        pressure,
        now,
        after,
    ))?)
}
#[wasm_bindgen(js_name=serverRestore)]
pub fn restore(request: &str) -> Result<String, JsError> {
    Ok(to_string(&from_str::<storage::Restore>(request)?.plan())?)
}
#[wasm_bindgen(js_name=serverTick)]
pub fn tick(request: &str, now: f64, store_at: f64, want_at: f64) -> Result<String, JsError> {
    Ok(to_string(
        &from_str::<storage::Tick>(request)?.due(now, store_at, want_at),
    )?)
}

use rchat_p2p::server::{checkpoints, serve};
#[wasm_bindgen(js_name=serverGate)]
pub fn gate(member: &str, passage: bool, joined_only: bool) -> String {
    serve::gate(member, passage, joined_only).into()
}
#[wasm_bindgen(js_name=serverPushable)]
pub fn pushable(gate: &str, acl: bool, visible: bool) -> bool {
    serve::pushable(gate, acl, visible)
}
#[wasm_bindgen(js_name=serverPage)]
pub fn page(rows: &str, bytes: f64, now: f64, more: bool) -> Result<String, JsError> {
    Ok(to_string(&serve::page(
        &from_str::<Vec<_>>(rows)?,
        bytes as usize,
        now,
        more,
    ))?)
}

#[wasm_bindgen(js_name=checkpointChunk)]
pub fn chunk() -> usize {
    checkpoints::CHUNK
}
#[wasm_bindgen(js_name=checkpointWanted)]
pub fn wanted(request: &str, now: f64, retry: f64) -> Result<bool, JsError> {
    Ok(from_str::<checkpoints::Request>(request)?.wanted(now, retry))
}
#[wasm_bindgen(js_name=checkpointOffer)]
pub fn offer(request: &str) -> Result<Option<String>, JsError> {
    Ok(from_str::<checkpoints::Offer>(request)?.key())
}
#[wasm_bindgen]
#[derive(Default)]
pub struct CheckpointFetch(checkpoints::Fetch);
#[wasm_bindgen]
impl CheckpointFetch {
    #[wasm_bindgen(constructor)]
    pub fn new() -> CheckpointFetch {
        Self::default()
    }
    pub fn take(&mut self, from: &str, at: usize, n: usize, size: usize, max: usize) -> i32 {
        match self.0.take(from, at, n, size, max) {
            checkpoints::Progress::Refuse => -1,
            checkpoints::Progress::More(i) => i as i32,
            checkpoints::Progress::Adopt => 0,
        }
    }
}
