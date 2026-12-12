use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

use sha2::{Digest, Sha256};

use crate::limits::call::JTI_BYTES;
use crate::limits::stamp::{SEEN_FOR, SEEN_MAX, WORK_MAX};
use crate::pb::CallHead;

pub const STAMP_TAG: &[u8] = b"rchat-fed-stamp1\0";

pub fn stamp_seed(aud: &str, iss: &str, jti: &[u8], iat: i64) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(STAMP_TAG);
    hash.update(aud.as_bytes());
    hash.update([0]);
    hash.update(iss.as_bytes());
    hash.update([0]);
    hash.update(jti);
    hash.update(iat.to_be_bytes());
    hash.finalize().into()
}

pub fn target(k: usize, work: u64) -> u64 {
    rchat_pow::target_for(u32::try_from(k).unwrap_or(u32::MAX), work)
}

fn parameters(k: usize, work: u64) -> Option<(u32, u64)> {
    let count = u32::try_from(k).ok()?;
    ((1..=rchat_pow::K_MAX).contains(&count) && (u64::from(count)..=WORK_MAX).contains(&work))
        .then(|| (count, target(k, work)))
}

pub fn solve(seed: &[u8; 32], k: usize, work: u64) -> Vec<u8> {
    let Some((count, target)) = parameters(k, work) else {
        return Vec::new();
    };
    let (nonces, _) = rchat_pow::solve(seed, count, target);
    nonces.into_iter().flat_map(u64::to_le_bytes).collect()
}

pub fn stamp_for(aud: &str, iss: &str, jti: &[u8], iat: i64, work: u64, k: usize) -> Vec<u8> {
    if jti.len() != JTI_BYTES {
        return Vec::new();
    }
    solve(&stamp_seed(aud, iss, jti, iat), k, work)
}

pub fn stamp_ok(head: &CallHead, work: u64, k: usize) -> bool {
    let Some((count, target)) = parameters(k, work) else {
        return false;
    };
    if head.jti.len() != JTI_BYTES || head.stamp.len() != 8 * k {
        return false;
    }
    let seed = stamp_seed(&head.aud, &head.iss, &head.jti, head.iat);
    let (chunks, _) = head.stamp.as_chunks::<8>();
    let mut nonces = [0; rchat_pow::K_MAX as usize];
    for (out, chunk) in nonces.iter_mut().zip(chunks) {
        *out = u64::from_le_bytes(*chunk);
    }
    rchat_pow::verify(&seed, count, target, &nonces[..k])
}

#[derive(Clone, Default)]
pub struct StampSeen {
    live: HashSet<String>,
    by_time: BinaryHeap<Reverse<(i64, String)>>,
}

impl StampSeen {
    pub fn once(&mut self, jti: &str, now: i64) -> bool {
        if jti.is_empty() || jti.len() > 22 {
            return false;
        }
        while self
            .by_time
            .peek()
            .is_some_and(|Reverse((at, _))| now.saturating_sub(*at) >= SEEN_FOR)
        {
            if let Some(Reverse((_, old))) = self.by_time.pop() {
                self.live.remove(&old);
            }
        }
        if self.live.len() >= SEEN_MAX || !self.live.insert(jti.to_owned()) {
            return false;
        }
        self.by_time.push(Reverse((now, jti.to_owned())));
        true
    }
}
