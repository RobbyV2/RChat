//! What proof of work did in the last hour, a minute at a time: on this copy, and with a Redis
//! summed across copies.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use utoipa::ToSchema;

use crate::state::AppState;

const MINUTES: usize = 60;
const ANSWER: Duration = Duration::from_millis(50);
/// Solve times kept for the median.
const SOLVES_KEPT: usize = 1000;

/// What is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stat {
    /// Challenges handed out.
    Challenge,
    /// Solutions traded for a token.
    Token,
    /// Solutions refused.
    Failed,
    /// Callers asked to wait instead of getting a challenge.
    Wait,
    /// Requests refused for want of an accepted token.
    Refused,
}

impl Stat {
    const ALL: [Stat; 5] = [
        Stat::Challenge,
        Stat::Token,
        Stat::Failed,
        Stat::Wait,
        Stat::Refused,
    ];

    fn name(self) -> &'static str {
        match self {
            Stat::Challenge => "challenge",
            Stat::Token => "token",
            Stat::Failed => "failed",
            Stat::Wait => "wait",
            Stat::Refused => "refused",
        }
    }

    fn at(self) -> usize {
        self as usize
    }
}

#[derive(Default)]
pub struct Stats {
    /// Per minute (its number since the epoch) the counts in `Stat` order.
    minutes: Mutex<Vec<(u64, [u64; 5])>>,
    solves: Mutex<Vec<u64>>,
}

/// One minute's counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Minute {
    /// The minute's start, in Unix seconds.
    pub minute: u64,
    /// Challenges handed out.
    pub challenges: u64,
    /// Solutions traded for a token.
    pub tokens: u64,
    /// Solutions refused.
    pub failed: u64,
    /// Callers asked to wait instead of getting a challenge.
    pub waits: u64,
    /// Requests refused for want of an accepted token.
    pub refused: u64,
}

/// The last hour of proof of work.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PowStats {
    /// `all`: summed across every copy through Redis. `copy`: this copy alone.
    pub scope: String,
    /// The last 60 minutes, oldest first.
    pub minutes: Vec<Minute>,
    /// The median of the solve times clients reported on this copy, in milliseconds. Only
    /// informative: clients say what they like.
    pub solve_ms_median: Option<u64>,
}

fn minute_of(state: &AppState) -> u64 {
    u64::try_from(state.clock.unix()).unwrap_or(0) / 60
}

impl Stats {
    fn add(&self, minute: u64, stat: Stat) {
        let Ok(mut minutes) = self.minutes.lock() else {
            return;
        };
        minutes.retain(|(m, _)| minute.saturating_sub(*m) < MINUTES as u64);
        match minutes.iter_mut().find(|(m, _)| *m == minute) {
            Some((_, counts)) => counts[stat.at()] += 1,
            None => {
                let mut counts = [0; 5];
                counts[stat.at()] = 1;
                minutes.push((minute, counts));
            }
        }
    }

    fn local(&self, now: u64) -> Vec<Minute> {
        let minutes = self.minutes.lock().map(|m| m.clone()).unwrap_or_default();
        (now + 1 - MINUTES as u64..=now)
            .map(|minute| {
                let counts = minutes
                    .iter()
                    .find(|(m, _)| *m == minute)
                    .map_or([0; 5], |(_, c)| *c);
                Minute::of(minute, counts)
            })
            .collect()
    }

    fn median(&self) -> Option<u64> {
        let mut solves = self.solves.lock().ok()?.clone();
        solves.sort_unstable();
        solves.get(solves.len() / 2).copied()
    }
}

impl Minute {
    fn of(minute: u64, counts: [u64; 5]) -> Minute {
        Minute {
            minute: minute * 60,
            challenges: counts[Stat::Challenge.at()],
            tokens: counts[Stat::Token.at()],
            failed: counts[Stat::Failed.at()],
            waits: counts[Stat::Wait.at()],
            refused: counts[Stat::Refused.at()],
        }
    }
}

fn key(prefix: &str, minute: u64, stat: Stat) -> String {
    format!("{prefix}:pow:stat:{minute}:{}", stat.name())
}

/// Counts `stat` now, on this copy and across copies.
pub async fn count(state: &AppState, stat: Stat) {
    let minute = minute_of(state);
    state.trust.stats.add(minute, stat);
    let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) else {
        return;
    };
    let name = key(shared.prefix(), minute, stat);
    let mut pipe = redis::pipe();
    pipe.cmd("INCR").arg(&name).ignore();
    pipe.cmd("EXPIRE").arg(&name).arg(3900).ignore();
    let mut conn = shared.conn();
    let _ = tokio::time::timeout(ANSWER, pipe.query_async::<()>(&mut conn)).await;
}

/// Keeps a solve time a client reported.
pub fn solved_in(state: &AppState, millis: u64) {
    if let Ok(mut solves) = state.trust.stats.solves.lock() {
        if solves.len() >= SOLVES_KEPT {
            solves.remove(0);
        }
        solves.push(millis.min(86_400_000));
    }
}

/// The last hour.
pub async fn read(state: &AppState) -> PowStats {
    let now = minute_of(state);
    let median = state.trust.stats.median();
    if let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) {
        let minutes: Vec<u64> = (now + 1 - MINUTES as u64..=now).collect();
        let mut cmd = redis::cmd("MGET");
        for minute in &minutes {
            for stat in Stat::ALL {
                cmd.arg(key(shared.prefix(), *minute, stat));
            }
        }
        let mut conn = shared.conn();
        let read = cmd.query_async::<Vec<Option<u64>>>(&mut conn);
        if let Ok(Ok(values)) = tokio::time::timeout(ANSWER * 4, read).await {
            let rows = minutes
                .iter()
                .zip(values.chunks(Stat::ALL.len()))
                .map(|(minute, chunk)| {
                    let mut counts = [0; 5];
                    for (slot, value) in counts.iter_mut().zip(chunk) {
                        *slot = value.unwrap_or(0);
                    }
                    Minute::of(*minute, counts)
                })
                .collect();
            return PowStats {
                scope: "all".to_string(),
                minutes: rows,
                solve_ms_median: median,
            };
        }
    }
    PowStats {
        scope: "copy".to_string(),
        minutes: state.trust.stats.local(now),
        solve_ms_median: median,
    }
}
