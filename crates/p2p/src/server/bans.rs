//! A device schedules one unban per standing deadline. Once a timer has fired,
//! the deadline stays known until the ban changes or drops out of the view.
use serde::Serialize;
use std::collections::BTreeMap;

pub const WAIT_MS: i64 = 600_000;

pub fn wait(mine: bool, random: f64) -> i64 {
    if mine {
        0
    } else {
        ((random * WAIT_MS as f64) as i64).clamp(0, WAIT_MS - 1)
    }
}

pub fn due(end: i64, current: Option<i64>, now: f64) -> bool {
    current == Some(end) && now >= end as f64
}

#[derive(Default)]
pub struct Deadlines(BTreeMap<String, i64>);

#[derive(Default, Serialize)]
pub struct Changes {
    clear: Vec<String>,
    arm: Vec<(String, String, String, i64, bool)>,
}

impl Deadlines {
    pub fn sync(&mut self, bans: Vec<(String, String, i64, bool)>) -> Changes {
        let mut next = BTreeMap::new();
        let mut changes = Changes::default();
        for (room, ik, end, mine) in bans {
            let key = format!("{room}\u{1}{ik}");
            next.insert(key.clone(), end);
            if self.0.get(&key) != Some(&end) {
                changes.arm.push((key, room, ik, end, mine));
            }
        }
        for (key, end) in std::mem::replace(&mut self.0, next) {
            if self.0.get(&key) != Some(&end) {
                changes.clear.push(key);
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reschedule_only_changed_bans_and_drop_departed_ones() {
        let ban = |room: &str, end| (room.to_owned(), "bob".to_owned(), end, false);
        let mut held = Deadlines::default();
        assert_eq!(held.sync(vec![ban("a", 10), ban("b", 15)]).arm.len(), 2);
        let plan = held.sync(vec![ban("a", 10), ban("b", 20)]);
        assert_eq!(plan.arm.len(), 1);
        assert_eq!(plan.arm[0].3, 20);
        assert_eq!(plan.clear.len(), 1);
        assert_eq!(held.sync(vec![]).clear.len(), 2);
        assert_eq!(held.sync(vec![ban("a", 10)]).arm.len(), 1);
        assert_eq!(wait(true, 0.9), 0);
        assert_eq!(wait(false, 0.5), WAIT_MS / 2);
    }
}
