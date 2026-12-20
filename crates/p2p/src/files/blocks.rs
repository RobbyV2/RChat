//! Verified block progress for one download. The host owns in-flight bytes
//! and their pipes. The same block cannot be assigned to two holders.
use crate::proto::hashing::{BLOCK, block_count};
use std::collections::VecDeque;

/// A block number is a 32-bit field on the bulk pipe. Hosts receive a
/// contiguous table of 32-byte hashes, including on a 32-bit device.
pub fn fits(size: u64) -> bool {
    block_count(size) <= u64::from(u32::MAX / 32)
}

pub fn length(size: u64, index: u32) -> Option<u32> {
    let offset = u64::from(index) * BLOCK;
    (offset < size).then(|| (size - offset).min(BLOCK) as u32)
}

/// Two bitmaps, one each for reserved and verified blocks. Released
/// reservations are retried in their original release order.
pub struct Blocks {
    bytes: u64,
    count: u32,
    stored: Vec<u8>,
    active: Vec<u8>,
    cursor: u32,
    retries: VecDeque<u32>,
    pending: u32,
    verified: u32,
    received: u64,
}

fn update(bits: &mut [u8], i: u32, set: bool) -> bool {
    let byte = &mut bits[(i / 8) as usize];
    let mask = 1 << (i % 8);
    let changed = (*byte & mask != 0) != set;
    if changed {
        *byte ^= mask;
    }
    changed
}

impl Blocks {
    pub fn new(bytes: u64) -> Option<Self> {
        if !fits(bytes) {
            return None;
        }
        let count = block_count(bytes) as u32;
        let len = count.div_ceil(8) as usize;
        Some(Self {
            bytes,
            count,
            stored: vec![0; len],
            active: vec![0; len],
            cursor: 0,
            retries: VecDeque::new(),
            pending: 0,
            verified: 0,
            received: 0,
        })
    }

    pub fn pending(&self) -> u32 {
        self.pending
    }

    pub fn verified(&self) -> u32 {
        self.verified
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn has(&self, i: u32) -> bool {
        i < self.count && self.stored[(i / 8) as usize] & (1 << (i % 8)) != 0
    }

    /// Restore a stored block or commit a verified write. A short final
    /// block can arrive first in a download from multiple holders.
    pub fn stored(&mut self, i: u32) {
        let Some(len) = length(self.bytes, i) else {
            return;
        };
        if update(&mut self.stored, i, true) {
            self.verified += 1;
            self.received += u64::from(len);
            if update(&mut self.active, i, false) {
                self.pending -= 1;
            }
        }
    }

    /// A pipe closed, a request timed out or a holder could not deliver.
    pub fn release(&mut self, i: u32) {
        if i < self.count && update(&mut self.active, i, false) {
            self.pending -= 1;
            self.retries.push_back(i);
        }
    }

    pub fn reserve(&mut self) -> Option<u32> {
        loop {
            let i = if let Some(i) = self.retries.pop_front() {
                i
            } else if self.cursor < self.count {
                self.cursor += 1;
                self.cursor - 1
            } else {
                return None;
            };
            if !self.has(i) && update(&mut self.active, i, true) {
                self.pending += 1;
                return Some(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_tail_and_reassign_only_failed_requests_in_release_order() {
        let mut b = Blocks::new(10 * BLOCK + 7).unwrap();
        for i in [10, 10, 11, u32::MAX] {
            b.stored(i);
        }
        assert_eq!((b.verified(), b.received(), b.pending()), (1, 7, 0));
        for i in 0..10 {
            assert_eq!(b.reserve(), Some(i));
        }
        assert_eq!(b.reserve(), None);
        for i in [9, 7, 9, 10, 11, u32::MAX] {
            b.release(i);
        }
        assert_eq!(b.pending(), 8);
        assert_eq!(b.reserve(), Some(9));
        assert_eq!(b.reserve(), Some(7));
        assert_eq!(b.reserve(), None);
        for i in (0..10).rev() {
            b.stored(i);
            b.release(i);
        }
        assert_eq!(b.pending(), 0);
        assert_eq!(b.reserve(), None);
        assert_eq!(b.received(), 10 * BLOCK + 7);
    }

    #[test]
    fn empty_files_and_ranges() {
        assert_eq!(Blocks::new(0).unwrap().reserve(), None);
        assert_eq!(length(0, 0), None);
        assert_eq!(length(2 * BLOCK, 1), Some(BLOCK as u32));
        assert_eq!(length(2 * BLOCK, 2), None);
        assert_eq!(length(BLOCK + 1, 1), Some(1));
        assert!(Blocks::new(u64::MAX).is_none());
    }
}
