// The proof-of-work solver as a command: the web view asks for a solve, gets progress events and
// may cancel it. It is pure computation on a blocking pool, on every core but one.

use crate::lock;
use rchat_pow::{K_MAX, Progress, SEALED_MAX, encode_nonces, seed_of, solve_parallel};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{AppHandle, Emitter, State};

const PROGRESS: &str = "pow-progress";
// Tries between two progress events of one solve.
const PROGRESS_EVERY: u64 = 1 << 20;

#[derive(Default)]
pub struct Solves {
    running: Mutex<HashMap<u32, Arc<AtomicBool>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PowProgress {
    id: u32,
    solved: u32,
    tries: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PowSolution {
    nonces: String,
    tries: u64,
    elapsed_ms: u64,
    threads: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Puzzle,
    Cancelled,
    Busy,
}

impl Refused {
    fn text(&self) -> String {
        match self {
            Refused::Puzzle => "This challenge is not one this app can solve",
            Refused::Cancelled => "cancelled",
            Refused::Busy => "A solve with this id is running",
        }
        .into()
    }
}

// The threads a solve gets: what was asked, at least 1, at most every core but one.
pub fn threads_for(asked: u32, cores: usize) -> usize {
    let most = cores.saturating_sub(1).max(1);
    (asked as usize).clamp(1, most)
}

fn puzzle(challenge: &str, k: u32, target: &str) -> Result<([u8; 32], u64), Refused> {
    let fits = !challenge.is_empty()
        && challenge.len() <= SEALED_MAX
        && challenge.bytes().all(|b| (0x21..=0x7e).contains(&b));
    let target = target
        .parse::<u64>()
        .ok()
        .filter(|t| *t > 0 && target.len() <= 20);
    match (fits, (1..=K_MAX).contains(&k), target) {
        (true, true, Some(target)) => Ok((seed_of(challenge), target)),
        _ => Err(Refused::Puzzle),
    }
}

// The body of `pow_solve`: checks the puzzle, solves it on `threads` threads, and reports
// progress at most every `PROGRESS_EVERY` tries and whenever a sub-puzzle is won.
pub fn solve_body(
    challenge: &str,
    k: u32,
    target: &str,
    threads: usize,
    cancel: &AtomicBool,
    progress: impl Fn(u32, u64) + Sync,
) -> Result<PowSolution, Refused> {
    let (seed, target) = puzzle(challenge, k, target)?;
    let began = Instant::now();
    let tries = AtomicU64::new(0);
    let shown = AtomicU64::new(0);
    let won = AtomicU32::new(0);
    let nonces = solve_parallel(
        &seed,
        k,
        target,
        threads,
        |p: Progress| {
            tries.fetch_max(p.tries, Ordering::Relaxed);
            let new_win = won.fetch_max(p.solved, Ordering::Relaxed) < p.solved;
            if new_win || p.tries >= shown.load(Ordering::Relaxed) + PROGRESS_EVERY {
                shown.fetch_max(p.tries, Ordering::Relaxed);
                progress(p.solved, p.tries);
            }
        },
        cancel,
    )
    .ok_or(if cancel.load(Ordering::SeqCst) {
        Refused::Cancelled
    } else {
        Refused::Puzzle
    })?;
    Ok(PowSolution {
        nonces: encode_nonces(&nonces),
        tries: tries.into_inner(),
        elapsed_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        threads: u32::try_from(threads).unwrap_or(u32::MAX),
    })
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

#[tauri::command]
pub async fn pow_solve(
    app: AppHandle,
    solves: State<'_, Solves>,
    id: u32,
    challenge: String,
    k: u32,
    target: String,
    threads: u32,
) -> Result<PowSolution, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut running = lock(&solves.running);
        if running.contains_key(&id) {
            return Err(Refused::Busy.text());
        }
        running.insert(id, cancel.clone());
    }
    let threads = threads_for(threads, cores());
    let flag = cancel.clone();
    let answer = tauri::async_runtime::spawn_blocking(move || {
        solve_body(&challenge, k, &target, threads, &flag, |solved, tries| {
            let _ = app.emit(PROGRESS, PowProgress { id, solved, tries });
        })
    })
    .await;
    lock(&solves.running).remove(&id);
    match answer {
        Ok(solved) => solved.map_err(|r| r.text()),
        Err(_) => Err("The solver stopped".into()),
    }
}

#[tauri::command]
pub fn pow_cancel(solves: State<'_, Solves>, id: u32) {
    if let Some(cancel) = lock(&solves.running).get(&id) {
        cancel.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_pow::{decode_nonces, verify};

    // 16 sub-puzzles at a work of 2^12.
    const CHALLENGE: &str = "c1.1.native-test.tag";
    const TARGET: &str = "72057594037927936";

    #[test]
    fn a_solve_wins_every_sub_puzzle_and_says_how_it_went() {
        let shown = Mutex::new(Vec::new());
        let solved = solve_body(CHALLENGE, 16, TARGET, 3, &AtomicBool::new(false), |s, t| {
            lock(&shown).push((s, t))
        })
        .unwrap();
        let nonces = decode_nonces(&solved.nonces, 16).unwrap();
        assert!(verify(
            &seed_of(CHALLENGE),
            16,
            TARGET.parse().unwrap(),
            &nonces
        ));
        assert_eq!(solved.threads, 3);
        assert!(solved.tries > 0);
        let shown = lock(&shown);
        assert!(!shown.is_empty());
        assert_eq!(shown.last().map(|(s, _)| *s), Some(16));
    }

    #[test]
    fn a_cancelled_solve_says_so() {
        assert_eq!(
            solve_body(CHALLENGE, 16, "1", 2, &AtomicBool::new(true), |_, _| {}),
            Err(Refused::Cancelled)
        );
    }

    #[test]
    fn a_puzzle_this_app_cannot_solve_is_refused_before_any_work() {
        let long = "c".repeat(SEALED_MAX + 1);
        for (challenge, k, target) in [
            ("", 16, TARGET),
            ("has space", 16, TARGET),
            (long.as_str(), 16, TARGET),
            (CHALLENGE, 0, TARGET),
            (CHALLENGE, K_MAX + 1, TARGET),
            (CHALLENGE, 16, "0"),
            (CHALLENGE, 16, "-1"),
            (CHALLENGE, 16, "18446744073709551616"),
            (CHALLENGE, 16, "12ab"),
        ] {
            let called = AtomicBool::new(false);
            assert_eq!(
                solve_body(challenge, k, target, 1, &AtomicBool::new(false), |_, _| {
                    called.store(true, Ordering::SeqCst)
                }),
                Err(Refused::Puzzle),
                "{challenge:.10} {k} {target}"
            );
            assert!(!called.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn threads_leave_one_core_and_take_at_least_one() {
        assert_eq!(threads_for(0, 8), 1);
        assert_eq!(threads_for(4, 8), 4);
        assert_eq!(threads_for(64, 8), 7);
        assert_eq!(threads_for(8, 1), 1);
        assert_eq!(threads_for(8, 2), 1);
    }
}
