//! End-to-end mesh generations, decided while merging the commit log from what the commit rows
//! carry: their server time, their removal class and the mesh flag. The merging device's
//! clock plays no part.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// A ban, a kick, a leave, a removal from the channel's audience, a device revocation.
    Security,
    /// An idle device's leaf.
    Housekeeping,
}

#[derive(Clone, Copy, Debug)]
pub struct Commit {
    pub epoch: u64,
    /// Unix seconds of the commit row (the epoch's start).
    pub server_time: u64,
    pub removal: Option<Removal>,
    /// A self-update a newly paired or rejoined device asked for to get a generation.
    pub mesh_self_update: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    pub epoch: u64,
    pub at: u64,
    pub security: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Generations {
    last: Option<u64>,
    epoch: Option<u64>,
    pub starts: Vec<Start>,
}

impl Generations {
    /// A device that joins at an epoch knows that epoch's start time from its row.
    pub fn joined_at(epoch_start: u64) -> Generations {
        Generations {
            last: Some(epoch_start),
            epoch: None,
            starts: vec![],
        }
    }

    pub fn merge(&mut self, c: &Commit) {
        if self.epoch.is_some_and(|epoch| c.epoch <= epoch) {
            return;
        }
        let new_day = self
            .last
            .is_none_or(|t| c.server_time / 86_400 > t / 86_400);
        let security = c.removal == Some(Removal::Security);
        if new_day || security || c.mesh_self_update {
            self.starts.push(Start {
                epoch: c.epoch,
                at: c.server_time,
                security,
            });
        }
        self.epoch = Some(c.epoch);
        self.last = Some(c.server_time);
    }
}

/// The generation a device sends under: the oldest one heard in this scope in the last day,
/// when the device holds it and it isn't older than the newest security removal it holds;
/// otherwise the newest it holds.
pub fn choose(held: &[Start], heard: &[(u64, u64)], now: u64) -> Option<u64> {
    let floor = held
        .iter()
        .filter(|s| s.security)
        .map(|s| s.epoch)
        .max()
        .unwrap_or(0);
    let holds = |e: u64| held.iter().any(|s| s.epoch == e);
    heard
        .iter()
        .filter(|(e, at)| *at <= now && now - *at <= 86_400 && holds(*e) && *e >= floor)
        .map(|(e, _)| *e)
        .min()
        .or_else(|| held.iter().map(|s| s.epoch).max())
}

/// The generations a device keeps: those inside the kept window, and the newest one it holds
/// for as long as it is the newest.
pub fn usable(held: &[Start], now: u64, days_kept: u64) -> Vec<Start> {
    let newest = held.iter().map(|s| s.epoch).max();
    held.iter()
        .copied()
        .filter(|s| {
            now.saturating_sub(s.at) <= days_kept.saturating_mul(86_400) || Some(s.epoch) == newest
        })
        .collect()
}

/// How many senders nearby can't read this device: those heard in this scope only under
/// generations (or replaced roots) older than the one it sends under.
pub fn older_nearby(heard: &[(u64, u64)], sending: u64) -> usize {
    let mut newest = std::collections::HashMap::new();
    for (sender, g) in heard {
        let e = newest.entry(*sender).or_insert(*g);
        *e = (*e).max(*g);
    }
    newest.values().filter(|g| **g < sending).count()
}
