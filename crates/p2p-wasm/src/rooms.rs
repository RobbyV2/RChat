//! The ACL evaluator of P2P servers: the rooms of one host, kept between requests. One JSON
//! request in, one JSON reply out, as the evaluator host sends them.

use rchat_p2p::acl::room_host::Rooms;
use serde_json::Value;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct AclRooms(Rooms);

#[wasm_bindgen]
impl AclRooms {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> AclRooms {
        AclRooms(Rooms::default())
    }

    /// One request against the rooms; its reply. A request that can't be read is an error.
    pub fn run(&mut self, request: &str) -> Result<String, JsError> {
        let m: Value = serde_json::from_str(request).map_err(|e| JsError::new(&e.to_string()))?;
        let out = self.0.run(&m).map_err(|e| JsError::new(&e))?;
        Ok(out.to_string())
    }
}
