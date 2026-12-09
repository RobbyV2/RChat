//! Disappearing messages: the timers, their windows, and the keys that are ratcheted and deleted
//! window by window.

use crate::Error;
use crate::envelope::{expand, label};

/// The timers a message can carry, in seconds.
pub const TIMERS: [u32; 6] = [300, 3_600, 28_800, 86_400, 604_800, 2_592_000];
/// How far a server time may run from a device's own.
pub const SLACK_SECS: u64 = 300;

/// The key of a timer's first window in an epoch.
pub fn timer_key(ephemeral_root: &[u8; 32], timer: u32) -> Result<[u8; 32], Error> {
    let mut info = label("rchat ephemeral timer v1");
    info.extend_from_slice(&timer.to_be_bytes());
    expand(ephemeral_root, &info)
}

/// The key of the window after the one `k` belongs to.
pub fn step(k: &[u8; 32]) -> Result<[u8; 32], Error> {
    expand(k, &label("rchat ephemeral step v1"))
}

/// The window of `timer` that holds the time `at` in an epoch that started at `start`.
pub fn window_of(start: u64, timer: u32, at: u64) -> u32 {
    let windows = at.saturating_sub(start) / u64::from(timer.max(1));
    u32::try_from(windows).unwrap_or(u32::MAX)
}

/// An epoch's start: the server's time for its commit, held to the device's own time when it
/// merged that commit plus the slack.
pub fn clamp_start(server_start: u64, merged_at: u64) -> u64 {
    server_start.min(merged_at.saturating_add(SLACK_SECS))
}

/// When a window's key is deleted: once every message sealed in it has expired, and never later
/// than twice the timer after the device first derived it.
pub fn delete_at(start: u64, timer: u32, window: u32, first_derived: u64) -> u64 {
    let t = u64::from(timer);
    let by_window = start
        .saturating_add((u64::from(window) + 1).saturating_mul(t))
        .saturating_add(t)
        .saturating_add(SLACK_SECS);
    let by_clock = first_derived
        .saturating_add(t.saturating_mul(2))
        .saturating_add(SLACK_SECS);
    by_window.min(by_clock)
}

/// Whether a server may take an envelope of `window` at the time `at`: the window holds that time
/// or one within the slack of it.
pub fn window_holds(start: u64, timer: u32, window: u32, at: u64) -> bool {
    let early = window_of(start, timer, at.saturating_sub(SLACK_SECS));
    let late = window_of(start, timer, at.saturating_add(SLACK_SECS));
    (early..=late).contains(&window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_start_clamped() {
        let merged = 1_700_000_000;
        assert_eq!(clamp_start(merged + 3_600, merged), merged + 300);
        assert_eq!(clamp_start(merged + 10, merged), merged + 10);
        assert_eq!(clamp_start(merged - 50, merged), merged - 50);
    }

    #[test]
    fn windows_cover_one_timer_each() {
        let start = 1_000;
        assert_eq!(window_of(start, 300, 0), 0);
        assert_eq!(window_of(start, 300, 1_000), 0);
        assert_eq!(window_of(start, 300, 1_299), 0);
        assert_eq!(window_of(start, 300, 1_300), 1);
        assert_eq!(window_of(start, 3_600, 1_000 + 3_600 * 5 + 1), 5);
        assert_eq!(window_of(0, 300, u64::MAX), u32::MAX);
    }

    #[test]
    fn a_key_lives_at_most_twice_its_timer_and_the_slack() {
        let start = 1_000;
        for timer in TIMERS {
            let t = u64::from(timer);
            for window in 0..4 {
                let opens = start + u64::from(window) * t;
                assert_eq!(delete_at(start, timer, window, opens), opens + 2 * t + 300);
                assert_eq!(
                    delete_at(start, timer, window, opens - 10),
                    opens - 10 + 2 * t + 300
                );
                assert_eq!(
                    delete_at(start, timer, window, opens + t),
                    opens + 2 * t + 300
                );
            }
        }
    }

    #[test]
    fn each_window_has_its_own_key() {
        let root = [8; 32];
        let first = timer_key(&root, 300).unwrap();
        let next = step(&first).unwrap();
        assert_ne!(first, timer_key(&root, 3_600).unwrap());
        assert_ne!(first, next);
        assert_ne!(next, step(&next).unwrap());
        assert_ne!(first, [0; 32]);
    }

    #[test]
    fn a_window_is_taken_within_the_slack_of_its_edges() {
        let start = 10_000;
        assert!(window_holds(start, 3_600, 0, start));
        assert!(window_holds(start, 3_600, 0, start + 3_600 + 299));
        assert!(!window_holds(start, 3_600, 0, start + 3_600 + 301));
        assert!(window_holds(start, 3_600, 1, start + 3_600 - 300));
        assert!(!window_holds(start, 3_600, 1, start + 3_600 - 301));
        assert!(!window_holds(start, 3_600, 3, start + 3_600));
    }
}
