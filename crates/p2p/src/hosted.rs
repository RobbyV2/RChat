//! Hosted-message attachments. The instance signs a grant for one pair of
//! tabs. The transport only moves frames, and the store acknowledges bytes
//! after its writes finish. Nothing here is shared with calls or a P2P identity.
use crate::proto::{bytes::hex, hosted::verify};
use rchat_crypto::hash::Sha256Stream;
use std::collections::{HashMap, VecDeque};

pub const CHUNK: u64 = 256 * 1024;
pub const LEGACY_MAX: u64 = 25 * 1024 * 1024;
pub const ACK_WINDOW: u64 = 8 * 1024 * 1024;
pub const PENDING_MAX: u64 = 32 * 1024 * 1024;
pub const SERVE_MAX: usize = 4;
pub const PER_USER: usize = 2;
pub const PER_MINUTE: usize = 12;
pub const STALL_MS: f64 = 20_000.;
pub const IDLE_MS: u64 = 30_000;
pub const MAX_JS: u64 = (1 << 53) - 1;
const BUFFERED_MAX: usize = 16;

pub fn deadline_ms(size: u64) -> f64 {
    120_000. + size as f64 / (64. * 1024.) * 1000.
}

pub fn token_user(
    key: &[u8; 32],
    token: &str,
    id: &str,
    user: &str,
    local: &str,
    from: &str,
    now: i64,
) -> Option<String> {
    let grant = verify(key, token, now)?;
    (!id.is_empty()
        && !local.is_empty()
        && !from.is_empty()
        && !user.is_empty()
        && !grant.requester.is_empty()
        && grant.p2p_id == id
        && grant.hoster.to_lowercase() == user.to_lowercase()
        && grant.hoster_peer == local
        && grant.requester_peer == from)
        .then_some(grant.requester)
}

/// Limits apply to the account named by the verified grant, across tab ids.
#[derive(Default)]
pub struct Serve {
    active: HashMap<String, usize>,
    recent: HashMap<String, VecDeque<i64>>,
}

impl Serve {
    pub fn active(&self) -> usize {
        self.active.values().sum()
    }
    pub fn admit(&mut self, user: &str, now_ms: i64) -> bool {
        if self.active() >= SERVE_MAX || self.active.get(user).copied().unwrap_or(0) >= PER_USER {
            return false;
        }
        let cutoff = now_ms.saturating_sub(60_000);
        if self.recent.len() > 256 {
            self.recent
                .retain(|_, rows| rows.back().is_some_and(|at| *at > cutoff));
        }
        let rows = self.recent.entry(user.into()).or_default();
        while rows.front().is_some_and(|at| *at <= cutoff) {
            rows.pop_front();
        }
        if rows.len() >= PER_MINUTE {
            return false;
        }
        rows.push_back(now_ms);
        *self.active.entry(user.into()).or_default() += 1;
        true
    }
    pub fn release(&mut self, user: &str) {
        if let Some(count) = self.active.get_mut(user) {
            *count -= 1;
            if *count == 0 {
                self.active.remove(user);
            }
        }
    }
}

pub struct Upload {
    total: u64,
    sent: u64,
    ack: Option<u64>,
    deadline: f64,
    stall: f64,
    waiting: Option<(usize, u64, f64)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Send {
    Chunk(u64),
    Wait,
    End,
    Stop,
}

impl Upload {
    pub fn new(total: u64, acks: bool, deadline: f64, stall: f64) -> Self {
        Self {
            total,
            sent: 0,
            ack: acks.then_some(0),
            deadline,
            stall,
            waiting: None,
        }
    }
    pub fn acknowledged(&mut self, got: u64) {
        if let Some(ack) = &mut self.ack
            && got > *ack
            && got <= self.sent
        {
            *ack = got;
        }
    }
    /// Poll again after a short delay on Wait. A stalled peer cannot
    /// extend the total deadline by acknowledging one byte at a time.
    pub fn poll(&mut self, now: f64, buffered: usize) -> Send {
        if now > self.deadline {
            return Send::Stop;
        }
        if self.sent == self.total {
            return Send::End;
        }
        let unacked = self.ack.map_or(0, |ack| self.sent - ack);
        if buffered > BUFFERED_MAX || unacked > ACK_WINDOW {
            let moved = match self.waiting {
                Some((last, pending, at)) if buffered >= last && unacked >= pending => at,
                _ => now,
            };
            self.waiting = Some((buffered, unacked, moved));
            return if now - moved > self.stall {
                Send::Stop
            } else {
                Send::Wait
            };
        }
        self.waiting = None;
        let count = (self.total - self.sent).min(CHUNK);
        self.sent += count;
        Send::Chunk(count)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Busy,
    Large,
    Size,
    Data,
    Over,
    Short,
    Slow,
    Mismatch,
}
impl Error {
    pub fn text(&self) -> &'static str {
        match self {
            Self::Missing => "File not available",
            Self::Busy => "The sender is busy, try again in a moment",
            Self::Large => "P2P download failed: file too large",
            Self::Size => "P2P download failed: wrong size",
            Self::Data => "P2P download failed: bad data",
            Self::Over => "P2P download failed: too much data",
            Self::Short => "P2P download failed: incomplete file",
            Self::Slow => "P2P download failed: storage is too slow",
            Self::Mismatch => "The file didn't match what was sent and was discarded",
        }
    }
}

pub struct Download {
    size: Option<u64>,
    expected: Option<String>,
    total: Option<u64>,
    received: u64,
    stored: u64,
    sha: Sha256Stream,
}

impl Download {
    pub fn new(size: Option<u64>, expected: Option<String>) -> Result<Self, Error> {
        if size.is_some_and(|n| n > MAX_JS) {
            return Err(Error::Large);
        }
        if expected.as_ref().is_some_and(|s| {
            s.len() != 64
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(Error::Mismatch);
        }
        Ok(Self {
            size,
            expected,
            total: None,
            received: 0,
            stored: 0,
            sha: Sha256Stream::new(),
        })
    }
    pub fn legacy_cap(&self) -> u64 {
        self.size.unwrap_or(LEGACY_MAX).min(LEGACY_MAX)
    }
    pub fn total(&self) -> Option<u64> {
        self.total
    }
    pub fn received(&self) -> u64 {
        self.received
    }
    pub fn meta(&mut self, total: u64, legacy: bool) -> Result<(), Error> {
        if self.total.is_some() {
            return Err(Error::Missing);
        }
        if !legacy && total > self.size.unwrap_or(LEGACY_MAX) {
            return Err(Error::Large);
        }
        if legacy && total > self.legacy_cap() || self.size.is_some_and(|n| n != total) {
            return Err(Error::Size);
        }
        self.total = Some(total);
        Ok(())
    }
    /// Check the length before copying a peer buffer into Wasm memory.
    pub fn check(&self, count: u64) -> Result<(), Error> {
        let total = self.total.ok_or(Error::Missing)?;
        if count > total - self.received {
            return Err(Error::Over);
        }
        if count > PENDING_MAX - (self.received - self.stored) {
            return Err(Error::Slow);
        }
        if count == 0 && total != 0 {
            return Err(Error::Data);
        }
        Ok(())
    }
    pub fn chunk(&mut self, bytes: &[u8]) -> Result<u64, Error> {
        self.check(bytes.len() as u64)?;
        self.sha.update(bytes);
        self.received += bytes.len() as u64;
        Ok(self.received)
    }
    /// Only completed writes give the sender more credit.
    pub fn stored(&mut self, count: u64) -> Result<u64, Error> {
        if count > self.received - self.stored {
            return Err(Error::Over);
        }
        self.stored += count;
        Ok(self.stored)
    }
    pub fn end(&self) -> Result<(), Error> {
        if self.total.ok_or(Error::Missing)? != self.received {
            return Err(Error::Short);
        }
        Ok(())
    }
    pub fn finish(self) -> Result<bool, Error> {
        self.end()?;
        if self.stored != self.received {
            return Err(Error::Short);
        }
        if let Some(expected) = self.expected {
            if hex(&self.sha.finish()) != expected {
                return Err(Error::Mismatch);
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests;
