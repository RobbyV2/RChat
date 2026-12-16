//! The window keys of disappearing messages as a device keeps them: per group, epoch and timer,
//! the key of the oldest window not yet deleted. Later windows are stepped from it when needed
//! and never kept. Times are in seconds.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::host::Sealed;
use crate::ephemeral::{SLACK_SECS, TIMERS, clamp_start, delete_at, step, timer_key, window_of};

/// Windows a key is stepped forward at most.
const STEPS_MAX: u32 = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ratchet {
    pub gid: String,
    pub epoch: u64,
    pub timer: u32,
    /// The window `key` belongs to.
    pub window: u32,
    pub key: Zeroizing<[u8; 32]>,
    /// When the epoch started (clamped), and when it ended; `None` while it is the current one.
    pub start: u64,
    pub end: Option<u64>,
    /// When this device first derived `key`, by its own clock.
    pub derived_at: u64,
}

/// A window key as stored, its key sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredWindow {
    pub gid: String,
    pub epoch: u64,
    pub timer: u32,
    pub window: u32,
    pub key: Sealed,
    pub start: u64,
    pub end: Option<u64>,
    pub derived_at: u64,
}

/// The first window keys of a new epoch, for every timer, from its ephemeral root.
/// `server_start` is the instance's time for the commit, `merged_at` this device's when it
/// merged it.
pub fn first_ratchets(
    gid: &str,
    epoch: u64,
    root: &[u8; 32],
    server_start: u64,
    merged_at: u64,
) -> Result<Vec<Ratchet>, crate::Error> {
    TIMERS
        .iter()
        .map(|&timer| {
            Ok(Ratchet {
                gid: gid.to_owned(),
                epoch,
                timer,
                window: 0,
                key: Zeroizing::new(timer_key(root, timer)?),
                start: clamp_start(server_start, merged_at),
                end: None,
                derived_at: merged_at,
            })
        })
        .collect()
}

// Whether no message can have been sealed in `window` or later: it opens past the epoch's end.
fn past_end(r: &Ratchet, window: u32) -> bool {
    r.end.is_some_and(|end| {
        r.start
            .saturating_add(u64::from(window).saturating_mul(u64::from(r.timer)))
            > end.saturating_add(SLACK_SECS)
    })
}

/// The ratchet at `now`: keys whose time is up are stepped past and dropped. `None` once no
/// window left can hold a message.
pub fn advance(r: &Ratchet, now: u64) -> Result<Option<Ratchet>, crate::Error> {
    let mut cur = r.clone();
    while now >= delete_at(cur.start, cur.timer, cur.window, cur.derived_at) {
        let window = cur.window.saturating_add(1);
        if past_end(&cur, window) {
            return Ok(None);
        }
        cur = Ratchet {
            window,
            key: Zeroizing::new(step(&cur.key)?),
            derived_at: now,
            ..cur
        };
    }
    Ok(Some(cur))
}

/// The key of `window`, stepped from the kept one; `None` when it was deleted or the epoch
/// can't hold it.
pub fn key_of(r: &Ratchet, window: u32) -> Result<Option<Zeroizing<[u8; 32]>>, crate::Error> {
    if window < r.window || past_end(r, window) || window - r.window > STEPS_MAX {
        return Ok(None);
    }
    let mut k = r.key.clone();
    for _ in r.window..window {
        k = Zeroizing::new(step(&k)?);
    }
    Ok(Some(k))
}

/// The window a message sealed now goes in.
pub fn window_now(r: &Ratchet, now: u64) -> u32 {
    window_of(r.start, r.timer, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratchet(timer: u32, end: Option<u64>) -> Ratchet {
        Ratchet {
            gid: "g".into(),
            epoch: 1,
            timer,
            window: 0,
            key: Zeroizing::new([7; 32]),
            start: 1_000,
            end,
            derived_at: 1_000,
        }
    }

    #[test]
    fn first_keys_cover_every_timer_from_a_clamped_start() {
        let made = first_ratchets("g", 3, &[1; 32], 5_000, 1_000).unwrap();
        assert_eq!(made.len(), TIMERS.len());
        assert!(
            made.iter()
                .all(|r| r.start == 1_000 + SLACK_SECS && r.window == 0)
        );
        assert_eq!(*made[0].key, timer_key(&[1; 32], TIMERS[0]).unwrap());
    }

    #[test]
    fn a_key_steps_past_its_deletion_and_ends_with_its_epoch() {
        let r = ratchet(300, None);
        assert_eq!(advance(&r, 1_000).unwrap(), Some(r.clone()));
        let later = advance(&r, 1_000 + 300 * 3).unwrap().expect("live");
        assert!(later.window > 0);
        assert_eq!(
            key_of(&r, later.window).unwrap().as_deref(),
            Some(&*later.key)
        );
        assert_eq!(key_of(&later, 0).unwrap(), None);
        assert_eq!(window_now(&r, 1_000 + 650), 2);
        let ended = ratchet(300, Some(1_100));
        assert_eq!(advance(&ended, 1_000 + 300 * 10).unwrap(), None);
        assert_eq!(key_of(&ended, 3).unwrap(), None);
    }
}
