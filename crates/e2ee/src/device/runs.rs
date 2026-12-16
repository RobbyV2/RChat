//! A group's kept epochs as runs: the content secrets of contiguous epochs with their times, in
//! the form a key backup, a keys file and an approval bundle carry them.

use serde::{Deserialize, Serialize};

/// Most epochs one run holds.
pub const RUN_MAX: u64 = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEpoch {
    /// The content secret, base64url.
    pub s: String,
    pub start: i64,
    #[serde(default)]
    pub end: Option<i64>,
}

/// The content secrets of epochs `from..=to` of a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochsItem {
    pub v: i64,
    pub group: String,
    pub from: u64,
    pub to: u64,
    pub epochs: Vec<RunEpoch>,
}

impl EpochsItem {
    /// A received value as a run; `None` when it isn't one.
    pub fn read(value: &serde_json::Value) -> Option<EpochsItem> {
        serde_json::from_value::<EpochsItem>(value.clone())
            .ok()
            .filter(|r| r.epochs.len() as u64 <= RUN_MAX)
    }

    /// Whether the run is one this build keeps: its version, a whole range, a group id.
    pub fn whole(&self) -> bool {
        self.v == 1
            && self.from <= self.to
            && self.to - self.from + 1 == self.epochs.len() as u64
            && self.group.len() == 32
            && self
                .group
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    }
}

/// An epoch as a device keeps it, its secret base64url.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptEpoch {
    pub epoch: u64,
    pub content: String,
    pub start: i64,
    pub end: Option<i64>,
}

pub fn item_name(gid: &str, from: u64) -> String {
    format!("{gid}:{from}")
}

/// A group's epochs as runs, each within one block of `RUN_MAX` epochs, so the same epochs
/// always make the same runs and a new run starts at a gap.
pub fn runs_of(gid: &str, kept: &[KeptEpoch]) -> Vec<EpochsItem> {
    let mut sorted: Vec<&KeptEpoch> = kept.iter().collect();
    sorted.sort_by_key(|e| e.epoch);
    let mut out: Vec<EpochsItem> = Vec::new();
    for e in sorted {
        let entry = RunEpoch {
            s: e.content.clone(),
            start: e.start,
            end: e.end,
        };
        match out.last_mut() {
            Some(last) if last.to + 1 == e.epoch && last.from / RUN_MAX == e.epoch / RUN_MAX => {
                last.to = e.epoch;
                last.epochs.push(entry);
            }
            Some(last) if last.to == e.epoch => {}
            _ => out.push(EpochsItem {
                v: 1,
                group: gid.to_owned(),
                from: e.epoch,
                to: e.epoch,
                epochs: vec![entry],
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(epoch: u64) -> KeptEpoch {
        KeptEpoch {
            epoch,
            content: format!("s{epoch}"),
            start: epoch as i64,
            end: None,
        }
    }

    #[test]
    fn runs_split_at_gaps_and_blocks() {
        let gid = "ab".repeat(16);
        let runs = runs_of(
            &gid,
            &[kept(3), kept(1), kept(2), kept(5), kept(255), kept(256)],
        );
        let spans: Vec<(u64, u64)> = runs.iter().map(|r| (r.from, r.to)).collect();
        assert_eq!(spans, [(1, 3), (5, 5), (255, 255), (256, 256)]);
        assert!(runs.iter().all(EpochsItem::whole));
        assert_eq!(item_name(&gid, 5), format!("{gid}:5"));
    }
}
