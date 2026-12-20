//! Bulk data stays binary in both directions. A control message can produce
//! several frames which the host drains synchronously before the next send.
use rchat_p2p::{
    files::bulk::{Incoming, Link},
    files::service::Admission,
    proto::frames::FrameError,
};
use wasm_bindgen::prelude::*;

fn err(e: FrameError) -> JsError {
    JsError::new(e.text())
}

#[wasm_bindgen]
pub struct BulkPipe {
    link: Link,
    outgoing: std::vec::IntoIter<Vec<u8>>,
    incoming: Incoming,
}

#[wasm_bindgen]
impl BulkPipe {
    #[wasm_bindgen(constructor)]
    pub fn new(opener: bool, nonce: &[u8]) -> Result<Self, JsError> {
        let nonce = nonce
            .try_into()
            .map_err(|_| JsError::new("Invalid bulk nonce"))?;
        Ok(Self {
            link: Link::new(opener, nonce),
            outgoing: Vec::new().into_iter(),
            incoming: Incoming::Ignore,
        })
    }

    pub fn start(&mut self, epoch: u8) -> Option<Vec<u8>> {
        self.link.start(epoch)
    }

    pub fn handshake(&mut self, wire: &[u8]) -> Option<u8> {
        self.link.handshake(wire)
    }

    pub fn install(&mut self, send: &[u8], recv: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
        self.link.install(send, recv).map_err(err)
    }

    pub fn seal(&mut self, part: &[u8]) -> Result<Vec<u8>, JsError> {
        self.link.seal(part).map_err(err)
    }

    pub fn message(&mut self, msg: &[u8]) -> Result<(), JsError> {
        self.outgoing = self.link.message(msg).map_err(err)?.into_iter();
        Ok(())
    }

    pub fn take(&mut self) -> Option<Vec<u8>> {
        self.outgoing.next()
    }

    pub fn block(
        &mut self,
        hash: &[u8],
        index: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<Vec<u8>, JsError> {
        self.link.block(hash, index, offset, bytes).map_err(err)
    }

    pub fn receive(&mut self, wire: &[u8]) -> String {
        self.incoming = self.link.receive(wire);
        match &self.incoming {
            Incoming::Ignore => "ignore",
            Incoming::Message(_) => "message",
            Incoming::Block { .. } => "block",
            Incoming::BadFrame => "badFrame",
            Incoming::BadChunk => "badChunk",
            Incoming::BadMessage => "badMessage",
            Incoming::HandshakeFailed => "handshake",
            Incoming::Broken => "strikes",
        }
        .into()
    }

    pub fn data(&mut self) -> Vec<u8> {
        match std::mem::replace(&mut self.incoming, Incoming::Ignore) {
            Incoming::Message(bytes) | Incoming::Block { bytes, .. } => bytes,
            _ => Vec::new(),
        }
    }

    pub fn hash(&self) -> Option<String> {
        if let Incoming::Block { hash, .. } = &self.incoming {
            Some(hash.clone())
        } else {
            None
        }
    }

    pub fn index(&self) -> Option<u32> {
        if let Incoming::Block { index, .. } = self.incoming {
            Some(index)
        } else {
            None
        }
    }

    pub fn offset(&self) -> Option<u32> {
        if let Incoming::Block { offset, .. } = self.incoming {
            Some(offset)
        } else {
            None
        }
    }

    pub fn bytes(&self) -> f64 {
        self.link.bytes() as f64
    }

    #[wasm_bindgen(unchecked_return_type = "'queued' | 'duplicate' | 'busy'")]
    pub fn enqueue(&mut self, root: &str, block: u32, max: u32) -> String {
        match self.link.service.request(root, block, max) {
            Admission::Queued => "queued",
            Admission::Duplicate => "duplicate",
            Admission::Busy => "busy",
        }
        .into()
    }

    pub fn begin(&mut self) -> Option<String> {
        self.link
            .service
            .begin()
            .map(|(h, block)| serde_json::json!({"h":h, "block":block}).to_string())
    }

    pub fn active(&self) -> bool {
        self.link.service.active()
    }

    pub fn release(&mut self) {
        self.link.service.release()
    }

    pub fn revoke(&mut self, root: &str) -> Option<u32> {
        self.link.service.revoke(root)
    }

    pub fn cancel(&mut self, root: &str, block: u32) -> bool {
        self.link.service.cancel(root, block)
    }

    pub fn control(&self) -> u32 {
        self.link.service.control()
    }

    #[wasm_bindgen(js_name = beginControl)]
    pub fn begin_control(&mut self, max: u32) -> bool {
        self.link.service.begin_control(max)
    }

    #[wasm_bindgen(js_name = endControl)]
    pub fn end_control(&mut self) {
        self.link.service.end_control()
    }

    pub fn excessive(&mut self, cancel: bool, now: f64, period: u32, free: u32) -> bool {
        self.link
            .service
            .excessive(cancel, now as u64, period.into(), free)
    }

    pub fn strike(&mut self, now: f64, period: u32, count: u32) -> u32 {
        self.link.service.strike(now as u64, period.into(), count)
    }

    pub fn granted(&mut self, root: &str, now: f64, grace: u32) {
        self.link.service.granted(root, now as u64, grace.into())
    }

    pub fn recent(&self, root: &str, now: f64) -> bool {
        self.link.service.recent(root, now as u64)
    }
}
