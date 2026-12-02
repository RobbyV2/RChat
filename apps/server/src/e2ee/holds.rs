//! Resync holds: while a device rejoins a group by commit, the group takes no new Adds and no
//! housekeeping removals for a moment, so the rejoin isn't lost to a race.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tokio::time::Instant;

/// Groups whose hold one copy remembers at most.
const GROUPS_MAX: usize = 100_000;

/// A group's last hold: until when it holds.
#[derive(Default)]
pub struct Holds {
    until: Mutex<HashMap<String, Instant>>,
}

static HOLDS: LazyLock<Holds> = LazyLock::new(Holds::default);

impl Holds {
    /// This copy's holds.
    pub fn shared() -> &'static Holds {
        &HOLDS
    }

    /// Starts a hold of `hold` on `gid` at `now`, when the group's last hold ended at least
    /// `hold` ago, so a group is held at most half the time. Whether it got one.
    pub fn request(&self, gid: &str, now: Instant, hold: Duration) -> bool {
        let Ok(mut until) = self.until.lock() else {
            return false;
        };
        let free = until.get(gid).is_none_or(|end| now >= *end + hold);
        if free {
            if until.len() >= GROUPS_MAX {
                until.retain(|_, end| now < *end + hold);
            }
            until.insert(gid.to_string(), now + hold);
        }
        free
    }

    /// Whether `gid` is held at `now`: the driver issues no Adds and no housekeeping removals
    /// then.
    pub fn held(&self, gid: &str, now: Instant) -> bool {
        self.until
            .lock()
            .ok()
            .and_then(|until| until.get(gid).copied())
            .is_some_and(|end| now < end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_is_held_at_most_half_the_time() {
        let holds = Holds::default();
        let t = Instant::now();
        let hold = Duration::from_secs(10);
        assert!(!holds.held("g", t));
        assert!(holds.request("g", t, hold));
        assert!(holds.held("g", t + Duration::from_secs(9)));
        assert!(!holds.request("g", t + Duration::from_secs(5), hold));
        assert!(!holds.held("g", t + Duration::from_secs(10)));
        assert!(!holds.request("g", t + Duration::from_secs(19), hold));
        assert!(holds.request("g", t + Duration::from_secs(20), hold));
        assert!(holds.request("h", t, hold), "groups hold apart");
    }
}
