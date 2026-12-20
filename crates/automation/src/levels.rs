//! The level curve: level n costs 5n^2 + 50n + 100 XP.

use crate::counters::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The highest level the curve is computed for.
pub const MAX_LEVEL: u32 = 1000;

/// The XP it takes to go from `level` to the next.
pub fn cost(level: u32) -> i64 {
    let n = i64::from(level);
    5 * n * n + 50 * n + 100
}

/// The XP at which `level` is reached.
pub fn total(level: u32) -> i64 {
    (0..level).map(cost).sum()
}

/// The level a member with `xp` is at.
pub fn level(xp: i64) -> u32 {
    let mut level = 0;
    let mut left = xp;
    while level < MAX_LEVEL && left >= cost(level) {
        left -= cost(level);
        level += 1;
    }
    level
}

/// The level, the XP earned inside it, and what the level costs.
pub fn progress(xp: i64) -> (u32, i64, i64) {
    let at = level(xp);
    (at, xp.max(0) - total(at), cost(at))
}

/// The levels an award from `before` to `after` reaches.
pub fn crossed(before: i64, after: i64) -> Vec<u32> {
    (level(before) + 1..=level(after)).collect()
}

/// The caller supplies admitted members and verified preferences, never peer-supplied counts.
#[derive(Deserialize)]
pub struct Standings {
    pub counter: String,
    pub me: String,
    pub values: Vec<Value>,
    pub admitted: BTreeSet<String>,
    pub hidden: BTreeSet<String>,
    pub cursor: Option<String>,
}

#[derive(Serialize)]
pub struct Board {
    pub counter: String,
    pub counters: BTreeSet<String>,
    pub entries: Vec<Entry>,
    pub me: Option<Entry>,
    pub hidden: bool,
    pub next: Option<String>,
}

#[derive(Serialize)]
pub struct Entry {
    pub username: String,
    pub rank: usize,
    pub value: i64,
    pub level: Option<u32>,
}

pub fn public_counter(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !matches!(name, "warnings" | "strikes")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Rank only admitted, visible members. A hidden caller can still see their own position.
pub fn leaderboard(input: Standings) -> Option<Board> {
    let Standings {
        counter,
        me,
        values,
        admitted,
        hidden,
        cursor,
    } = input;
    if !admitted.contains(&me) || !public_counter(&counter) {
        return None;
    }
    let offset = match cursor {
        None => 0,
        Some(cursor) => {
            let (name, position) = cursor.split_once(':')?;
            if name != counter {
                return None;
            }
            position.parse::<usize>().ok()?
        }
    };
    let mut counters = BTreeSet::from([counter.clone()]);
    let mut rows = Vec::new();
    for v in values {
        if !admitted.contains(&v.target) || !public_counter(&v.name) {
            continue;
        }
        if !hidden.contains(&v.target) {
            counters.insert(v.name.clone());
        }
        if v.name == counter && (!hidden.contains(&v.target) || v.target == me) {
            rows.push(v);
        }
    }
    rows.sort_unstable_by(|a, b| b.value.cmp(&a.value).then_with(|| a.target.cmp(&b.target)));
    let mut mine = None;
    let mut entries = Vec::new();
    let mut count = 0;
    for v in rows {
        let entry = || Entry {
            username: v.target.clone(),
            rank: count + 1,
            value: v.value,
            level: (counter == "xp").then(|| level(v.value)),
        };
        if v.target == me {
            mine = Some(entry());
        }
        if hidden.contains(&v.target) {
            continue;
        }
        if count >= offset && entries.len() < 50 {
            entries.push(entry());
        }
        count += 1;
    }
    let next = offset
        .checked_add(50)
        .filter(|n| *n < count)
        .map(|n| format!("{counter}:{n}"));
    Some(Board {
        counter,
        counters,
        entries,
        me: mine,
        hidden: hidden.contains(&me),
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_omits_pending_members_and_private_values_and_keeps_my_rank() {
        let input = |cursor: Option<String>| Standings {
            counter: "xp".into(),
            me: "u50".into(),
            cursor,
            values: (0..54)
                .map(|n| Value {
                    name: "xp".into(),
                    target: format!("u{n:02}"),
                    value: 255,
                })
                .chain([Value {
                    name: "strikes".into(),
                    target: "u02".into(),
                    value: 10,
                }])
                .collect(),
            admitted: (0..53).map(|n| format!("u{n:02}")).collect(),
            hidden: ["u00".into(), "u50".into()].into(),
        };
        let page = leaderboard(input(None)).expect("board");
        assert!(page.hidden);
        assert_eq!(page.counters, ["xp".into()].into());
        assert_eq!(page.me.expect("own row").rank, 50);
        assert_eq!(page.entries.len(), 50);
        assert_eq!(page.entries[0].username, "u01");
        assert_eq!(page.entries[49].username, "u51");
        let last = leaderboard(input(page.next)).expect("second page");
        assert_eq!(last.entries.len(), 1);
        assert_eq!(last.entries[0].username, "u52");
        assert_eq!(last.entries[0].level, Some(2));
        assert!(last.next.is_none());
        assert!(leaderboard(input(Some("rep:50".into()))).is_none());
        assert!(!public_counter("warnings"));
        assert!(!public_counter("strikes"));
    }

    #[test]
    fn the_curve_is_the_published_one() {
        assert_eq!(cost(0), 100);
        assert_eq!(cost(1), 155);
        assert_eq!(cost(2), 220);
        for (level, xp) in [
            (0, 0),
            (1, 100),
            (2, 255),
            (3, 475),
            (4, 770),
            (5, 1150),
            (10, 4675),
            (20, 23_850),
            (30, 67_525),
            (50, 268_375),
            (100, 1_899_250),
        ] {
            assert_eq!(total(level), xp, "level {level}");
        }
    }

    #[test]
    fn a_level_is_reached_at_its_total_and_not_one_xp_before() {
        assert_eq!(level(0), 0);
        assert_eq!(level(99), 0);
        assert_eq!(level(100), 1);
        assert_eq!(level(254), 1);
        assert_eq!(level(255), 2);
        for l in 1..=100 {
            assert_eq!(level(total(l)), l);
            assert_eq!(level(total(l) - 1), l - 1);
        }
        assert_eq!(level(-5), 0);
        assert_eq!(level(i64::MAX), MAX_LEVEL);
    }

    #[test]
    fn progress_within_a_level() {
        assert_eq!(progress(0), (0, 0, 100));
        assert_eq!(progress(130), (1, 30, 155));
        assert_eq!(progress(2310), (7, 105, 695));
    }

    #[test]
    fn boundaries_crossed_by_an_award() {
        assert_eq!(crossed(90, 110), [1]);
        assert_eq!(crossed(100, 120), [] as [u32; 0]);
        assert_eq!(crossed(0, 500), [1, 2, 3]);
        assert_eq!(crossed(500, 0), [] as [u32; 0]);
    }
}
