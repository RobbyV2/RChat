//! The feature switch rule for the client: one choice byte per feature in, one state byte per
//! feature out, numbered as the generated registry lists them.

use wasm_bindgen::prelude::*;

/// Each feature's state from the site's, the server's and the channel's choices (1 on, 2 off,
/// else unset); `flags` bit 0 for a server, bit 1 for a channel, bit 2 for a text-only channel.
#[wasm_bindgen]
pub fn features_states(site: &[u8], server: &[u8], channel: &[u8], flags: u8) -> Vec<u8> {
    rchat_settings::features::packed_states(site, server, channel, flags)
}

/// How many features the rule numbers.
#[wasm_bindgen]
pub fn features_count() -> u32 {
    rchat_settings::features::ALL.len() as u32
}
