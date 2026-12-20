use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

mod definition;
pub mod replicated;
pub use definition::*;
#[cfg(test)]
mod tests;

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

/// Counts of a poll. Never includes who voted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct PollResults {
    /// Ballots per option in option order: for `single`, `multiple` and `yes_no` the ballots
    /// that picked it, for `ranked` the ballots that ranked it first. Empty for `rating`.
    pub counts: Vec<OptionCount>,
    /// `ranked` only: the instant-runoff rounds, first to last.
    pub rounds: Vec<RunoffRound>,
    /// `ranked`: the runoff winner. `single`, `multiple`, `yes_no`: the option with the most
    /// votes when exactly one has the most. `null` without votes or on a tie.
    pub winner: Option<i64>,
    /// `rating` only: how many voters gave each score, from 1 to `scale`.
    pub distribution: Vec<i64>,
    /// `rating` only: the average score; `null` without votes.
    pub average: Option<f64>,
}

pub type Ballot = Vec<(i64, i64)>;
pub type Groups = HashMap<(i64, i64), i64>;

/// Counts of a `ranked` poll from its ballots.
pub fn ranked_tally(ids: &[i64], ballots: &[Ballot]) -> PollResults {
    let mut first: HashMap<i64, i64> = HashMap::new();
    for (o, _) in ballots.iter().filter_map(|b| b.first()) {
        *first.entry(*o).or_default() += 1;
    }
    let counts = ids
        .iter()
        .map(|id| OptionCount {
            option_id: *id,
            count: first.get(id).copied().unwrap_or(0),
        })
        .collect();
    let ranked: Vec<Vec<i64>> = ballots
        .iter()
        .map(|b| b.iter().map(|(o, _)| *o).collect())
        .collect();
    let (rounds, winner) = instant_runoff(ids, &ranked);
    PollResults {
        counts,
        rounds,
        winner,
        distribution: Vec::new(),
        average: None,
    }
}

/// Counts of the other kinds from how many rows each (option, value) pair has: one row per
/// picked option for `single`, `multiple` and `yes_no`, one row (option 0, score) for `rating`.
pub fn counted(
    kind: PollKind,
    scale: Option<i64>,
    options: &[i64],
    groups: &Groups,
) -> PollResults {
    match kind {
        PollKind::Rating => {
            let scale = scale.unwrap_or(5).max(1);
            let mut distribution = vec![0; scale as usize];
            let mut sum = 0;
            let mut n = 0;
            for ((option, value), count) in groups {
                if *option == 0 && (1..=scale).contains(value) {
                    distribution[(*value - 1) as usize] += count;
                    sum += value * count;
                    n += count;
                }
            }
            PollResults {
                counts: Vec::new(),
                rounds: Vec::new(),
                winner: None,
                distribution,
                average: (n > 0).then(|| ((sum as f64 / n as f64) * 100.0).round() / 100.0),
            }
        }
        PollKind::Single | PollKind::Multiple | PollKind::YesNo | PollKind::Ranked => {
            let counts: Vec<OptionCount> = options
                .iter()
                .map(|o| OptionCount {
                    option_id: *o,
                    count: groups
                        .iter()
                        .filter(|((option, _), _)| *option == *o)
                        .map(|(_, n)| *n)
                        .sum(),
                })
                .collect();
            let winner = leader(&counts);
            PollResults {
                counts,
                rounds: Vec::new(),
                winner,
                distribution: Vec::new(),
                average: None,
            }
        }
    }
}

/// Tally one checked ballot for each voter. Hosted non-ranked polls can pass their SQL groups
/// directly to `counted`.
pub fn tally(
    kind: PollKind,
    scale: Option<i64>,
    options: &[i64],
    ballots: &[Ballot],
) -> PollResults {
    if kind == PollKind::Ranked {
        return ranked_tally(options, ballots);
    }
    let mut groups = Groups::new();
    for pair in ballots.iter().flatten() {
        *groups.entry(*pair).or_default() += 1;
    }
    counted(kind, scale, options, &groups)
}

pub fn results_visible(setting: ShowResults, closed: bool, voted: bool) -> bool {
    closed || setting == ShowResults::Always || (setting == ShowResults::AfterVote && voted)
}

/// The rows of a vote, checked against the poll.
pub fn check_ballot(
    kind: PollKind,
    min: i64,
    max: i64,
    scale: Option<i64>,
    option_ids: &[i64],
    options: &[i64],
    value: Option<i64>,
) -> Option<Ballot> {
    let mut seen = HashSet::new();
    if options
        .iter()
        .any(|o| !option_ids.contains(o) || !seen.insert(*o))
    {
        return None;
    }
    let n = options.len() as i64;
    match (kind, value) {
        (PollKind::Rating, Some(v))
            if options.is_empty() && (1..=scale.unwrap_or(5)).contains(&v) =>
        {
            Some(vec![(0, v)])
        }
        (PollKind::Single | PollKind::YesNo, None) if n == 1 => Some(vec![(options[0], 1)]),
        (PollKind::Multiple, None) if n >= min && n <= max => {
            Some(options.iter().map(|o| (*o, 1)).collect())
        }
        (PollKind::Ranked, None) if n >= 1 => Some(
            options
                .iter()
                .enumerate()
                .map(|(i, o)| (*o, i as i64 + 1))
                .collect(),
        ),
        (_, _) => None,
    }
}

/// The fixed ballot rules in a definition. More options can arrive during the poll.
#[derive(Deserialize)]
pub struct VoteRules {
    pub kind: PollKind,
    pub min: i64,
    pub max: i64,
    pub scale: Option<i64>,
}

impl VoteRules {
    /// Check the values recorded alongside the options, including contiguous ranks. Empty
    /// choices are a retraction and are handled by the caller's change policy.
    pub fn recorded(&self, options: &[i64], mut choices: Ballot) -> Option<Ballot> {
        if choices.is_empty() {
            return Some(choices);
        }
        if choices.len() > OPTIONS_MAX {
            return None;
        }
        let (picked, value) = match self.kind {
            PollKind::Rating => (vec![], choices.first().map(|&(_, value)| value)),
            PollKind::Ranked => {
                choices.sort_by_key(|&(_, rank)| rank);
                (choices.iter().map(|&(option, _)| option).collect(), None)
            }
            _ => (choices.iter().map(|&(option, _)| option).collect(), None),
        };
        let checked = check_ballot(
            self.kind, self.min, self.max, self.scale, options, &picked, value,
        )?;
        (checked == choices).then_some(checked)
    }
}
