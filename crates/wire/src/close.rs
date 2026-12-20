/// Close codes of realtime connections closed for a limit: the user opened more than
/// `CONNS_PER_USER` at once (this, the oldest, was closed; reconnect only when used again), or
/// opened too many in a short time (retry later, like a 429).
pub const CLOSE_TOO_MANY: (u16, &str) = (4008, "Too many open connections for this account");
pub const CLOSE_TOO_OFTEN: (u16, &str) = (4029, "Too many connection attempts, try again later");
/// Close codes of realtime connections from an address with too many open (as guests), and
/// of connections that sent no `auth` frame in time.
pub const CLOSE_TOO_MANY_ADDR: (u16, &str) = (
    4029,
    "Too many open connections from this address, try again later",
);
/// Close code of guest connections past the guest connections of the whole instance.
pub const CLOSE_TOO_MANY_GUESTS: (u16, &str) = (
    4029,
    "Too many guest connections right now, try again later",
);
pub const CLOSE_NO_AUTH: (u16, &str) = (4001, "No auth frame in time");
/// Close code of a realtime connection whose session must change its temporary password
/// first.
pub const CLOSE_PASSWORD_CHANGE: (u16, &str) = (4403, "password_change");

pub const RESTART: (u16, &str) = (1012, "Service restart");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Retry,
    Authenticate,
    WaitForUse,
    SlowDown,
    Restart,
    ChangePassword,
}

/// A trust refusal first gives the trust client a chance to renew its token.
pub fn action(code: u16) -> Action {
    match code {
        n if n == CLOSE_NO_AUTH.0 => Action::Authenticate,
        n if n == CLOSE_TOO_MANY.0 => Action::WaitForUse,
        n if n == CLOSE_TOO_OFTEN.0 => Action::SlowDown,
        n if n == RESTART.0 => Action::Restart,
        n if n == CLOSE_PASSWORD_CHANGE.0 => Action::ChangePassword,
        _ => Action::Retry,
    }
}

/// A gateway assigns each socket its own delay while the old copy drains.
pub fn restart_delay(after_ms: u32) -> Option<u32> {
    (after_ms <= 300_000).then_some(after_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closes_and_gateway_notices() {
        for (code, expected) in [
            (4001, Action::Authenticate),
            (4008, Action::WaitForUse),
            (4029, Action::SlowDown),
            (1012, Action::Restart),
            (4403, Action::ChangePassword),
            (1006, Action::Retry),
            (4999, Action::Retry),
        ] {
            assert_eq!(action(code), expected);
        }
        assert_eq!(restart_delay(0), Some(0));
        assert_eq!(restart_delay(300_000), Some(300_000));
        assert_eq!(restart_delay(300_001), None);
    }
}
