//! Disappearing messages: the timers a channel, a role or a direct message may set, in seconds,
//! and the one a message takes. Zero sets no timer.

/// The timers a message can carry.
pub const TIMERS: [u32; 6] = [300, 3_600, 28_800, 86_400, 604_800, 2_592_000];

/// Whether `seconds` is one of the timers.
pub fn is_timer(seconds: f64) -> bool {
    TIMERS.iter().any(|t| f64::from(*t) == seconds)
}

/// Whether `seconds` is a setting: a timer, or zero, which clears it.
pub fn valid_setting(seconds: f64) -> bool {
    seconds == 0.0 || is_timer(seconds)
}

/// Use a single unit throughout. A future-dated post can live no longer than one
/// duration after it was received. A late post only gets the time left.
pub fn expiry(sent: f64, duration: f64, received: f64) -> f64 {
    sent.min(received) + duration
}

/// The timer a message takes: the shortest of its channel's and those of the roles its sender
/// holds (`held`, each role's setting when it has one). Settings that are not timers are passed
/// over; with none, the message keeps no timer (0).
pub fn post_timer(channel: Option<f64>, held: impl IntoIterator<Item = Option<f64>>) -> u32 {
    let mut least = channel.filter(|s| is_timer(*s)).map_or(0, |s| s as u32);
    for seconds in held.into_iter().flatten() {
        if is_timer(seconds) && (least == 0 || (seconds as u32) < least) {
            least = seconds as u32;
        }
    }
    least
}

#[cfg(test)]
mod tests {
    use super::{TIMERS, expiry, is_timer, post_timer, valid_setting};

    #[test]
    fn the_earlier_clock_bounds_the_deadline() {
        assert_eq!(expiry(100., 300., 400.), 400.);
        assert_eq!(expiry(400., 300., 100.), 400.);
    }

    #[test]
    fn a_message_takes_the_shortest_timer_of_its_channel_and_roles() {
        assert_eq!(post_timer(None, []), 0);
        assert_eq!(post_timer(Some(3_600.0), []), 3_600);
        assert_eq!(post_timer(Some(3_600.0), [Some(300.0), None]), 300);
        assert_eq!(post_timer(Some(300.0), [Some(3_600.0)]), 300);
        assert_eq!(post_timer(Some(7.0), [Some(86_400.0), Some(1.5)]), 86_400);
        assert_eq!(post_timer(Some(0.0), [Some(604_800.0)]), 604_800);
    }

    #[test]
    fn settings_are_the_timers_and_zero() {
        for t in TIMERS {
            assert!(is_timer(f64::from(t)));
            assert!(valid_setting(f64::from(t)));
        }
        assert!(valid_setting(0.0));
        assert!(valid_setting(-0.0));
        assert!(!is_timer(0.0));
        assert!(!valid_setting(301.0));
        assert!(!valid_setting(300.5));
        assert!(!valid_setting(f64::NAN));
    }
}
