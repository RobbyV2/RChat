//! The limits an ACL runs under. `Agreed`: what every replica of a server must use to admit and
//! evaluate its ACL (times in ms). `EvalLimits`: what one device's evaluator keeps and walks.

use rchat_p2p_proto::limits::{Local, registry};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Agreed {
    pub dev_cap: i64,
    pub w3: i64,
    pub w3mod: i64,
    pub win: i64,
    pub day: i64,
    pub fresh_cap: i64,
    pub id_cap: i64,
    pub rot_cap: i64,
    pub classes: i64,
    pub pending_per_dev: i64,
    pub codes_per_dev: i64,
    pub codes_per_dev_server: i64,
    pub roles: i64,
    pub tot_u: i64,
    pub rot_tot: i64,
    pub pool_u: i64,
    pub ap: i64,
    pub channels: i64,
    pub overwrites: i64,
    pub follows_per_channel: i64,
    pub follows_per_room: i64,
    pub followers_per_channel: i64,
    pub w4: i64,
}

pub const AGREED: Agreed = Agreed {
    dev_cap: 8,
    w3: 60,
    w3mod: 600,
    win: 60 * 60_000,
    day: 24 * 60 * 60_000,
    fresh_cap: 2,
    id_cap: 8,
    rot_cap: 4,
    classes: 3,
    pending_per_dev: 20,
    codes_per_dev: 20,
    codes_per_dev_server: 100,
    roles: 250,
    tot_u: 24,
    rot_tot: 4,
    pool_u: 384,
    ap: 10,
    channels: 500,
    overwrites: 100,
    follows_per_channel: 50,
    follows_per_room: 500,
    followers_per_channel: 1000,
    w4: 500,
};

/// The limits a server's genesis agrees on: today every server runs under [`AGREED`].
pub fn agreed_from(_genesis: &crate::js::Content) -> Agreed {
    AGREED
}

/// `acl.*` of the device limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AclLimits {
    pub hold_ms: u64,
    pub keep_rejected: u64,
    pub vouch_walk: u64,
    pub acks_per_pass: u64,
    pub race_steps: u64,
    pub race_growth: u64,
    pub mask_switch: u64,
    pub s2_events: u64,
    pub s2_ids: u64,
    pub workers: u64,
}

/// `cache.*` of the device limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CacheLimits {
    pub lru_cap: u64,
    pub facts_cap: u64,
    pub chunk: u64,
    pub merge_cap: u64,
    pub content_cap: u64,
    pub content_bytes: u64,
    pub head_snaps: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalLimits {
    pub acl: AclLimits,
    pub cache: CacheLimits,
}

impl EvalLimits {
    pub fn of(l: &Local) -> EvalLimits {
        let w = |n: &str| l.whole(n);
        EvalLimits {
            acl: AclLimits {
                hold_ms: w("acl.holdMs"),
                keep_rejected: w("acl.keepRejected"),
                vouch_walk: w("acl.vouchWalk"),
                acks_per_pass: w("acl.acksPerPass"),
                race_steps: w("acl.raceSteps"),
                race_growth: w("acl.raceGrowth"),
                mask_switch: w("acl.maskSwitch"),
                s2_events: w("acl.s2Events"),
                s2_ids: w("acl.s2Ids"),
                workers: w("acl.workers"),
            },
            cache: CacheLimits {
                lru_cap: w("cache.lruCap"),
                facts_cap: w("cache.factsCap"),
                chunk: w("cache.chunk"),
                merge_cap: w("cache.mergeCap"),
                content_cap: w("cache.contentCap"),
                content_bytes: w("cache.contentBytes"),
                head_snaps: w("cache.headSnaps"),
            },
        }
    }

    /// The registry's defaults. The start-only limits (`acl.raceSteps`, `acl.raceGrowth`,
    /// `acl.maskSwitch`, `cache.chunk`) are always these.
    pub fn defaults() -> EvalLimits {
        EvalLimits::of(&registry().local(std::iter::empty()))
    }

    /// The defaults, made once: what the start-only limits read.
    pub fn start() -> &'static EvalLimits {
        static MADE: std::sync::OnceLock<EvalLimits> = std::sync::OnceLock::new();
        MADE.get_or_init(EvalLimits::defaults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_the_registrys() {
        let l = EvalLimits::defaults();
        assert_eq!(l.acl.race_steps, 16);
        assert_eq!(l.acl.race_growth, 4);
        assert_eq!(l.acl.mask_switch, 32);
        assert_eq!(l.cache.chunk, 2048);
        assert_eq!(l.cache.lru_cap, 16);
    }
}
