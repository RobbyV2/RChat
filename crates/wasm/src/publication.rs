use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn may_publish(author: bool, may_send: bool, moderates: bool) -> bool {
    rchat_content::follows::may_publish(author, may_send, moderates)
}
