use rchat_wire::{backoff, close};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn socket_action(code: u16) -> String {
    use close::Action;
    match close::action(code) {
        Action::Retry => "retry",
        Action::Authenticate => "authenticate",
        Action::WaitForUse => "wait",
        Action::SlowDown => "slow",
        Action::Restart => "restart",
        Action::ChangePassword => "password",
    }
    .to_owned()
}

#[wasm_bindgen]
pub fn restart_delay(after_ms: u32) -> Option<u32> {
    close::restart_delay(after_ms)
}

#[wasm_bindgen]
pub fn retry_delay(attempt: u32, random: f64, base_ms: u32, cap_ms: u32, floor_ms: u32) -> u32 {
    backoff::Timings {
        base_ms,
        cap_ms,
        floor_ms,
    }
    .delay(attempt, random)
}

#[wasm_bindgen]
pub fn next_attempt(attempt: u32, open_ms: Option<f64>, limited: bool) -> u32 {
    backoff::next_attempt(attempt, open_ms.map(|ms| ms as u64), limited)
}

#[wasm_bindgen]
pub fn may_connect_early(elapsed: Option<f64>, limited: bool) -> bool {
    backoff::may_connect_early(elapsed.map(|ms| ms as u64), limited)
}

#[wasm_bindgen]
pub fn catch_up_delay(outage_ms: f64, cap_ms: u32, random: f64) -> u32 {
    backoff::catch_up(outage_ms as u64, cap_ms, random)
}
