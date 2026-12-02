//! The end-to-end encryption protocol for the web client, in a module of its own.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

/// The version of the protocol crate this module was built from.
#[wasm_bindgen]
pub fn e2ee_version() -> String {
    rchat_e2ee::VERSION.to_string()
}
