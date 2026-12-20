//! Socket and catch-up timing, with the clock and randomness supplied by the caller.
const STABLE_MS: u64 = 30_000;
const EARLY_MS: u64 = 5_000;
const LIMITED_ATTEMPT: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    pub base_ms: u32,
    pub cap_ms: u32,
    pub floor_ms: u32,
}

impl Timings {
    /// Full jitter, bounded below by the instance's minimum wait.
    pub fn delay(self, attempt: u32, random: f64) -> u32 {
        let Self {
            base_ms,
            cap_ms,
            floor_ms,
        } = self;
        let window = base_ms.saturating_mul(1 << attempt.min(30)).min(cap_ms);
        spread(window, random).max(floor_ms)
    }
}

fn spread(window: u32, random: f64) -> u32 {
    ((f64::from(window) * random) as u32).min(window.saturating_sub(1))
}

pub fn catch_up(outage_ms: u64, cap_ms: u32, random: f64) -> u32 {
    spread(outage_ms.min(u64::from(cap_ms)) as u32, random)
}

pub fn next_attempt(attempt: u32, open_ms: Option<u64>, limited: bool) -> u32 {
    let next = if open_ms.is_some_and(|ms| ms >= STABLE_MS) {
        1
    } else {
        attempt.saturating_add(1)
    };
    if limited {
        next.max(LIMITED_ATTEMPT)
    } else {
        next
    }
}

pub fn may_connect_early(since_failure_ms: Option<u64>, limited: bool) -> bool {
    !limited && since_failure_ms.is_none_or(|ms| ms >= EARLY_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_obeys_instance_timings_even_after_long_outages() {
        let timing = Timings {
            base_ms: 900,
            cap_ms: 30_000,
            floor_ms: 250,
        };
        assert_eq!(timing.delay(0, 0.), 250);
        assert_eq!(timing.delay(1, 0.5), 900);
        assert_eq!(timing.delay(3, 0.75), 5400);
        assert_eq!(timing.delay(u32::MAX, 0.999999), 29_999);
        assert_eq!(catch_up(0, 1000, 0.5), 0);
        assert_eq!(catch_up(u64::MAX, 1000, 0.5), 500);
    }

    #[test]
    fn only_a_stable_connection_resets_the_counter() {
        assert_eq!(next_attempt(6, None, false), 7);
        assert_eq!(next_attempt(6, Some(29_999), false), 7);
        assert_eq!(next_attempt(6, Some(30_000), false), 1);
        assert_eq!(next_attempt(6, Some(30_000), true), 3);
        assert_eq!(next_attempt(6, None, true), 7);
        assert!(may_connect_early(None, false));
        assert!(!may_connect_early(Some(4999), false));
        assert!(may_connect_early(Some(5000), false));
        assert!(!may_connect_early(Some(60_000), true));
    }
}
