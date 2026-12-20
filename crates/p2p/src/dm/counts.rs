//! A channel's badge includes its threads. A DM keeps its main and thread counters separate
//! until it renders the badge. Thread replies never count as unread in the main timeline.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Counts {
    pub unread: u64,
    pub pings: u64,
    pub read_seq: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub threads: BTreeMap<String, u64>,
}

#[derive(Deserialize)]
pub struct Arrival {
    pub unread: bool,
    pub ping: bool,
    pub thread: Option<String>,
    // A role mention may be addressed to us but counted by a separate badge.
    pub counted: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Change {
    Arrive {
        items: Vec<Arrival>,
    },
    Read {
        last: u64,
        drop: BTreeMap<String, u64>,
    },
    Unread {
        seq: u64,
        unread: u64,
    },
    Subtract {
        thread: Option<String>,
        n: u64,
    },
    ReadThread {
        root: String,
    },
}

impl Counts {
    pub fn thread_total(&self) -> u64 {
        self.threads.values().copied().fold(0, u64::saturating_add)
    }

    fn arrive(&mut self, channel: bool, item: Arrival) {
        if item.thread.is_none() && item.unread {
            self.unread = self.unread.saturating_add(1);
        }
        if !item.ping {
            return;
        }
        if item.counted && (channel || item.thread.is_none()) {
            self.pings = self.pings.saturating_add(1);
        }
        if let Some(root) = item.thread {
            let slot = self.threads.entry(root).or_default();
            *slot = slot.saturating_add(1);
        }
    }

    fn subtract(&mut self, channel: bool, thread: Option<String>, n: u64) {
        if let Some(root) = thread.as_ref() {
            let Some(slot) = self.threads.get_mut(root) else {
                return;
            };
            *slot = slot.saturating_sub(n);
            if *slot == 0 {
                self.threads.remove(root);
            }
        }
        if channel || thread.is_none() {
            self.pings = self.pings.saturating_sub(n);
        }
    }

    /// Apply the whole arrival batch to the counters read *inside* the store transaction.
    /// A missing channel is created even when the first operation leaves a zero count.
    pub fn apply(old: Option<Self>, channel: bool, change: Change) -> Option<Self> {
        let mut next = old.clone().unwrap_or_default();
        match change {
            Change::Arrive { items } => {
                for item in items {
                    next.arrive(channel, item);
                }
            }
            Change::Read { last, drop } => {
                next.threads.retain(|root, n| {
                    *n = n.saturating_sub(drop.get(root).copied().unwrap_or_default());
                    *n != 0
                });
                next.read_seq = last;
                next.unread = 0;
                next.pings = if channel { next.thread_total() } else { 0 };
            }
            Change::Unread { seq, unread } => {
                if old.is_some() && next.read_seq <= seq {
                    return None;
                }
                next.read_seq = seq;
                next.unread = unread;
            }
            Change::Subtract { thread, n } => {
                if old.is_none() || (channel && next.pings == 0) {
                    return None;
                }
                next.subtract(channel, thread, n);
            }
            Change::ReadThread { root } => {
                let n = *next.threads.get(&root)?;
                next.subtract(channel, Some(root), n);
            }
        }
        (Some(&next) != old.as_ref()).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thread_pings_survive_timeline_reads_in_both_kinds_of_place() {
        for channel in [false, true] {
            let item = |root: Option<&str>| Arrival {
                thread: root.map(str::to_owned),
                unread: true,
                ping: true,
                counted: true,
            };
            let start = Counts::apply(
                None,
                channel,
                Change::Arrive {
                    items: vec![item(None), item(Some("r")), item(Some("r"))],
                },
            )
            .unwrap();
            assert_eq!(
                (start.unread, start.pings, start.thread_total()),
                (1, if channel { 3 } else { 1 }, 2)
            );
            let read = Counts::apply(
                Some(start),
                channel,
                Change::Read {
                    last: 7,
                    drop: BTreeMap::from([("r".into(), 1)]),
                },
            )
            .unwrap();
            assert_eq!(
                (read.read_seq, read.unread, read.pings, read.thread_total()),
                (7, 0, u64::from(channel), 1)
            );
            assert_eq!(
                Counts::apply(
                    Some(read.clone()),
                    channel,
                    Change::Unread { seq: 8, unread: 2 }
                ),
                None
            );
            let end = Counts::apply(Some(read), channel, Change::ReadThread { root: "r".into() })
                .unwrap();
            assert_eq!(
                end,
                Counts {
                    read_seq: 7,
                    ..Default::default()
                }
            );
            assert!(serde_json::to_value(end).unwrap().get("threads").is_none());
        }
    }
}
