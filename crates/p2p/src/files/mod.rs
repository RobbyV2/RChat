//! File decisions shared between hosts. A room's retention starts at the
//! message timestamp, independently of any hosting instance's upload policy.

pub mod blocks;
pub mod bulk;
pub mod metadata;
pub mod pictures;
pub mod service;

use rchat_content::expiry::{CUSTOM_MAX, CUSTOM_MIN};

pub fn valid_keep(seconds: i64) -> bool {
    matches!(seconds, 0 | CUSTOM_MIN..=CUSTOM_MAX)
}

pub fn expired(keep: i64, at_ms: i64, now_ms: i64) -> bool {
    keep > 0 && valid_keep(keep) && now_ms.saturating_sub(at_ms) >= keep * 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_absent_retention_keeps_the_file() {
        for keep in [-1, 0, CUSTOM_MIN - 1, CUSTOM_MAX + 1, i64::MAX] {
            assert!(!expired(keep, 0, i64::MAX));
        }
        for keep in [CUSTOM_MIN, CUSTOM_MAX] {
            assert!(!expired(keep, 10, 10 + keep * 1000 - 1));
            assert!(expired(keep, 10, 10 + keep * 1000));
            assert!(!expired(keep, i64::MAX, i64::MAX));
        }
    }
}
