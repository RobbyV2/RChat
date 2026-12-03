use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use str0m::media::Mid;

use super::Sid;
use crate::limits::bucket::{Policy, Single};

/// Audio of at most this many speakers reaches each listener at once.
pub(super) const LOUDEST: usize = 4;
const RANK_EVERY: Duration = Duration::from_millis(100);
const QUIET_AFTER: Duration = Duration::from_secs(1);
/// Seconds of `SFU_USER_KIB_PER_SEC` an account may publish at once.
const BURST_SECS: f64 = 2.0;

type Track = (Sid, Mid);

struct Heard {
    loud: f32,
    at: Instant,
}

/// The loudest speakers of one call, from the RFC 6464 audio level of each frame.
#[derive(Default)]
pub(super) struct Speakers {
    heard: HashMap<Track, Heard>,
    top: HashSet<Track>,
    ranked: Option<Instant>,
}

impl Speakers {
    /// Notes a frame of `track` at `level` (-127 silence to 0 loudest; a frame without a level
    /// counts as loud), and says whether it goes out.
    pub(super) fn hear(&mut self, track: Track, level: Option<i8>, now: Instant) -> bool {
        let loud = f32::from(level.map_or(0, |l| l.clamp(-127, 0))) + 127.0;
        let heard = self.heard.entry(track).or_insert(Heard { loud, at: now });
        heard.loud = heard.loud * 0.8 + loud * 0.2;
        heard.at = now;
        if self.heard.len() <= LOUDEST {
            return true;
        }
        if self
            .ranked
            .is_none_or(|at| now.saturating_duration_since(at) >= RANK_EVERY)
        {
            self.rank(now);
        }
        self.top.contains(&track)
    }

    fn rank(&mut self, now: Instant) {
        let mut live: Vec<(&Track, f32)> = self
            .heard
            .iter()
            .filter(|(_, h)| now.saturating_duration_since(h.at) < QUIET_AFTER)
            .map(|(t, h)| (t, h.loud))
            .collect();
        live.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.top = live.into_iter().take(LOUDEST).map(|(t, _)| *t).collect();
        self.ranked = Some(now);
    }

    /// Drops the tracks of `sid`.
    pub(super) fn forget(&mut self, sid: Sid) {
        self.heard.retain(|(s, _), _| *s != sid);
        self.top.retain(|(s, _)| *s != sid);
    }
}

/// What each account may publish: `SFU_USER_KIB_PER_SEC`, over all its calls.
pub(super) struct Budget {
    per_sec: f64,
    users: HashMap<String, Single>,
}

impl Budget {
    pub(super) fn new(per_sec: f64) -> Budget {
        Budget {
            per_sec,
            users: HashMap::new(),
        }
    }

    /// Whether `user` may publish `bytes` more now.
    pub(super) fn take(&mut self, user: &str, bytes: usize, now: Instant) -> bool {
        let now = tokio::time::Instant::from_std(now);
        let policy = Policy::Tokens {
            burst: self.per_sec * BURST_SECS,
            per_sec: self.per_sec,
        };
        self.users
            .entry(user.to_string())
            .or_insert_with(|| Single::new(policy, now))
            .take(bytes as f64, now)
    }

    pub(super) fn forget(&mut self, user: &str) {
        self.users.remove(user);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(sid: Sid) -> Track {
        (sid, Mid::from("0"))
    }

    #[test]
    fn up_to_the_loudest_count_everyone_is_heard() {
        let mut s = Speakers::default();
        let now = tokio::time::Instant::now().into_std();
        for sid in 0..LOUDEST as Sid {
            assert!(s.hear(track(sid), Some(-127), now));
        }
    }

    #[test]
    fn past_it_only_the_loudest_are_heard() {
        let mut s = Speakers::default();
        let mut now = tokio::time::Instant::now().into_std();
        for _ in 0..20 {
            for sid in 0..6 {
                let level = if sid < 4 { -10 } else { -100 };
                s.hear(track(sid), Some(level), now);
            }
            now += Duration::from_millis(20);
        }
        now += RANK_EVERY;
        let heard: Vec<bool> = (0..6)
            .map(|sid| s.hear(track(sid), Some(if sid < 4 { -10 } else { -100 }), now))
            .collect();
        assert_eq!(heard, [true, true, true, true, false, false]);
        for _ in 0..40 {
            now += Duration::from_millis(20);
            s.hear(track(5), Some(0), now);
            s.hear(track(0), Some(-127), now);
        }
        assert!(s.hear(track(5), Some(0), now + RANK_EVERY));
        assert!(!s.hear(track(0), Some(-127), now + RANK_EVERY));
    }

    #[test]
    fn a_budget_refuses_past_its_burst_and_refills() {
        let mut b = Budget::new(1000.0);
        let now = tokio::time::Instant::now().into_std();
        assert!(b.take("ann", 2000, now));
        assert!(!b.take("ann", 1, now));
        assert!(b.take("bo", 2000, now));
        assert!(b.take("ann", 1000, now + Duration::from_secs(1)));
    }
}
