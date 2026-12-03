//! The automation engine of hosted servers: the compiled automations of each server, the jobs
//! that events and timers queue, and the workers that run them.

pub mod cache;
pub mod chain;
pub mod exec;
pub mod facts;
pub mod members;
pub mod produce;
pub mod queue;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rchat_automation::detect::Memory;
use rchat_automation::eval;
use rchat_automation::model::Trigger;

use tokio::sync::{Notify, Semaphore, broadcast};
use tokio::task::JoinHandle;

use crate::state::AppState;
use crate::ws::WsEvent;

pub use cache::Cache;

/// The engine's state in one copy of the instance.
#[derive(Default)]
pub struct Runtime {
    pub cache: Cache,
    /// The detector windows of this copy: sends, texts and joins per server, cooldowns.
    detect: Mutex<Memory>,
    wake: Notify,
}

impl Runtime {
    pub fn windows(&self) -> MutexGuard<'_, Memory> {
        self.detect.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes an event of `server` into the detector windows.
    pub fn observe(&self, server: &str, ev: &eval::Event) {
        self.windows().observe(server, ev);
    }

    /// The `join_rate` events the joins of `server` make at `at` for these triggers.
    pub fn join_rates<'a>(
        &self,
        server: &str,
        at: i64,
        triggers: impl IntoIterator<Item = &'a Trigger>,
    ) -> Vec<(String, eval::Event)> {
        self.windows().join_rates(server, at, triggers)
    }

    /// Lets the workers look for due jobs now.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    async fn wait(&self) {
        let _ = tokio::time::timeout(IDLE, self.wake.notified()).await;
    }
}

/// How long idle workers wait before they look for due jobs again.
const IDLE: Duration = Duration::from_secs(1);

/// Starts the workers and the cache's follower of `automations_changed`.
pub fn spawn(state: &AppState) -> Vec<JoinHandle<()>> {
    let follower = state.clone();
    let mut events = state.hub.subscribe();
    let follow = tokio::spawn(async move {
        if let Err(e) = follower.automations.cache.load_masks(&follower.db).await {
            tracing::warn!("reading which servers have automations failed: {e}");
        }
        loop {
            match events.recv().await {
                Ok(WsEvent::AutomationsChanged { server, version: _ }) => {
                    follower.automations.cache.forget(&server);
                    if let Err(e) = follower
                        .automations
                        .cache
                        .reload_mask(&follower.db, &server)
                        .await
                    {
                        tracing::warn!("reading the automations of a server failed: {e}");
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    follower.automations.cache.forget_all();
                    if let Err(e) = follower.automations.cache.load_masks(&follower.db).await {
                        tracing::warn!("reading which servers have automations failed: {e}");
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    let worker = state.clone();
    let work = tokio::spawn(async move {
        let pool = Arc::new(Semaphore::new(worker.limits.automation_workers.max(1)));
        loop {
            worker.automations.wait().await;
            if let Err(e) = Box::pin(queue::dispatch(&worker, &pool)).await {
                tracing::warn!("running automation jobs failed: {e}");
            }
        }
    });
    vec![follow, work]
}
