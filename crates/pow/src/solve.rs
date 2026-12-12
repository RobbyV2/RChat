use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::puzzle::solve_chunk;
use crate::{K_MAX, TRIES_MAX};

/// Tries a thread makes between two looks at `cancel`, and between two progress calls.
pub const CHUNK: u64 = 1 << 16;
const THREADS_MAX: usize = 256;

/// Totals of a running solve, as one of its threads saw them after a chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub solved: u32,
    pub tries: u64,
}

/// Solves the sub-puzzles in order on `threads` threads (at least 1): thread `j` tries the
/// nonces from `j * 2^56` up, and the first winner of a sub-puzzle moves every thread to the
/// next one. Invalid puzzles, cancellation and exhaustion all return `None`.
pub fn solve_parallel(
    seed: &[u8; 32],
    k: u32,
    target: u64,
    threads: usize,
    progress: impl Fn(Progress) + Sync,
    cancel: &AtomicBool,
) -> Option<Vec<u64>> {
    solve_limited(seed, k, target, threads, progress, cancel, TRIES_MAX)
}

fn solve_limited(
    seed: &[u8; 32],
    k: u32,
    target: u64,
    threads: usize,
    progress: impl Fn(Progress) + Sync,
    cancel: &AtomicBool,
    limit: u64,
) -> Option<Vec<u64>> {
    if !(1..=K_MAX).contains(&k) || target == 0 || cancel.load(Ordering::SeqCst) {
        return None;
    }
    let solved = AtomicU32::new(0);
    let tries = AtomicU64::new(0);
    let left = AtomicU64::new(limit);
    let nonces: Vec<AtomicU64> = (0..k).map(|_| AtomicU64::new(0)).collect();
    std::thread::scope(|s| {
        for j in 0..threads.clamp(1, THREADS_MAX) as u64 {
            let (solved, tries, nonces, progress) = (&solved, &tries, &nonces, &progress);
            let left = &left;
            let worker = move || {
                let (mut sub, mut at) = (0, 0u64);
                loop {
                    let now = solved.load(Ordering::SeqCst);
                    if now >= k || cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    if now != sub {
                        (sub, at) = (now, 0);
                    }
                    // Reserve the chunk before hashing. Another worker can spend
                    // only what remains, even when every worker is on its last chunk.
                    let Ok(before) = left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n > 0).then(|| n.saturating_sub(CHUNK))
                    }) else {
                        break;
                    };
                    let count = CHUNK.min(before);
                    let start = (j << 56) + at;
                    let hit = solve_chunk(seed, sub as u8, target, start, count);
                    let tried = hit.map_or(count, |n| n - start + 1);
                    if tried < count {
                        left.fetch_add(count - tried, Ordering::Relaxed);
                    }
                    at += tried;
                    let total = tries.fetch_add(tried, Ordering::SeqCst) + tried;
                    if let Some(n) = hit
                        && solved
                            .compare_exchange(sub, sub + 1, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        nonces[sub as usize].store(n, Ordering::SeqCst);
                    }
                    progress(Progress {
                        solved: solved.load(Ordering::SeqCst),
                        tries: total,
                    });
                }
            };
            if std::thread::Builder::new().spawn_scoped(s, worker).is_err() {
                break;
            }
        }
    });
    (solved.into_inner() >= k).then(|| nonces.into_iter().map(AtomicU64::into_inner).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_chunk_is_shared_even_when_smaller_than_a_chunk() {
        let progress = AtomicU64::new(0);
        let limit = CHUNK + 19;
        let result = solve_limited(
            &[0; 32],
            16,
            1,
            8,
            |p| {
                progress.fetch_max(p.tries, Ordering::SeqCst);
            },
            &AtomicBool::new(false),
            limit,
        );
        assert!(result.is_none());
        assert_eq!(progress.into_inner(), limit);
    }
}
