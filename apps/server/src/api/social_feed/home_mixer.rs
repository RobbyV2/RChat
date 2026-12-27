// SPDX-License-Identifier: Apache-2.0
// Adapted from xai-org/x-algorithm, commit aaa167b3de8a674587c53545a43c90eaad360010,
// home-mixer/scorers/{weighted_scorer,author_diversity_scorer,oon_scorer}.rs.
// RChat changes: local action estimates and constants, synchronous slice
// processing, a stable sort and no external inference or metrics services.
// See LICENSE in this directory.
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
pub(super) struct Candidate<'a> {
    pub author: &'a str,
    pub age_seconds: i64,
    pub following: bool,
    pub topic: bool,
    pub replies: i64,
    pub favourites: i64,
    pub boosts: i64,
    pub reacted: bool,
}

// RChat has no Phoenix training data. Estimate each available action locally
// with diminishing returns so a large audience cannot dominate without bound.
fn support(n: i64, half: f64) -> f64 {
    let n = n.max(0) as f64;
    n / (n + half)
}

fn weighted_score(c: &Candidate<'_>) -> f64 {
    let favorite_score = support(c.favourites, 8.0);
    let reply_score = support(c.replies, 4.0);
    let retweet_score = support(c.boosts, 4.0);
    let combined_score = 1.0
        + favorite_score
        + 1.5 * reply_score
        + 1.25 * retweet_score
        + if c.topic { 2.0 } else { 0.0 };
    let hours = c.age_seconds.max(0) as f64 / 3600.0;
    let freshness = 24.0 / (24.0 + hours);
    let novelty = if c.reacted { 0.4 } else { 1.0 };
    combined_score * freshness * novelty
}

struct AuthorDiversityScorer {
    decay_factor: f64,
    floor: f64,
}

impl AuthorDiversityScorer {
    fn new(decay_factor: f64, floor: f64) -> Self {
        Self {
            decay_factor,
            floor,
        }
    }

    fn multiplier(&self, position: usize) -> f64 {
        (1.0 - self.floor) * self.decay_factor.powf(position as f64) + self.floor
    }
}

// Use the weighted order to count prior posts by the author. The second
// stable sort preserves publication order for identical adjusted scores.
pub(super) fn order(candidates: &[Candidate<'_>]) -> Vec<usize> {
    let diversity = AuthorDiversityScorer::new(0.45, 0.2);
    let mut author_counts = HashMap::<&str, usize>::new();
    let mut scores: Vec<f64> = candidates.iter().map(weighted_score).collect();
    let mut ordered: Vec<_> = (0..scores.len()).collect();
    ordered.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    for &index in &ordered {
        let candidate = candidates[index];
        let entry = author_counts.entry(candidate.author).or_insert(0);
        let position = *entry;
        *entry += 1;
        scores[index] *= diversity.multiplier(position);
        if !candidate.following {
            scores[index] *= 0.7;
        }
    }
    ordered.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_diversity_curve_has_a_floor() {
        let s = AuthorDiversityScorer::new(0.5, 0.2);
        for (i, expected) in [1.0, 0.6, 0.4, 0.3].into_iter().enumerate() {
            assert!((s.multiplier(i) - expected).abs() < 1e-9);
        }
        assert_eq!(s.multiplier(100), 0.2);
    }

    #[test]
    fn discovery_positions_are_stable_and_never_drop_items() {
        let a = Candidate {
            author: "a",
            ..Default::default()
        };
        let b = Candidate { author: "b", ..a };
        let c = Candidate { author: "c", ..a };
        assert!(order(&[]).is_empty());
        assert_eq!(order(&[a, a, b, c]), [0, 2, 3, 1]);
        assert_eq!(
            order(&[
                a,
                Candidate {
                    following: true,
                    ..b
                }
            ]),
            [1, 0]
        );
        assert_eq!(order(&[a, Candidate { topic: true, ..b }]), [1, 0]);
        assert_eq!(order(&[Candidate { reacted: true, ..a }, b]), [1, 0]);
        assert_eq!(
            order(&[
                Candidate {
                    age_seconds: i64::MAX,
                    boosts: i64::MAX,
                    ..a
                },
                b
            ]),
            [1, 0]
        );
        assert_eq!(
            order(&[
                a,
                Candidate { replies: 4, ..b },
                Candidate { favourites: 8, ..c }
            ]),
            [1, 2, 0]
        );
        assert_eq!(
            order(&[
                a,
                Candidate {
                    favourites: i64::MAX,
                    ..a
                },
                b
            ]),
            [1, 2, 0]
        );
    }
}
