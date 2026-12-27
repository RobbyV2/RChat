//! One bounded FIFO per plugin. A switch change retires queued work, even if
//! the operator turns the plugin back on before the next event is delivered.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rchat_server_api::{
    BoxFut, Caller, Point, SettingChanged, SettingScope,
    points::{instance, settings},
};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::{Live, chain};

const CAPACITY: usize = 1024;

pub(crate) enum Phase {
    Starting,
    Listening,
    Stopping,
}

/// The final sender drops when all stop handlers finish or are discarded.
#[derive(Clone)]
pub(crate) struct Flush {
    pub(crate) deadline: Instant,
    _pending: watch::Sender<()>,
}

impl Live {
    pub fn started(self: &Arc<Self>) {
        let mut phase = self.phase.lock().expect("plugin lifecycle");
        if matches!(*phase, Phase::Starting) {
            *phase = Phase::Listening;
            chain::enqueue::<instance::Started1>(self, None, (), None, None);
        }
    }

    /// Enqueue now, wait later. The time spent draining connections and any
    /// earlier queued events counts against the same bounded deadline.
    pub fn stopping(self: &Arc<Self>, grace: Option<Duration>) -> impl Future<Output = ()> + use<> {
        let limit = instance::Stopping1::DEADLINE;
        let deadline = Instant::now() + grace.map_or(limit, |d| d.min(limit));
        let (pending, mut done) = watch::channel(());
        let mut phase = self.phase.lock().expect("plugin lifecycle");
        if matches!(*phase, Phase::Listening) {
            *phase = Phase::Stopping;
            let flush = Flush {
                deadline,
                _pending: pending,
            };
            chain::enqueue::<instance::Stopping1>(self, None, (), None, Some(&flush));
        }
        async move {
            let _ = tokio::time::timeout_at(deadline, done.changed()).await;
        }
    }

    /// Changes are scoped to their owner, with no admin or account context.
    pub fn setting_changed(self: &Arc<Self>, plugin: &str, key: &str, scope: SettingScope) {
        let phase = self.phase.lock().expect("plugin lifecycle");
        if !matches!(*phase, Phase::Listening) {
            return;
        }
        let viewer = match scope {
            SettingScope::Domain(domain) | SettingScope::Account(domain) => {
                Some(Caller::issue(self.seal, None, false, domain))
            }
            _ => None,
        };
        let changed = SettingChanged::issue(self.seal, key, scope);
        chain::enqueue::<settings::Changed1>(self, viewer.as_ref(), changed, Some(plugin), None);
    }
}

#[derive(Default)]
pub(crate) struct Events {
    epoch: Arc<AtomicU64>,
    dropped: AtomicU64,
    sender: OnceLock<mpsc::Sender<(u64, BoxFut<()>)>>,
}

impl Events {
    pub(crate) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub(crate) fn enqueue(&self, run: BoxFut<()>) {
        let generation = self.epoch.load(Ordering::SeqCst);
        let sender = self.sender.get_or_init(|| {
            let (tx, mut rx) = mpsc::channel::<(u64, BoxFut<()>)>(CAPACITY);
            let epoch = self.epoch.clone();
            tokio::spawn(async move {
                while let Some((expected, job)) = rx.recv().await {
                    if expected == epoch.load(Ordering::SeqCst) {
                        job.await;
                    }
                }
            });
            tx
        });
        if sender.try_send((generation, run)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_wait_on_backpressure_and_no_old_work_after_restart() {
        let events = Events::default();
        let seen = Arc::new(AtomicU64::new(0));
        for _ in 0..=CAPACITY {
            let seen = seen.clone();
            events.enqueue(Box::pin(async move {
                seen.fetch_add(1, Ordering::Relaxed);
            }));
        }
        assert_eq!(events.dropped(), 1);
        events.invalidate();
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
        assert_eq!(seen.load(Ordering::Relaxed), 0);
    }
}
