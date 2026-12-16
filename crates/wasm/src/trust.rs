//! The client's trust-token rules (`rchat_pow::client`) for the web app. Times and counts cross
//! as floats, exact below 2^53; a token's life as `expires_at`, `renew_at`, `budget`,
//! `remaining`.

use rchat_pow::client::{self, Kind, Life, Next, Reopen, Retry};
use wasm_bindgen::prelude::*;

fn whole(n: f64) -> u64 {
    if n.is_finite() && n > 0.0 {
        n as u64
    } else {
        0
    }
}

fn ms(n: f64) -> i64 {
    if n.is_finite() { n as i64 } else { 0 }
}

fn life(expires_at: f64, renew_at: f64, budget: f64, remaining: f64) -> Life {
    Life {
        expires_at: whole(expires_at),
        renew_at: whole(renew_at),
        budget: whole(budget),
        remaining: whole(remaining),
    }
}

fn kind(signin: bool) -> Kind {
    if signin { Kind::Signin } else { Kind::General }
}

fn work(min_work: f64) -> Option<u64> {
    (min_work.is_finite() && min_work >= 0.0).then_some(min_work as u64)
}

/// Whether a token can still pay at the server's time `server_ms`.
#[wasm_bindgen]
pub fn trust_usable(
    expires_at: f64,
    renew_at: f64,
    budget: f64,
    remaining: f64,
    server_ms: f64,
) -> bool {
    life(expires_at, renew_at, budget, remaining).usable(ms(server_ms))
}

#[wasm_bindgen]
pub fn trust_expired(expires_at: f64, server_ms: f64) -> bool {
    life(expires_at, 0.0, 0.0, 0.0).expired(ms(server_ms))
}

/// Whether a token is due for renewal: at 80% of its life, at a fifth of its budget, or once the
/// server said so.
#[wasm_bindgen]
pub fn trust_renew_due(
    expires_at: f64,
    renew_at: f64,
    budget: f64,
    remaining: f64,
    server_ms: f64,
) -> bool {
    life(expires_at, renew_at, budget, remaining).renew_due(ms(server_ms))
}

#[wasm_bindgen]
pub fn trust_renew_in_ms(
    expires_at: f64,
    renew_at: f64,
    budget: f64,
    remaining: f64,
    server_ms: f64,
) -> f64 {
    life(expires_at, renew_at, budget, remaining).renew_in_ms(ms(server_ms)) as f64
}

/// A token after an answer's `X-Trust-Remaining` and `X-Trust-Renew`: `[remaining, renew_at]`.
#[wasm_bindgen]
pub fn trust_answered(
    expires_at: f64,
    renew_at: f64,
    budget: f64,
    remaining: f64,
    left: Option<String>,
    renew: Option<String>,
) -> Vec<f64> {
    let after =
        life(expires_at, renew_at, budget, remaining).answered(left.as_deref(), renew.as_deref());
    vec![after.remaining as f64, after.renew_at as f64]
}

/// How far the server's clock is ahead of this device, from an answer's `Date` header.
#[wasm_bindgen]
pub fn trust_clock_sample(date: &str, now_ms: f64) -> Option<f64> {
    client::clock_sample(date, ms(now_ms)).map(|s| s as f64)
}

#[wasm_bindgen]
pub fn trust_keep_sample(samples: &[f64], sample: f64) -> Vec<f64> {
    let kept: Vec<i64> = samples.iter().map(|s| ms(*s)).collect();
    client::keep_sample(&kept, ms(sample))
        .into_iter()
        .map(|s| s as f64)
        .collect()
}

#[wasm_bindgen]
pub fn trust_clock_offset(samples: &[f64]) -> f64 {
    let kept: Vec<i64> = samples.iter().map(|s| ms(*s)).collect();
    client::clock_offset(&kept) as f64
}

/// `X-Trust-Required`: 0 when it is none, 1 general, 2 sign-in.
#[wasm_bindgen]
pub fn trust_required_kind(header: &str) -> u8 {
    match client::required(header).map(|r| r.kind) {
        None => 0,
        Some(Kind::General) => 1,
        Some(Kind::Signin) => 2,
    }
}

/// The least work `X-Trust-Required` asks for, when it names one.
#[wasm_bindgen]
pub fn trust_required_level(header: &str) -> Option<f64> {
    client::required(header)
        .and_then(|r| r.min_work)
        .map(|w| w as f64)
}

#[wasm_bindgen]
pub fn trust_wants(pow: bool, who: &str, signin: bool, for_signin: bool, signed_in: bool) -> bool {
    client::wants(pow, who, signin, kind(for_signin), signed_in)
}

/// A request's trust state before its first answer.
#[wasm_bindgen]
pub fn trust_retry_new(signin: bool, wanted: bool) -> u32 {
    Retry::new(kind(signin), wanted).bits()
}

/// The state after the client got no token when it tried.
#[wasm_bindgen]
pub fn trust_retry_declined(state: u32) -> u32 {
    Retry::from_bits(state, None).declined().bits()
}

/// The step after an answer: `[state, min_work (NaN for none), send (1) or hand the answer over
/// (0), drop the token (1), wait before solving in ms, wait before the next try in seconds (NaN
/// for none)]`.
#[wasm_bindgen]
pub fn trust_retry_answered(
    state: u32,
    min_work: f64,
    status: u16,
    required: Option<String>,
    retry_after: Option<String>,
    carried: bool,
) -> Vec<f64> {
    let (next, step) = Retry::from_bits(state, work(min_work)).answered(
        status,
        required.as_deref(),
        retry_after.as_deref(),
        carried,
    );
    let (send, after_ms, wait) = match step.next {
        Next::Send { after_ms } => (1.0, after_ms as f64, f64::NAN),
        Next::Answer { wait_secs } => (0.0, 0.0, wait_secs.map_or(f64::NAN, |w| w as f64)),
    };
    vec![
        f64::from(next.bits()),
        next.min_work.map_or(f64::NAN, |w| w as f64),
        send,
        f64::from(u8::from(step.drop_token)),
        after_ms,
        wait,
    ]
}

/// The frame that moves an open socket to a new token.
#[wasm_bindgen]
pub fn trust_frame(token: &str) -> String {
    client::trust_frame(token)
}

/// After a socket closed with `code`: 0 the usual reconnect, 1 slowly, 2 solve first.
#[wasm_bindgen]
pub fn trust_reopen(code: u16, refused: bool) -> u8 {
    match client::reopen(code, refused) {
        Reopen::Usual => 0,
        Reopen::Slowly => 1,
        Reopen::Solve => 2,
    }
}

#[wasm_bindgen]
pub fn trust_renews_on(frame_type: &str) -> bool {
    client::renews_on(frame_type)
}

#[wasm_bindgen]
pub fn trust_close_code() -> u16 {
    client::CLOSE_TRUST
}
