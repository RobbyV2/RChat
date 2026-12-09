use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

/// The jobs this process runs now, by key. A job enters once and leaves when its `Entered`
/// drops: at its end, when its task panics, and when it is cancelled.
pub struct Running(Mutex<Option<HashSet<String>>>);

/// A job that entered a `Running` set, in it until dropped.
#[must_use]
pub struct Entered {
    set: &'static Running,
    key: String,
}

impl Running {
    pub const fn new() -> Running {
        Running(Mutex::new(None))
    }

    fn keys(&self) -> MutexGuard<'_, Option<HashSet<String>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Enters the job `key`, or answers `None` while it is in the set.
    pub fn enter(&'static self, key: String) -> Option<Entered> {
        self.keys()
            .get_or_insert_with(HashSet::new)
            .insert(key.clone())
            .then_some(Entered { set: self, key })
    }

    /// Takes out every job whose key starts with `prefix`.
    pub fn forget(&self, prefix: &str) {
        if let Some(keys) = self.keys().as_mut() {
            keys.retain(|key| !key.starts_with(prefix));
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
        if let Some(keys) = self.set.keys().as_mut() {
            keys.remove(&self.key);
        }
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
        let _gone = SET.enter("two\n1".to_string()).expect("entered");
        SET.forget("two\n");
        assert!(SET.enter("two\n1".to_string()).is_some());
        assert!(SET.enter("one\n1".to_string()).is_none());
        drop(kept);
    }
}
