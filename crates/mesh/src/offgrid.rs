//! One device store per account. A frame that opens may still be a forgery by
//! another key holder. Keep its exact bytes for upload. Resolve author and
//! deletion only from authenticated receipts and settlements.

use crate::body::{Message, Target};
use crate::frame::{Head, Kind, split};
use crate::instance::{FASTEST, FUTURE_MINUTES, Limits, burst_for};
use crate::keys::{KeyId, Reader};
use crate::seal::{FrameHash, frame_hash};
use std::collections::{HashMap, HashSet};

pub const STORE_MAX: usize = 10_000;
pub const PER_COUNTER_MAX: usize = 2;
const PROOF_MAX: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Unconfirmed,
    Confirmed,
    Withdrawn,
    Deleted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    Shown,
    Duplicate,
    Unreadable,
    OutsideWindow,
    Capped,
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    NotYetConfirmed,
    Confirmed,
    UnconfirmedDelete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    pub key: KeyId,
    pub counter: u32,
    pub minute: u32,
    pub hash: FrameHash,
}

pub struct Item {
    pub receipt: Receipt,
    pub message: Message,
    pub head: Head,
    pub state: State,
    bytes: Vec<u8>,
    retry: Option<u32>,
}

struct Settlement {
    upto: u32,
    deleted: HashSet<u32>,
    at: u32,
}

#[derive(Default)]
pub struct OffGrid {
    items: HashMap<FrameHash, Item>,
    confirmed: HashMap<(KeyId, u32), Receipt>,
    settled: HashMap<KeyId, Settlement>,
    deletion_count: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProofError {
    Conflict,
    Full,
    OutOfRange,
}

impl OffGrid {
    pub fn receive<'a>(
        &mut self,
        bytes: &[u8],
        candidates: impl IntoIterator<Item = &'a Reader>,
        now: u32,
        limits: Limits,
    ) -> Received {
        let Some(p) = split(bytes) else {
            return Received::Unreadable;
        };
        let head = p.head;
        if head.kind == Kind::Ack as u8 {
            return Received::Unreadable;
        }
        if head.minute < limits.cutoff(now) || head.minute > now.saturating_add(FUTURE_MINUTES) {
            return Received::OutsideWindow;
        }
        let hash = frame_hash(bytes);
        if self.items.contains_key(&hash) {
            return Received::Duplicate;
        }
        let opened = candidates
            .into_iter()
            .find_map(|k| k.open(bytes).map(|body| (k.id(), body)));
        let Some((key, message)) = opened else {
            return Received::Unreadable;
        };
        let receipt = Receipt {
            key,
            counter: head.counter,
            minute: head.minute,
            hash,
        };
        let proof = self.confirmed.get(&(key, head.counter));
        let confirmed = proof == Some(&receipt);
        if proof.is_some() && !confirmed {
            return Received::Settled;
        }
        if let Some(s) = self.settled.get(&key)
            && (s.deleted.contains(&head.counter) || (!confirmed && head.counter <= s.upto))
        {
            return Received::Settled;
        }
        if !confirmed {
            let mut on_counter = 0;
            let (mut before, mut after) = (0, 0);
            for item in self
                .items
                .values()
                .filter(|x| x.receipt.key == key && x.state == State::Unconfirmed)
            {
                if item.receipt.counter == head.counter {
                    on_counter += 1;
                }
                let m = item.head.minute;
                if m.abs_diff(head.minute) <= 1 {
                    before += u32::from(m <= head.minute);
                    after += u32::from(m >= head.minute);
                }
            }
            if on_counter >= PER_COUNTER_MAX || before.max(after) >= burst_for(FASTEST) {
                return Received::Capped;
            }
        }
        if self.items.len() >= STORE_MAX {
            let eviction = self
                .items
                .values()
                .filter(|x| x.state != State::Confirmed)
                .min_by_key(|x| (x.state == State::Unconfirmed, x.head.minute))
                .map(|x| x.receipt.hash);
            let Some(old) = eviction else {
                return Received::Capped;
            };
            self.items.remove(&old);
        }
        let state = if confirmed {
            State::Confirmed
        } else {
            State::Unconfirmed
        };
        self.items.insert(
            hash,
            Item {
                receipt,
                message,
                head,
                state,
                bytes: bytes.to_owned(),
                retry: Some(now),
            },
        );
        Received::Shown
    }

    /// The caller verifies the author and the full mesh_of fields against
    /// the instance message or signed repost before passing a receipt.
    pub fn confirm(&mut self, proof: Receipt) -> Result<(), ProofError> {
        let at = (proof.key, proof.counter);
        if let Some(old) = self.confirmed.get(&at) {
            return if *old == proof {
                Ok(())
            } else {
                Err(ProofError::Conflict)
            };
        }
        if self.confirmed.len() >= PROOF_MAX {
            return Err(ProofError::Full);
        }
        if self
            .items
            .get(&proof.hash)
            .is_some_and(|item| item.receipt != proof)
        {
            return Err(ProofError::Conflict);
        }
        self.confirmed.insert(at, proof);
        for item in self.items.values_mut() {
            if (item.receipt.key, item.receipt.counter) != at || item.state == State::Deleted {
                continue;
            }
            item.state = if item.receipt == proof {
                State::Confirmed
            } else {
                State::Withdrawn
            };
        }
        Ok(())
    }

    /// Only an authenticated refusal can withdraw a held frame. An upload
    /// acknowledgement alone cannot make a delete or reaction authoritative.
    pub fn upload_result(&mut self, hash: FrameHash, outcome: crate::instance::Uplink, now: u32) {
        use crate::instance::Uplink;
        let Some(item) = self.items.get_mut(&hash) else {
            return;
        };
        if item.state != State::Unconfirmed {
            return;
        }
        match outcome {
            Uplink::Forged => item.state = State::Withdrawn,
            Uplink::Later => item.retry = Some(now.saturating_add(60)),
            Uplink::Accepted | Uplink::Duplicate | Uplink::Stale => item.retry = None,
            _ => item.retry = Some(now.saturating_add(1)),
        }
    }

    pub fn pending(
        &self,
        route: crate::keys::Route,
        now: u32,
        limits: Limits,
    ) -> Vec<(FrameHash, &[u8])> {
        let mut due: Vec<_> = self
            .items
            .values()
            .filter(|x| {
                !x.head.p2p
                    && x.head.route == route
                    && x.state == State::Unconfirmed
                    && x.head.minute >= limits.cutoff(now)
                    && x.retry.is_some_and(|at| at <= now)
            })
            .collect();
        due.sort_unstable_by_key(|x| (x.head.minute, x.head.sender, x.head.counter));
        due.into_iter()
            .take(crate::instance::GATEWAY_BATCH)
            .map(|x| (x.receipt.hash, x.bytes.as_slice()))
            .collect()
    }

    /// Merge authenticated settlements monotonically. An old replay cannot
    /// reduce the floor or resurrect a previously deleted item.
    pub fn settle(
        &mut self,
        key: KeyId,
        upto: u32,
        deleted: &[u32],
        now: u32,
    ) -> Result<(), ProofError> {
        if deleted.len() > STORE_MAX || deleted.iter().any(|&n| n > upto) {
            return Err(ProofError::OutOfRange);
        }
        let previous = self.settled.get(&key);
        if previous.is_none() && self.settled.len() >= PROOF_MAX {
            return Err(ProofError::Full);
        }
        let add: HashSet<_> = deleted
            .iter()
            .copied()
            .filter(|n| previous.is_none_or(|s| !s.deleted.contains(n)))
            .collect();
        if self.deletion_count + add.len() > PROOF_MAX {
            return Err(ProofError::Full);
        }
        self.deletion_count += add.len();
        let settlement = self.settled.entry(key).or_insert_with(|| Settlement {
            upto,
            deleted: HashSet::new(),
            at: now,
        });
        settlement.upto = settlement.upto.max(upto);
        settlement.at = settlement.at.max(now);
        settlement.deleted.extend(add);
        for item in self.items.values_mut().filter(|x| x.receipt.key == key) {
            if settlement.deleted.contains(&item.head.counter) {
                item.state = State::Deleted;
            } else if item.state == State::Unconfirmed && item.head.counter <= settlement.upto {
                item.state = State::Withdrawn;
            }
        }
        Ok(())
    }

    pub fn view(&self) -> Vec<(&Item, Label)> {
        let (mut done, mut pending) = (HashSet::new(), HashSet::new());
        for item in self.items.values() {
            if let Message::Delete(Target::Mesh(sender, n)) = &item.message {
                if *sender != item.head.sender {
                    continue;
                }
                let at = (item.receipt.key, *n);
                match item.state {
                    State::Confirmed => {
                        done.insert(at);
                    }
                    State::Unconfirmed => {
                        pending.insert(at);
                    }
                    _ => {}
                }
            }
        }
        let mut visible = vec![];
        for item in self.items.values() {
            let at = (item.receipt.key, item.head.counter);
            if !matches!(item.message, Message::Text { .. }) || done.contains(&at) {
                continue;
            }
            let label = match item.state {
                State::Withdrawn | State::Deleted => continue,
                _ if pending.contains(&at) => Label::UnconfirmedDelete,
                State::Confirmed => Label::Confirmed,
                State::Unconfirmed => Label::NotYetConfirmed,
            };
            visible.push((item, label));
        }
        visible.sort_unstable_by_key(|(x, _)| {
            (x.head.minute, x.head.sender, x.head.counter, x.receipt.hash)
        });
        visible
    }

    pub fn reactions(&self) -> impl Iterator<Item = (&Item, Label)> {
        self.items.values().filter_map(|item| {
            if !matches!(item.message, Message::React { .. }) {
                return None;
            }
            match item.state {
                State::Confirmed => Some((item, Label::Confirmed)),
                State::Unconfirmed => Some((item, Label::NotYetConfirmed)),
                _ => None,
            }
        })
    }

    pub fn withdrawn(&self) -> usize {
        self.items
            .values()
            .filter(|x| x.state == State::Withdrawn && x.head.kind == Kind::Msg as u8)
            .count()
    }

    pub fn sweep(&mut self, now: u32, limits: Limits) {
        let cutoff = limits.cutoff(now);
        self.items.retain(|_, x| x.head.minute >= cutoff);
        self.confirmed.retain(|_, proof| proof.minute >= cutoff);
        self.settled.retain(|_, s| s.at >= cutoff);
        self.deletion_count = self.settled.values().map(|s| s.deleted.len()).sum();
    }
}
