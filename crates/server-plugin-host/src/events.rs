//! One bounded FIFO per plugin. A switch change retires queued work, even if
//! the operator turns the plugin back on before the next event is delivered.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use rchat_server_api::BoxFut;
use tokio::sync::mpsc;

const CAPACITY: usize = 1024;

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
