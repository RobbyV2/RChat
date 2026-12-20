//! The P2P core for the web client, in a module of its own that a device loads when an account
//! first uses P2P. Bytes cross as byte arrays.

mod bulk;
mod dm;
mod events;
mod files;
mod history;
mod hosted;
mod inbox;
mod links;
mod node;
mod proto;
mod rooms;
mod server;
mod session;
mod signal;
mod store;
mod sync;
mod transfer;

use rchat_p2p::proto::limits::registry;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

/// The version of the core this module was built from.
#[wasm_bindgen(js_name = p2pVersion)]
pub fn p2p_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// `value` as a value of the device limit `name`, inside its range. Nothing when `name` is no
/// limit or the value is not one it takes.
#[wasm_bindgen(js_name = limitFit)]
pub fn limit_fit(name: &str, value: f64) -> Option<f64> {
    registry().fit(name, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_answers_for_the_core_it_carries() {
        assert_eq!(p2p_version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(limit_fit("session.pingMs", 1.0), Some(5000.0));
        assert_eq!(limit_fit("session.nope", 1.0), None);
    }
}
