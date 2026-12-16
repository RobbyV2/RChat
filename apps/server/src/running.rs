use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

/// The jobs this process runs now, by key. A job enters once and leaves when its `Entered`
/// drops: at its end, when its task panics, and when it is cancelled.
pub struct Running {
    keys: Mutex<BTreeSet<Arc<str>>>,
    left: tokio::sync::Notify,
}

/// A job that entered a `Running` set, in it until dropped.
#[must_use]
pub struct Entered {
    set: &'static Running,
    key: Arc<str>,
}

impl Running {
    pub const fn new() -> Running {
        Running {
            keys: Mutex::new(BTreeSet::new()),
            left: tokio::sync::Notify::const_new(),
        }
    }

    fn keys(&self) -> MutexGuard<'_, BTreeSet<Arc<str>>> {
        self.keys.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Enters the job `key`, or answers `None` while it is in the set.
    pub fn enter(&'static self, key: String) -> Option<Entered> {
        let key: Arc<str> = key.into();
        if !self.keys().insert(Arc::clone(&key)) {
            return None;
        }
        Some(Entered { set: self, key })
    }

    /// Takes out every job whose key starts with `prefix`.
    pub fn forget(&self, prefix: &str) {
        self.keys().retain(|key| !key.starts_with(prefix));
        self.left.notify_waiters();
    }

    /// Waits until the job `key` is not in the set.
    pub async fn left(&self, key: &str) {
        loop {
            let left = self.left.notified();
            tokio::pin!(left);
            left.as_mut().enable();
            if !self.keys().contains(key) {
                return;
            }
            left.await;
        }
    }
}

impl Default for Running {
    fn default() -> Running {
        Running::new()
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        let mut keys = self.set.keys();
        // A closed pool can be forgotten and its key reused before this guard drops.
        if keys
            .get(&self.key)
            .is_some_and(|held| Arc::ptr_eq(held, &self.key))
        {
            keys.remove(&self.key);
        }
        drop(keys);
        self.set.left.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_runs_once_at_a_time() {
        static SET: Running = Running::new();
        let first = SET.enter("a".to_string()).expect("entered");
        assert!(SET.enter("a".to_string()).is_none());
        assert!(SET.enter("a".to_string()).is_none());
        let other = SET.enter("b".to_string()).expect("another job");
        drop(first);
        assert!(SET.enter("a".to_string()).is_some());
        drop(other);
    }

    #[tokio::test]
    async fn a_job_that_panics_or_is_cancelled_leaves() {
        static SET: Running = Running::new();
        let died = tokio::spawn(async {
            let _entered = SET.enter("a".to_string()).expect("entered");
            panic!("the job blew up");
        })
        .await;
        assert!(died.is_err());
        assert!(SET.enter("a".to_string()).is_some());
        let waiting = tokio::spawn(async {
            let _entered = SET.enter("b".to_string()).expect("entered");
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        waiting.abort();
        assert!(waiting.await.is_err());
        assert!(SET.enter("b".to_string()).is_some());
    }

    #[test]
    fn forgetting_takes_out_a_prefix() {
        static SET: Running = Running::new();
        let kept = SET.enter("one\n1".to_string()).expect("entered");
        let gone = SET.enter("two\n1".to_string()).expect("entered");
        SET.forget("two\n");
        let replacement = SET.enter("two\n1".to_string()).expect("reopened");
        drop(gone);
        assert!(SET.enter("two\n1".to_string()).is_none());
        drop(replacement);
        assert!(SET.enter("one\n1".to_string()).is_none());
        drop(kept);
    }
}
