//! The web adapter supplies the clock, PeerJS buffer count and blob writes.
//! File sizes are validated before converting JavaScript numbers to integers.
use rchat_p2p::hosted::{self, Download, Error, Send, Serve, Upload};
use wasm_bindgen::prelude::*;

fn err(e: Error) -> JsError {
    JsError::new(e.text())
}
fn size(value: f64) -> Result<u64, JsError> {
    if !(0.0..=hosted::MAX_JS as f64).contains(&value) || value.fract() != 0.0 {
        return Err(err(Error::Large));
    }
    Ok(value as u64)
}

#[wasm_bindgen(js_name=hostedTokenUser)]
pub fn token_user(
    key: &[u8],
    token: &str,
    id: &str,
    user: &str,
    local: &str,
    from: &str,
    now: f64,
) -> Option<String> {
    hosted::token_user(
        key.try_into().ok()?,
        token,
        id,
        user,
        local,
        from,
        now as i64,
    )
}
#[wasm_bindgen(js_name=hostedDeadline)]
pub fn deadline(bytes: f64) -> Result<f64, JsError> {
    size(bytes).map(hosted::deadline_ms)
}

#[wasm_bindgen]
#[derive(Default)]
pub struct HostedServe(Serve);
#[wasm_bindgen]
impl HostedServe {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn admit(&mut self, user: &str, now: f64) -> bool {
        self.0.admit(user, now as i64)
    }
    pub fn active(&self) -> usize {
        self.0.active()
    }
    pub fn release(&mut self, user: &str) {
        self.0.release(user)
    }
}

#[wasm_bindgen]
pub struct HostedUpload(Upload);
#[wasm_bindgen]
impl HostedUpload {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: f64, acks: bool, deadline: f64, stall: f64) -> Result<Self, JsError> {
        Ok(Self(Upload::new(size(bytes)?, acks, deadline, stall)))
    }
    pub fn ack(&mut self, got: f64) {
        if let Ok(got) = size(got) {
            self.0.acknowledged(got)
        }
    }
    /// Positive chunk length, zero at EOF, -1 to wait, -2 to close.
    pub fn poll(&mut self, now: f64, buffered: usize) -> i32 {
        match self.0.poll(now, buffered) {
            Send::Chunk(n) => n as i32,
            Send::End => 0,
            Send::Wait => -1,
            Send::Stop => -2,
        }
    }
}

#[wasm_bindgen]
pub struct HostedDownload(Download);
#[wasm_bindgen]
impl HostedDownload {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: Option<f64>, hash: Option<String>) -> Result<Self, JsError> {
        Download::new(bytes.map(size).transpose()?, hash)
            .map(Self)
            .map_err(err)
    }
    #[wasm_bindgen(js_name=legacyCap)]
    pub fn legacy_cap(&self) -> f64 {
        self.0.legacy_cap() as f64
    }
    pub fn meta(&mut self, total: f64, legacy: bool) -> Result<(), JsError> {
        self.0.meta(size(total)?, legacy).map_err(err)
    }
    pub fn check(&self, count: f64) -> Result<(), JsError> {
        self.0.check(size(count)?).map_err(err)
    }
    pub fn chunk(&mut self, data: &[u8]) -> Result<f64, JsError> {
        self.0.chunk(data).map(|v| v as f64).map_err(err)
    }
    pub fn stored(&mut self, count: f64) -> Result<f64, JsError> {
        self.0.stored(size(count)?).map(|v| v as f64).map_err(err)
    }
    pub fn end(&self) -> Result<(), JsError> {
        self.0.end().map_err(err)
    }
    pub fn finish(self) -> Result<bool, JsError> {
        self.0.finish().map_err(err)
    }
}
