//! Observe a gateway only after an authenticated uplink committed. Gateway
//! handles are local to this instance and come from the submitting transport.

use std::collections::HashMap;

use crate::budget::FRAME_MAX;
use crate::instance::{Delivery, GATEWAY_BATCH, Index, Instance, Uplink, WriteError};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Gateway(pub [u8; 16]);

#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub node: u32,
    pub received_at: u64,
    pub frame: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Size,
    Disabled,
    Limited,
    Clock,
}

struct Device {
    node: u32,
    recent: Vec<(Gateway, u64)>,
}

impl Device {
    fn heard(&mut self, gateway: Gateway, node: u32, at: u64) {
        if self.node != node {
            return;
        }
        if let Some((_, old)) = self.recent.iter_mut().find(|(id, _)| *id == gateway) {
            *old = (*old).max(at);
        } else {
            self.recent.push((gateway, at));
        }
        self.recent.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        self.recent.truncate(2);
    }
}

/// An in-memory directory for one instance. Seconds are Unix time. A device id
/// identifies the live pairing row, including when accounts share a node.
#[derive(Default)]
pub struct Directory {
    devices: HashMap<u64, Device>,
}

impl Directory {
    pub fn bind(&mut self, device: u64, node: u32) {
        self.devices.insert(
            device,
            Device {
                node,
                recent: Vec::new(),
            },
        );
    }

    pub fn revoke(&mut self, device: u64) {
        self.devices.remove(&device);
    }

    /// Recheck the subscription and reserve airtime separately at each
    /// destination. A failing or unavailable reservation yields no dispatch.
    pub fn targets(
        &self,
        device: u64,
        now: u64,
        heard_hours: u32,
        mut reserve: impl FnMut(Gateway) -> bool,
    ) -> Vec<Gateway> {
        let Some(device) = self.devices.get(&device) else {
            return Vec::new();
        };
        if !(1..=72).contains(&heard_hours) {
            return Vec::new();
        }
        device
            .recent
            .iter()
            .filter_map(|&(gateway, at)| {
                let age = now.checked_sub(at)?;
                (age < u64::from(heard_hours) * 3600 && reserve(gateway)).then_some(gateway)
            })
            .collect()
    }
}

/// Each gateway pays for every submitted frame, even a duplicate or forgery.
/// Admission of an oversized or over-quota batch changes no delivery state.
#[derive(Default)]
pub struct Ingress {
    per_minute: u32,
    minute: u64,
    counts: HashMap<Gateway, u32>,
}

pub struct Batch<'a> {
    gateway: Gateway,
    records: &'a [Record<'a>],
    arrival: u64,
    minute: u32,
}

impl Ingress {
    pub fn enabled(per_minute: u32) -> Option<Self> {
        (1..=6000).contains(&per_minute).then(|| Self {
            per_minute,
            ..Self::default()
        })
    }

    /// The gateway belongs to the admitted connection. A field inside a
    /// submitted frame never selects an endpoint or another gateway's quota.
    pub fn admit<'a>(
        &mut self,
        gateway: Gateway,
        records: &'a [Record<'a>],
        arrival: u64,
    ) -> Result<Batch<'a>, Refused> {
        if self.per_minute == 0 {
            return Err(Refused::Disabled);
        }
        if !(1..=GATEWAY_BATCH).contains(&records.len())
            || records.iter().any(|r| r.frame.len() > FRAME_MAX)
        {
            return Err(Refused::Size);
        }
        let minute = arrival
            .checked_sub(crate::frame::EPOCH_UNIX)
            .ok_or(Refused::Clock)?
            / 60;
        if minute < self.minute || minute > 0xff_ffff {
            return Err(Refused::Clock);
        }
        if minute > self.minute {
            self.minute = minute;
            self.counts.clear();
        }
        let count = records.len() as u32;
        if count > self.per_minute
            || (self.counts.len() >= 100_000 && !self.counts.contains_key(&gateway))
        {
            return Err(Refused::Limited);
        }
        let used = self.counts.entry(gateway).or_default();
        if *used > self.per_minute - count {
            return Err(Refused::Limited);
        }
        *used += count;
        Ok(Batch {
            gateway,
            records,
            arrival,
            minute: minute as u32,
        })
    }
}

impl Batch<'_> {
    /// Dispatch a batch already grouped by hosted scope. The trusted arrival
    /// time controls admission and bounds any last-heard timestamp.
    pub fn deliver<P>(
        self,
        instance: &mut Instance<P>,
        index: &Index<'_, P>,
        directory: &mut Directory,
        mut commit: impl FnMut(Delivery<'_>) -> Result<(), WriteError>,
    ) -> Vec<Uplink> {
        let mut replies = Vec::with_capacity(self.records.len());
        for record in self.records {
            let mut sender = None;
            let outcome = instance.uplink(index, record.frame, self.minute, |delivery| {
                let device = delivery.device;
                commit(delivery)?;
                sender = Some(device);
                Ok(())
            });
            if outcome == Uplink::Accepted
                && let Some(device) = sender.and_then(|id| directory.devices.get_mut(&id))
            {
                device.heard(
                    self.gateway,
                    record.node,
                    record.received_at.min(self.arrival),
                );
            }
            replies.push(outcome);
        }
        replies
    }
}
