//! Account-move framing. Block encryption and streaming use browser handles.
use rchat_p2p::transfer::{Frame, Header, Incoming};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = moveFilesHeader)]
pub fn files_header(id: &str, salt: &str) -> Option<Vec<u8>> {
    Some(Header::new(id, salt)?.wire())
}

#[wasm_bindgen(js_name = parseMoveHeader)]
pub fn parse_header(line: &[u8]) -> Option<String> {
    serde_json::to_string(&Header::parse(line)?).ok()
}

#[wasm_bindgen]
pub struct MoveFrame(Frame);

#[wasm_bindgen(js_name = moveFrame)]
pub fn frame(n: u64, body: usize, last: bool) -> Option<MoveFrame> {
    Frame::new(n, body, last).map(MoveFrame)
}

#[wasm_bindgen(js_name = parseMoveFrame)]
pub fn parse_frame(n: u64, header: &[u8]) -> Option<MoveFrame> {
    Frame::parse(n, header).map(MoveFrame)
}

#[wasm_bindgen]
impl MoveFrame {
    pub fn size(&self) -> usize {
        self.0.size()
    }
    pub fn last(&self) -> bool {
        self.0.last
    }
    pub fn header(&self) -> Vec<u8> {
        self.0.header().to_vec()
    }
    pub fn nonce(&self) -> Vec<u8> {
        self.0.nonce().to_vec()
    }
    pub fn aad(&self, id: &str) -> Vec<u8> {
        self.0.aad(id)
    }
}

#[wasm_bindgen]
pub struct MoveFile(Incoming);

#[wasm_bindgen(js_name = parseMoveFile)]
pub fn parse_file(body: &[u8], max: f64) -> Option<MoveFile> {
    Incoming::parse(body, max as u64).map(MoveFile)
}

#[wasm_bindgen]
impl MoveFile {
    pub fn meta(&self) -> Result<String, JsError> {
        Ok(serde_json::to_string(&self.0.meta)?)
    }
    pub fn index(&self) -> u32 {
        self.0.next_block()
    }
    pub fn complete(&self) -> bool {
        self.0.complete()
    }
    pub fn append(&mut self, len: u32, hash: &[u8]) -> bool {
        self.0.append(len, hash)
    }
    pub fn verified(&mut self) -> Option<Vec<u8>> {
        self.0.verified()
    }
}

use rchat_p2p::transfer::dump;

#[wasm_bindgen(js_name = moveDumpHeader)]
pub fn dump_header(id: &str, at: f64) -> Option<String> {
    if at.fract() != 0.0 || at < 0.0 {
        return None;
    }
    Some(dump::Header::new(id, at as u64).ok()?.line())
}

#[wasm_bindgen]
pub struct MoveDump {
    reader: dump::Decoder,
    newer: bool,
}

#[wasm_bindgen]
impl MoveDump {
    #[wasm_bindgen(constructor)]
    pub fn new(max: f64) -> Self {
        Self {
            reader: dump::Decoder::new(max as u64),
            newer: false,
        }
    }

    pub fn chunk(&mut self, bytes: &[u8]) -> Option<String> {
        match self.reader.chunk(bytes) {
            Ok(text) => Some(text),
            Err(e) => {
                self.newer = e == dump::Error::Newer;
                None
            }
        }
    }

    pub fn newer(&self) -> bool {
        self.newer
    }
    pub fn finish(&self) -> Option<String> {
        Some(self.reader.finish().ok()?.line())
    }
}

#[wasm_bindgen(js_name = moveSectionAad)]
pub fn section_aad(kdf: &str, salt: &str) -> Option<Vec<u8>> {
    rchat_p2p::transfer::section::Cost::parse(&serde_json::from_str(kdf).ok()?)?.aad(salt)
}

use rchat_p2p::transfer::account;

#[wasm_bindgen(js_name = validMoveIdentity)]
pub fn valid_identity(ik: &[u8], dk: &[u8], facts: &str) -> bool {
    serde_json::from_str(facts).is_ok_and(|row| account::valid(ik, dk, &row))
}

#[wasm_bindgen(js_name = rotateMoveDevice)]
pub fn rotate_device(
    ik: &[u8],
    next: &[u8],
    history: &str,
    at: f64,
    label: &str,
    kept: usize,
) -> Option<String> {
    if at.fract() != 0.0 || at > rchat_p2p::proto::canonical::MAX_SAFE as f64 {
        return None;
    }
    let value = account::rotate(
        ik,
        next,
        &serde_json::from_str(history).ok()?,
        at as i64,
        label,
        kept,
    )?;
    serde_json::to_string(&value).ok()
}
