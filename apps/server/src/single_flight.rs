use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::OwnedMutexGuard;

type Entry = (Arc<tokio::sync::Mutex<()>>, usize);

/// Work keyed by a string that runs one at a time per key: a caller enters, waits for the ones
/// before it and leaves when its `Flight` drops. A key is kept only while someone holds or
/// waits for it, also when a caller is dropped while it waits.
pub struct SingleFlight(Mutex<BTreeMap<String, Entry>>);

/// One caller's place under a key of a `SingleFlight`.
pub struct Flight {
    of: &'static SingleFlight,
    key: String,
    held: Option<OwnedMutexGuard<()>>,
}

impl SingleFlight {
    pub const fn new() -> SingleFlight {
        SingleFlight(Mutex::new(BTreeMap::new()))
    }

    fn map(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Waits until no earlier caller holds `key`, then holds it.
    pub async fn enter(&'static self, key: &str) -> Flight {
        let lock = {
            let mut map = self.map();
            let entry = map
                .entry(key.to_owned())
                .or_insert_with(|| (Arc::default(), 0));
            entry.1 += 1;
            Arc::clone(&entry.0)
        };
        let mut flight = Flight {
            of: self,
            key: key.to_owned(),
            held: None,
        };
        flight.held = Some(lock.lock_owned().await);
        flight
    }

    /// How many keys are held or waited for.
    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for SingleFlight {
    fn default() -> SingleFlight {
        SingleFlight::new()
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.held = None;
        let mut map = self.of.map();
        if let Some(entry) = map.get_mut(&self.key) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                map.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn callers_of_one_key_take_turns_and_the_key_goes_with_the_last() {
        static FLIGHTS: SingleFlight = SingleFlight::new();
        let first = FLIGHTS.enter("a").await;
        let other = FLIGHTS.enter("b").await;
        assert_eq!(FLIGHTS.len(), 2);
        let waiting = tokio::spawn(async { FLIGHTS.enter("a").await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!waiting.is_finished(), "the second caller waits");
        drop(first);
        let second = waiting.await.expect("second");
        assert_eq!(FLIGHTS.len(), 2);
        drop(second);
        drop(other);
        assert!(FLIGHTS.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_dropped_while_it_waits_leaves_nothing_behind() {
        static FLIGHTS: SingleFlight = SingleFlight::new();
        let held = FLIGHTS.enter("a").await;
        let waiting = tokio::spawn(async { FLIGHTS.enter("a").await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        waiting.abort();
        assert!(waiting.await.is_err());
        drop(held);
        assert!(FLIGHTS.is_empty());
        let cancelled = tokio::time::timeout(Duration::from_millis(1), async {
            let _held = FLIGHTS.enter("b").await;
            std::future::pending::<()>().await
        })
        .await;
        assert!(cancelled.is_err());
        assert!(
            FLIGHTS.is_empty(),
            "a holder dropped mid-work leaves no key"
        );
    }
}
