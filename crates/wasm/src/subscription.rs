use rchat_content::follows::{Cap, Counts, Inputs, Limits};
use wasm_bindgen::prelude::*;

/// Evaluates the subscription switches and the owner's access at the requested place.
#[wasm_bindgen]
pub fn follow_state(input: &str) -> Option<String> {
    let facts = serde_json::from_str::<Inputs>(input).ok()?;
    serde_json::to_string(&rchat_content::follows::state(&facts)).ok()
}

/// Returns the first reached cap, or the empty string when the subscription fits.
#[wasm_bindgen]
pub fn follow_cap(counts: &str, limits: &str) -> Option<String> {
    let counts = serde_json::from_str::<Counts>(counts).ok()?;
    let limits = serde_json::from_str::<Limits>(limits).ok()?;
    Some(
        match rchat_content::follows::caps(counts, limits) {
            Ok(()) => "",
            Err(Cap::Channel) => "channel",
            Err(Cap::Server) => "server",
            Err(Cap::Followers) => "followers",
        }
        .into(),
    )
}
