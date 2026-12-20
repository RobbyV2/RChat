//! Storage decisions used by the browser's IndexedDB and WebCrypto adapters.
use rchat_p2p::store::{
    self,
    sealed::{self, Job, Policy},
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = storeSchema)]
pub fn store_schema() -> String {
    serde_json::to_string(&store::upgrades()).expect("schema is JSON")
}

#[wasm_bindgen(js_name = searchRow)]
pub fn search_row(key: &[u8], id: u32, room: &str, word: &str) -> String {
    sealed::search_row(key, id, room, word)
}

#[wasm_bindgen(js_name = searchRows)]
pub fn search_rows(key: &[u8], id: u32, room: &str, word: &str, exact: usize) -> String {
    serde_json::to_string(&sealed::search_rows(key, id, room, word, exact))
        .expect("rows are strings")
}

#[wasm_bindgen]
pub struct SealPolicy(Policy);

#[wasm_bindgen]
impl SealPolicy {
    #[wasm_bindgen(constructor)]
    pub fn new(all: bool, rooms: &str) -> Result<SealPolicy, JsError> {
        Ok(Self(Policy::new(all, serde_json::from_str(rooms)?)))
    }

    pub fn all(&self) -> bool {
        self.0.all()
    }
    pub fn room(&self, room: &str) -> bool {
        self.0.room(room)
    }
    pub fn rooms(&self) -> String {
        serde_json::to_string(&self.0.rooms()).expect("room ids are strings")
    }
    #[wasm_bindgen(js_name = setAll)]
    pub fn set_all(&mut self, on: bool) {
        self.0.set_all(on)
    }
    #[wasm_bindgen(js_name = setRoom)]
    pub fn set_room(&mut self, room: &str, on: bool) {
        self.0.set_room(room, on)
    }
    pub fn seal(&self, room: &str, available: bool, was_sealed: bool) -> bool {
        self.0.writes_sealed(room, available, was_sealed)
    }
    #[wasm_bindgen(js_name = fileRanges)]
    pub fn file_ranges(&self, available: bool, room: Option<String>) -> String {
        serde_json::to_string(&self.0.file_ranges(available, room.as_deref()))
            .expect("prefixes are strings")
    }
}

#[wasm_bindgen(js_name = sealBatch)]
pub fn seal_batch() -> usize {
    Job::BATCH
}

#[wasm_bindgen(js_name = sealPhase)]
pub fn seal_phase(rekey: bool, current: &str, advance: bool) -> Option<String> {
    let job = if rekey { Job::Rekey } else { Job::Earlier };
    job.phase(current, advance).map(str::to_owned)
}

#[wasm_bindgen(js_name = resyncRoom)]
pub fn resync_room(kept: &str, joined: &str, now: f64) -> Result<String, JsError> {
    Ok(sealed::resync(
        &serde_json::from_str(kept)?,
        serde_json::from_str(joined)?,
        now,
    )
    .to_string())
}
