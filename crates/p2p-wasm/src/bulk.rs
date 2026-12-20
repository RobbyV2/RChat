//! Bulk data stays binary in both directions. A control message can produce
//! several frames which the host drains synchronously before the next send.
use rchat_p2p::{
    files::bulk::{Incoming, Link},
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
}
