//! What raises the work a caller is asked for: failed sign-ins for a username from its network,
//! other failures from its address, and this copy's load. Counted for 10 minutes, on this copy
//! and, with a Redis, across copies.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::api::budget;
use crate::state::AppState;

/// How long a failure counts.
const WINDOW: u64 = 600;
/// Keys one copy counts at once.
const KEYS_MAX: usize = 200_000;
/// Not-found answers that count as one failure.
const NOT_FOUND_RUN: u32 = 20;
const ANSWER: Duration = Duration::from_millis(50);

/// A username as the counts keep it: 16 bytes of its hash, whatever its length.
type Name = [u8; 16];

fn name_of(username: &str) -> Name {
    let digest = Sha256::digest(rchat_pow::username_key(username).as_bytes());
    digest[..16].try_into().expect("a 16-byte prefix")
}

/// What a failure counts against.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// A failed sign-in for a username (its hash) from an address group.
    GroupUser(IpAddr, Name),
    /// A failed sign-in for a username (its hash) from a wider network.
    WideUser(IpAddr, Name),
    /// Any other failure from an address group.
    Group(IpAddr),
    /// Not-found answers to an address group, which count as failures in runs.
    NotFound(IpAddr),
}

impl Key {
    /// The key as Redis holds it: a hash, so no username or address is stored there.
    fn shared(&self, prefix: &str) -> String {
        let text = match self {
            Key::GroupUser(ip, user) => format!("gu\0{ip}\0{}", hex::encode(user)),
            Key::WideUser(ip, user) => format!("wu\0{ip}\0{}", hex::encode(user)),
            Key::Group(ip) => format!("g\0{ip}"),
            Key::NotFound(ip) => format!("nf\0{ip}"),
        };
        let digest = Sha256::digest(text.as_bytes());
        format!("{prefix}:pow:fail:{}", hex::encode(&digest[..16]))
    }
}

#[derive(Default)]
pub struct Score {
    counts: Mutex<HashMap<Key, (u32, u64)>>,
    in_flight: AtomicU32,
}

/// Counts one request in flight while it lives.
pub struct Flight<'a>(&'a AtomicU32);

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The failures that raise a challenge's work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failures {
    pub group_user: u32,
    pub wide_user: u32,
    pub other: u32,
}

impl Score {
    /// Counts the request in flight on this copy until the returned value is dropped.
    pub fn fly(&self) -> Flight<'_> {
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        Flight(&self.in_flight)
    }

    pub fn in_flight(&self) -> u32 {
        self.in_flight.load(Ordering::Relaxed)
    }

    /// Adds one to `key` at `now` and gives its count. `None` when the table is full of live
    /// keys: the caller counts the failure against something wider.
    fn add(&self, key: Key, now: u64) -> Option<u32> {
        let mut counts = self.counts.lock().ok()?;
        if counts.len() >= KEYS_MAX && !counts.contains_key(&key) {
            counts.retain(|_, (_, since)| now.saturating_sub(*since) < WINDOW);
            if counts.len() >= KEYS_MAX {
                return None;
            }
        }
        let entry = counts.entry(key).or_insert((0, now));
        if now.saturating_sub(entry.1) >= WINDOW {
            *entry = (0, now);
        }
        entry.0 = entry.0.saturating_add(1);
        Some(entry.0)
    }

    /// Adds one to `key`, or, when the table is full, to the address group's own count, which
    /// is kept even then.
    fn add_or_group(&self, key: Key, group: IpAddr, now: u64) -> u32 {
        match self.add(key, now) {
            Some(count) => count,
            None => self.force(Key::Group(group), now),
        }
    }

    /// Adds one to `key` even when the table is full, by forgetting the oldest key.
    fn force(&self, key: Key, now: u64) -> u32 {
        if let Some(count) = self.add(key.clone(), now) {
            return count;
        }
        let Ok(mut counts) = self.counts.lock() else {
            return 0;
        };
        if let Some(oldest) = counts
            .iter()
            .min_by_key(|(_, (_, since))| *since)
            .map(|(key, _)| key.clone())
        {
            counts.remove(&oldest);
        }
        let entry = counts.entry(key).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.0
    }

    fn read(&self, key: &Key, now: u64) -> u32 {
        self.counts
            .lock()
            .ok()
            .and_then(|counts| counts.get(key).copied())
            .filter(|(_, since)| now.saturating_sub(*since) < WINDOW)
            .map_or(0, |(count, _)| count)
    }
}

fn now(state: &AppState) -> u64 {
    u64::try_from(state.clock.unix()).unwrap_or(0)
}

async fn shared_add(state: &AppState, keys: &[Key]) {
    let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) else {
        return;
    };
    let mut pipe = redis::pipe();
    for key in keys {
        let name = key.shared(shared.prefix());
        pipe.cmd("INCR").arg(&name).ignore();
        pipe.cmd("EXPIRE").arg(&name).arg(WINDOW).arg("NX").ignore();
    }
    let mut conn = shared.conn();
    let _ = tokio::time::timeout(ANSWER, pipe.query_async::<()>(&mut conn)).await;
}

/// A sign-in for `username` from `ip` failed.
pub async fn signin_failed(state: &AppState, ip: IpAddr, username: &str) {
    let user = name_of(username);
    let (group, wide) = (budget::group(ip), budget::wide(ip));
    let keys = [Key::GroupUser(group, user), Key::WideUser(wide, user)];
    let at = now(state);
    for key in &keys {
        state.trust.score.add_or_group(key.clone(), group, at);
    }
    shared_add(state, &keys).await;
}

/// Something else from `ip` failed: a solution that was refused.
pub async fn failed(state: &AppState, ip: IpAddr) {
    let key = Key::Group(budget::group(ip));
    state.trust.score.force(key.clone(), now(state));
    shared_add(state, &[key]).await;
}

/// A request from `ip` was answered not found. Every run of 20 counts as one failure.
pub async fn not_found(state: &AppState, ip: IpAddr) {
    let group = budget::group(ip);
    let count = state
        .trust
        .score
        .add_or_group(Key::NotFound(group), group, now(state));
    if count.is_multiple_of(NOT_FOUND_RUN) {
        failed(state, ip).await;
    }
}

/// The failures that count for a challenge from `ip`, naming `username` for a sign-in: this
/// copy's counts, or the shared ones when they are higher.
pub async fn failures(state: &AppState, ip: IpAddr, username: Option<&str>) -> Failures {
    let (group, wide) = (budget::group(ip), budget::wide(ip));
    let user = username.map(name_of);
    let keys = [
        user.map(|user| Key::GroupUser(group, user)),
        user.map(|user| Key::WideUser(wide, user)),
        Some(Key::Group(group)),
    ];
    let at = now(state);
    let mut counts: Vec<u32> = keys
        .iter()
        .map(|key| {
            key.as_ref()
                .map_or(0, |key| state.trust.score.read(key, at))
        })
        .collect();
    if let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) {
        let names: Vec<String> = keys
            .iter()
            .map(|key| {
                key.as_ref()
                    .map_or_else(String::new, |k| k.shared(shared.prefix()))
            })
            .collect();
        let mut conn = shared.conn();
        let mut cmd = redis::cmd("MGET");
        for name in names.iter().filter(|name| !name.is_empty()) {
            cmd.arg(name);
        }
        let read = cmd.query_async::<Vec<Option<u32>>>(&mut conn);
        if let Ok(Ok(shared_counts)) = tokio::time::timeout(ANSWER, read).await {
            let mut shared_counts = shared_counts.into_iter();
            for (count, name) in counts.iter_mut().zip(&names) {
                if !name.is_empty() {
                    let theirs = shared_counts.next().flatten().unwrap_or(0);
                    *count = (*count).max(theirs);
                }
            }
        }
    }
    Failures {
        group_user: counts[0],
        wide_user: counts[1],
        other: counts[2],
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod full {
    use super::{Key, Score, name_of};

    #[test]
    fn a_full_table_counts_against_the_address_and_keeps_names_short() {
        let score = Score::default();
        let group: std::net::IpAddr = [192, 0, 2, 1].into();
        let long = "x".repeat(100_000);
        assert_eq!(name_of(&long).len(), 16);
        assert_eq!(name_of("Alice"), name_of("alice"));
        {
            let mut counts = score.counts.lock().unwrap();
            for n in 0..super::KEYS_MAX {
                let ip = [10, (n >> 16) as u8, (n >> 8) as u8, n as u8];
                counts.insert(Key::Group(ip.into()), (1, 0));
            }
        }
        assert_eq!(score.add(Key::GroupUser(group, name_of(&long)), 1), None);
        let first = score.add_or_group(Key::GroupUser(group, name_of(&long)), group, 1);
        let second = score.add_or_group(Key::GroupUser(group, name_of("bob")), group, 2);
        assert_eq!((first, second), (1, 2));
        assert_eq!(score.read(&Key::Group(group), 2), 2);
        assert_eq!(score.counts.lock().unwrap().len(), super::KEYS_MAX);
        assert_eq!(
            score.add(Key::GroupUser(group, name_of("bob")), super::WINDOW + 1),
            Some(1),
            "expired keys make room"
        );
    }
}
