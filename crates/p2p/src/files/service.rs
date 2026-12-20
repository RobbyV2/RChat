//! The holder's side of one ordered bulk pipe. A request consumes credit
//! until it is cancelled, refused or its last batch has been queued.
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Queued,
    Duplicate,
    Busy,
}

#[derive(Default)]
struct Window {
    since: Option<u64>,
    count: u32,
}

impl Window {
    fn count(&mut self, now: u64, period: u64, free: u32) -> bool {
        let start = self.since.get_or_insert(now);
        if now.saturating_sub(*start) >= period {
            *start = now;
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        self.count > free
    }
}

#[derive(Default)]
pub struct Service {
    // The front stays in the queue during asynchronous reads and writes.
    requests: VecDeque<(String, u32)>,
    active: bool,
    control: u32,
    busy: Window,
    cancels: Window,
    strikes: u32,
    forgiven: Option<u64>,
    recent: VecDeque<(String, u64)>,
}

impl Service {
    pub fn request(&mut self, root: &str, block: u32, max: u32) -> Admission {
        if self.requests.iter().any(|(h, i)| h == root && *i == block) {
            return Admission::Duplicate;
        }
        if self.requests.len() >= max as usize {
            return Admission::Busy;
        }
        self.requests.push_back((root.to_owned(), block));
        Admission::Queued
    }

    /// The host has a single reader. It starts another read only after the
    /// previous one has returned, including after cancellation or release.
    pub fn begin(&mut self) -> Option<(&str, u32)> {
        if self.active {
            return None;
        }
        let (root, index) = self.requests.front()?;
        self.active = true;
        Some((root, *index))
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn release(&mut self) {
        if self.active {
            self.requests.pop_front();
            self.active = false;
        }
    }

    /// Invalidate a read even when the revocation arrives while the host
    /// is still awaiting the access check. Queued reads will recheck access.
    pub fn revoke(&mut self, root: &str) -> Option<u32> {
        let (h, block) = self.requests.front()?;
        if !self.active || h != root {
            return None;
        }
        let block = *block;
        self.release();
        Some(block)
    }

    pub fn cancel(&mut self, root: &str, block: u32) -> bool {
        let Some(at) = self
            .requests
            .iter()
            .position(|(h, i)| h == root && *i == block)
        else {
            return false;
        };
        self.requests.remove(at);
        if at == 0 {
            self.active = false;
        }
        true
    }

    pub fn control(&self) -> u32 {
        self.control
    }

    pub fn begin_control(&mut self, max: u32) -> bool {
        if self.control >= max {
            return false;
        }
        self.control += 1;
        true
    }

    pub fn end_control(&mut self) {
        self.control = self.control.saturating_sub(1);
    }

    pub fn excessive(&mut self, cancel: bool, now: u64, period: u64, free: u32) -> bool {
        let window = if cancel {
            &mut self.cancels
        } else {
            &mut self.busy
        };
        window.count(now, period, free)
    }

    pub fn strike(&mut self, now: u64, period: u64, count: u32) -> u32 {
        let at = self.forgiven.get_or_insert(now);
        let elapsed = now.saturating_sub(*at);
        let forgiven = elapsed / period.max(1);
        *at += forgiven * period.max(1);
        self.strikes = self
            .strikes
            .saturating_sub(forgiven.min(u64::from(u32::MAX)) as u32)
            .saturating_add(count);
        self.strikes
    }

    /// A late request can cross a revocation. Recent access suppresses a
    /// strike in that case but never grants read access.
    pub fn granted(&mut self, root: &str, now: u64, grace: u64) {
        self.recent.retain(|(h, _)| h != root);
        if self.recent.len() == 16 {
            self.recent.pop_front();
        }
        self.recent
            .push_back((root.to_owned(), now.saturating_add(grace)));
    }

    pub fn recent(&self, root: &str, now: u64) -> bool {
        self.recent
            .iter()
            .any(|(h, until)| h == root && *until > now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Admission::*;
    use serde_json::Value;

    #[test]
    fn recorded_requests_count_against_credit_until_finished() {
        let wire: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/blobs.json")).unwrap();
        let root = wire["query"]["h"].as_str().unwrap();
        let block = wire["query"]["block"].as_u64().unwrap() as u32;
        let credit = crate::files::metadata::credit(&wire["reply"]["credit"]).unwrap();
        let mut s = Service::default();
        assert_eq!(s.request(root, block, credit), Queued);
        assert_eq!(s.begin(), Some((root, block)));
        assert_eq!(s.begin(), None);
        assert_eq!(s.request(root, block + 1, credit), Queued);
        assert_eq!(s.request(root, block, credit), Duplicate);
        assert_eq!(s.request(root, block + 2, credit), Busy);
        assert!(s.cancel(root, block + 1));
        assert!(s.active());
        assert!(s.cancel(root, block));
        assert!(!s.active());
        assert_eq!(s.request(root, block, credit), Queued);
        // Late release of the cancelled read must leave the retry in place.
        s.release();
        assert_eq!(s.begin(), Some((root, block)));
        assert_eq!(s.revoke("unrelated"), None);
        assert!(s.active());
        assert_eq!(s.revoke(root), Some(block));
        assert_eq!(s.revoke(root), None);
        assert!(!s.cancel(root, block));
        assert_eq!(s.begin(), None);
    }

    #[test]
    fn control_and_cancellation_budgets_are_independent() {
        let mut s = Service::default();
        assert!(s.begin_control(1));
        assert!(!s.begin_control(1));
        assert_eq!(s.control(), 1);
        s.end_control();
        assert!(s.begin_control(1));
        assert!(!s.excessive(false, 0, 100, 1));
        assert!(s.excessive(false, 99, 100, 1));
        assert!(!s.excessive(true, 99, 100, 1));
        assert!(!s.excessive(false, 100, 100, 1));
        assert!(s.excessive(true, 100, 100, 1));
        assert_eq!(s.strike(0, 100, 2), 2);
        assert_eq!(s.strike(100, 100, 1), 2);
        assert_eq!(s.strike(50, 100, 1), 3);
        assert_eq!(s.strike(400, 100, 1), 1);
    }

    #[test]
    fn revocation_grace_is_bounded_and_expires() {
        let mut s = Service::default();
        for i in 0..16 {
            s.granted(&i.to_string(), 5, 100);
        }
        s.granted("0", 10, 100);
        s.granted("new", 12, 100);
        assert!(!s.recent("1", 13));
        assert!(s.recent("0", 109));
        assert!(!s.recent("0", 110));
        assert!(s.recent("new", 110));
        assert!(!s.recent("new", 112));
    }
}
