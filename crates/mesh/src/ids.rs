//! The `ids_root` values the delivery service holds for one (group, generation). Each device
//! posts once, and an account supports at most two values, posted or joined. The values indexed
//! are every matched value, then the unmatched values with the most posting accounts (the
//! earliest posted first on a tie), up to 4, so pushing the real value out takes about twice as
//! many colluding accounts as it has honest posters. A member posts while its value has no more posting
//! accounts than some other unmatched value. Every value stays while the generation is usable;
//! one that disagrees with a matched value is dropped a day after it was posted.
use std::collections::{BTreeSet, HashMap, HashSet};

pub const INDEXED: usize = 4;
pub const PER_ACCOUNT: usize = 2;

pub struct Value {
    pub value: [u8; 32],
    pub accounts: BTreeSet<u64>,
    pub matched: bool,
    posted_day: u32,
    order: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Posted {
    Stored,
    Joined,
    Refused,
}

#[derive(Default)]
pub struct IdsPosts {
    values: Vec<Value>,
    devices: HashSet<u64>,
    supports: HashMap<u64, BTreeSet<[u8; 32]>>,
    order: u64,
}

impl IdsPosts {
    pub fn post(&mut self, account: u64, device: u64, value: [u8; 32], day: u32) -> Posted {
        if self.devices.contains(&device) {
            return Posted::Refused;
        }
        let supported = self.supports.entry(account).or_default();
        if !supported.contains(&value) && supported.len() >= PER_ACCOUNT {
            return Posted::Refused;
        }
        self.devices.insert(device);
        supported.insert(value);
        if let Some(v) = self.values.iter_mut().find(|v| v.value == value) {
            v.accounts.insert(account);
            return Posted::Joined;
        }
        self.order += 1;
        self.values.push(Value {
            value,
            accounts: BTreeSet::from([account]),
            matched: false,
            posted_day: day,
            order: self.order,
        });
        Posted::Stored
    }

    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// Whether a member whose export is `value` should post it.
    pub fn should_post(&self, value: &[u8; 32]) -> bool {
        let Some(mine) = self.values.iter().find(|v| &v.value == value) else {
            return true;
        };
        !mine.matched
            && self
                .values
                .iter()
                .any(|v| &v.value != value && !v.matched && v.accounts.len() >= mine.accounts.len())
    }

    pub fn matched(&mut self, value: &[u8; 32]) {
        if let Some(v) = self.values.iter_mut().find(|v| &v.value == value) {
            v.matched = true;
        }
    }

    pub fn sweep(&mut self, today: u32) {
        if self.values.iter().any(|v| v.matched) {
            self.values.retain(|v| v.matched || today <= v.posted_day);
        }
    }

    /// The values frames are indexed under.
    pub fn indexed(&self) -> Vec<[u8; 32]> {
        let mut out: Vec<[u8; 32]> = self
            .values
            .iter()
            .filter(|v| v.matched)
            .take(INDEXED)
            .map(|v| v.value)
            .collect();
        let mut rest: Vec<&Value> = self.values.iter().filter(|v| !v.matched).collect();
        rest.sort_by(|a, b| {
            b.accounts
                .len()
                .cmp(&a.accounts.len())
                .then(a.order.cmp(&b.order))
        });
        for v in rest {
            if out.len() >= INDEXED {
                break;
            }
            out.push(v.value);
        }
        out
    }
}
