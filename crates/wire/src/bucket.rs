use std::time::Duration;
use tokio::time::Instant;

/// How a bucket fills: `burst` at once, then `per_sec` more each second; or at most `limit`
/// in a fixed `window` that starts at its first use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Policy {
    Tokens { burst: f64, per_sec: f64 },
    Window { limit: u32, window: Duration },
}

/// When a bucket was last stamped, and how much of it is used: tokens taken and not yet
/// refilled, or uses counted in the window that started at the stamp.
pub type Level = (Instant, f64);

impl Policy {
    /// `burst` at once, then one more every `every`.
    pub fn every(burst: f64, every: Duration) -> Policy {
        Policy::Tokens {
            burst,
            per_sec: 1.0 / every.as_secs_f64().max(f64::EPSILON),
        }
    }

    /// `burst` at once, then `per_minute` more each minute.
    pub fn per_minute(burst: u32, per_minute: u32) -> Policy {
        Policy::Tokens {
            burst: f64::from(burst),
            per_sec: f64::from(per_minute) / 60.0,
        }
    }

    /// What a bucket holds when nothing of it is used.
    #[inline(always)]
    pub fn full(self) -> f64 {
        match self {
            Policy::Tokens { burst, per_sec: _ } => burst,
            Policy::Window { limit, window: _ } => f64::from(limit),
        }
    }

    // The bucket stamped `at` with `used` taken, as it is at `now`: tokens refill from the stamp
    // (a stamp after `now` stays), and a window that is over or unused starts again at `now`.
    #[inline(always)]
    pub fn level(self, (at, used): Level, now: Instant) -> Level {
        let since = now.saturating_duration_since(at);
        match self {
            Policy::Tokens { burst: _, per_sec } => {
                (at.max(now), (used - since.as_secs_f64() * per_sec).max(0.0))
            }
            Policy::Window { limit: _, window } => match used <= 0.0 || since >= window {
                true => (now, 0.0),
                false => (at, used),
            },
        }
    }

    #[inline(always)]
    pub fn take(self, level: Level, cost: f64, now: Instant) -> (Level, bool) {
        let (at, used) = self.level(level, now);
        match used + cost <= self.full() {
            true => ((at, used + cost), true),
            false => ((at, used), false),
        }
    }

    // Takes `cost` without a check and returns what is left. A debt is kept down to one full
    // bucket.
    #[inline(always)]
    pub fn spend(self, level: Level, cost: f64, now: Instant) -> (Level, f64) {
        let (at, used) = self.level(level, now);
        let full = self.full();
        ((at, (used + cost).min(2.0 * full)), full - used - cost)
    }

    // How long from `now` until the bucket holds `cost`; `None` when it never will.
    pub fn wait(self, level: Level, cost: f64, now: Instant) -> Option<Duration> {
        let (at, used) = self.level(level, now);
        let over = used + cost - self.full();
        if over <= 0.0 {
            return Some(Duration::ZERO);
        }
        match self {
            Policy::Tokens { burst: _, per_sec } => Duration::try_from_secs_f64(over / per_sec)
                .ok()
                .and_then(|wait| wait.checked_add(at.saturating_duration_since(now))),
            Policy::Window { limit: _, window } => at
                .checked_add(window)
                .map(|end| end.saturating_duration_since(now)),
        }
    }
}

/// One bucket on its own, for per-connection use.
#[derive(Clone, Copy, Debug)]
pub struct Single {
    policy: Policy,
    level: Level,
}

impl Single {
    pub fn new(policy: Policy, now: Instant) -> Self {
        Single {
            policy,
            level: (now, 0.0),
        }
    }

    /// Takes `cost`. False, and nothing taken, when the bucket holds less.
    #[inline(always)]
    pub fn take(&mut self, cost: f64, now: Instant) -> bool {
        let taken;
        (self.level, taken) = self.policy.take(self.level, cost, now);
        taken
    }

    /// Takes `cost` without a check and returns what is left, below zero when it owes.
    #[inline(always)]
    pub fn spend(&mut self, cost: f64, now: Instant) -> f64 {
        let left;
        (self.level, left) = self.policy.spend(self.level, cost, now);
        left
    }

    /// What the bucket holds at `now`.
    pub fn remaining(&self, now: Instant) -> f64 {
        self.policy.full() - self.policy.level(self.level, now).1
    }

    /// When `cost` can be taken, at `now` or later.
    pub fn ready_at(&self, cost: f64, now: Instant) -> Option<Instant> {
        self.policy
            .wait(self.level, cost, now)
            .and_then(|wait| now.checked_add(wait))
    }

    /// Set the credit at a known instant. Negative credit is debt.
    pub fn set_remaining(&mut self, left: f64, now: Instant) {
        self.level = (now, self.policy.full() - left);
    }
}
