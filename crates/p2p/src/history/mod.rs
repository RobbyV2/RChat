//! Room history decisions. The host keeps the original records (including opaque fields,
//! blobs and the mark of a sealed event) and passes just the metadata each operation needs.
pub mod dag;
pub mod inbox;
pub mod search;
pub mod shares;

use crate::proto::bytes::b64u;
use rchat_content::timers::{expiry, is_timer};
use rchat_crypto::hash::sha256;

pub fn copy_receipt(follow: &str, original: &str) -> String {
    b64u(&sha256(
        format!("rchat-timed-copy\0{follow}\0{original}").as_bytes(),
    ))
}

/// A peer's clock can shorten a timer, never give the message longer after receipt.
pub fn expires_ms(sent: f64, received: f64, seconds: f64) -> Option<f64> {
    is_timer(seconds).then(|| expiry(sent, seconds * 1000., received))
}

pub fn expired(deadline: Option<f64>, already: bool, now: f64) -> bool {
    already || deadline.is_some_and(|at| at <= now)
}

pub fn shorten(deadline: Option<f64>, until: Option<f64>) -> Option<f64> {
    until.filter(|time| deadline.is_none_or(|old| old > *time))
}

/// A durable copy must follow an edit to its post and a reply to its
/// thread root. Never walk more than those two edges, even on a cycle.
/// The host reads just the requested dependency, or withholds on a miss.
pub fn copy_step(
    relation: &str,
    same_room: bool,
    timed: bool,
    expired: bool,
    follow_edit: bool,
    target: bool,
    thread: bool,
) -> &'static str {
    if !same_room || timed || expired {
        return "omit";
    }
    match relation {
        "event" if target => "target",
        "event" if follow_edit => "omit",
        "event" | "target" if thread => "thread",
        "event" | "target" | "thread" => "keep",
        _ => "omit",
    }
}

#[cfg(test)]
mod tests;
