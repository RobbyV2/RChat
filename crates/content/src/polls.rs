use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Votes for one option.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct OptionCount {
    /// The option's id (`PollOption.id`).
    pub option_id: i64,
    /// How many ballots count for it.
    pub count: i64,
}

/// One instant-runoff round.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RunoffRound {
    /// Ballots for each option still in the race (each ballot counts for its highest-ranked
    /// option still in the race), in option order.
    pub counts: Vec<OptionCount>,
    /// Ballots that rank no option still in the race.
    pub exhausted: i64,
    /// The option eliminated after this round; `null` in the last round.
    pub eliminated: Option<i64>,
}

/// The deterministic instant runoff. Each round, every ballot counts for its highest-ranked
/// option still in the race; ballots with none left are exhausted. An option with more than
/// half of the counted ballots wins, as does the last one left. Otherwise the option with the
/// fewest ballots is eliminated. A tie for fewest is broken by the fewest ballots in the latest
/// earlier round where the tied options differ, and then by eliminating the one listed last.
pub fn instant_runoff(options: &[i64], ballots: &[Vec<i64>]) -> (Vec<RunoffRound>, Option<i64>) {
    let mut left: Vec<i64> = options.to_vec();
    let mut rounds: Vec<RunoffRound> = Vec::new();
    let mut history: Vec<HashMap<i64, i64>> = Vec::new();
    loop {
        let mut tally: HashMap<i64, i64> = left.iter().map(|o| (*o, 0)).collect();
        let mut exhausted = 0;
        for ballot in ballots {
            match ballot.iter().find(|o| tally.contains_key(o)) {
                Some(o) => *tally.entry(*o).or_default() += 1,
                None => exhausted += 1,
            }
        }
        let counted: i64 = tally.values().sum();
        let counts: Vec<OptionCount> = left
            .iter()
            .map(|o| OptionCount {
                option_id: *o,
                count: tally[o],
            })
            .collect();
        let majority = left.iter().find(|o| tally[*o] * 2 > counted).copied();
        let winner = match (counted, majority, left.as_slice()) {
            (0, _, _) => {
                rounds.push(RunoffRound {
                    counts,
                    exhausted,
                    eliminated: None,
                });
                return (rounds, None);
            }
            (_, Some(o), _) => Some(o),
            (_, None, [o]) => Some(*o),
            (_, None, _) => None,
        };
        if winner.is_some() {
            rounds.push(RunoffRound {
                counts,
                exhausted,
                eliminated: None,
            });
            return (rounds, winner);
        }
        let low = left.iter().map(|o| tally[o]).min().unwrap_or(0);
        let mut tied: Vec<i64> = left.iter().copied().filter(|o| tally[o] == low).collect();
        for past in history.iter().rev() {
            if tied.len() == 1 {
                break;
            }
            let fewest = tied.iter().map(|o| past[o]).min().unwrap_or(0);
            tied.retain(|o| past[o] == fewest);
        }
        let out = *tied.last().unwrap_or(&left[left.len() - 1]);
        rounds.push(RunoffRound {
            counts,
            exhausted,
            eliminated: Some(out),
        });
        history.push(tally);
        left.retain(|o| *o != out);
    }
}

/// The option with the most votes when exactly one has the most.
pub fn leader(counts: &[OptionCount]) -> Option<i64> {
    let top = counts.iter().map(|c| c.count).max().unwrap_or(0);
    let mut leaders = counts.iter().filter(|c| c.count == top);
    match (top, leaders.next(), leaders.next()) {
        (0, _, _) | (_, _, Some(_)) | (_, None, None) => None,
        (_, Some(c), None) => Some(c.option_id),
    }
}
