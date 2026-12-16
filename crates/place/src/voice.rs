//! Voice channels: how many people one takes at once.

/// The largest user limit a voice channel may set. Zero sets no limit.
pub const USER_LIMIT_MAX: i64 = 10_000;

/// Whether `limit` is a user limit of at most `max`.
pub fn user_limit_ok(limit: i64, max: i64) -> bool {
    (0..=max).contains(&limit)
}

#[cfg(test)]
mod tests {
    use super::{USER_LIMIT_MAX, user_limit_ok};

    #[test]
    fn a_limit_runs_from_zero_to_the_maximum() {
        assert!(user_limit_ok(0, USER_LIMIT_MAX));
        assert!(user_limit_ok(USER_LIMIT_MAX, USER_LIMIT_MAX));
        assert!(!user_limit_ok(USER_LIMIT_MAX + 1, USER_LIMIT_MAX));
        assert!(!user_limit_ok(-1, USER_LIMIT_MAX));
        assert!(!user_limit_ok(26, 25));
    }
}
