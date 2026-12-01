use rchat_notify::{Arrival, GroupKind, Level, MuteUntil, Place, Resolved, Rule, Thread};
use wasm_bindgen::prelude::*;

// Levels in this scalar interface: 0 inherits, 1 all, 2 mentions, 3 nothing. Reading a row
// passes just its rule and its parent; the account's full document stays with the caller.
fn level(value: u8) -> Option<Level> {
    match value {
        1 => Some(Level::All),
        2 => Some(Level::Mentions),
        3 => Some(Level::Nothing),
        _ => None,
    }
}

fn level_code(value: Level) -> u8 {
    match value {
        Level::All => 1,
        Level::Mentions => 2,
        Level::Nothing => 3,
    }
}

fn until(value: f64) -> Option<MuteUntil> {
    if value == -1.0 {
        Some(MuteUntil::Forever)
    } else if value > 0.0 && value.is_finite() {
        Some(MuteUntil::At(value))
    } else {
        None
    }
}

#[wasm_bindgen]
pub fn notify_resolve(
    direct: bool,
    own: u8,
    parent: u8,
    own_end: f64,
    parent_end: f64,
    now: f64,
) -> u8 {
    let place = if direct { Place::Direct } else { Place::Server };
    let rule = |value, end| Rule {
        level: level(value),
        mute_until: until(end),
        ..Rule::default()
    };
    let resolved = place.resolve(rule(own, own_end), rule(parent, parent_end), now);
    level_code(resolved.level) | (u8::from(resolved.muted) << 2)
}

#[wasm_bindgen]
pub fn notify_mute_active(end: f64, now: f64) -> bool {
    until(end).is_some_and(|end| end.active(now))
}

#[wasm_bindgen]
pub fn notify_allows_group(kind: &str, suppress_everyone: bool, suppress_roles: bool) -> bool {
    let rule = Rule {
        suppress_everyone,
        suppress_roles,
        ..Rule::default()
    };
    GroupKind::parse(kind).is_some_and(|kind| rule.allows_group(kind))
}

#[wasm_bindgen]
pub fn notify_ping_badge(value: u8) -> bool {
    Resolved {
        level: level(value).unwrap_or(Level::Nothing),
        muted: false,
    }
    .ping_badge()
}

#[wasm_bindgen]
pub fn notify_alert(
    value: u8,
    muted: bool,
    ping: bool,
    watched: bool,
    follows_thread: Option<bool>,
) -> bool {
    let thread = match follows_thread {
        None => Thread::Main,
        Some(true) => Thread::Followed,
        Some(false) => Thread::Unfollowed,
    };
    let rule = Resolved {
        level: level(value).unwrap_or(Level::Nothing),
        muted,
    };
    rule.alerts(
        if ping {
            Arrival::Ping
        } else {
            Arrival::Message
        },
        watched,
        thread,
    )
}

#[wasm_bindgen]
pub fn notify_quiet_minute(start: u16, end: u16, minute: u16) -> bool {
    rchat_notify::quiet_minute(start, end, minute)
}
