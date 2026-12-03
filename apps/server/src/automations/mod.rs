//! The automation engine of hosted servers: the compiled automations of each server, the jobs
//! that events and timers queue, and the workers that run them.

pub mod cache;
pub mod chain;
pub mod exec;
pub mod facts;
pub mod marks;
pub mod members;
pub mod produce;
pub mod queue;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rchat_automation::budget::{self, Admit, Bucket, Meter};
use rchat_automation::detect::Memory;
use rchat_automation::eval;
use rchat_automation::model::Trigger;
use std::collections::HashMap;

use tokio::sync::{Notify, Semaphore, broadcast};
use tokio::task::JoinHandle;

use crate::state::AppState;
use crate::ws::WsEvent;

pub use cache::Cache;

pub use crate::api::audit::automation_key as author_key;

/// How an automation's post or reaction shows its author: the name and picture it posted with
/// (a color or `identicon`), under its author key.
pub fn author_ref(id: i64, name: Option<&str>, avatar: Option<&str>) -> crate::api::UserRef {
    let color = avatar
        .filter(|c| crate::api::valid_color(c))
        .map(str::to_lowercase);
    crate::api::UserRef {
        username: author_key(id),
        display_name: name.unwrap_or("Automation").to_string(),
        avatar_kind: match color {
            Some(_) => crate::db::AvatarKind::Color,
            None => crate::db::AvatarKind::Identicon,
        },
        avatar_color: color,
        avatar_image: None,
    }
}

/// The current names and pictures of automations, by author key, for what names them outside
/// their own posts (reactions, pins). A deleted automation shows as `Automation`.
pub async fn current_refs(
    db: &crate::db::Db,
    ids: &[i64],
) -> std::collections::HashMap<String, crate::api::UserRef> {
    use sqlx::Row;
    let mut out: std::collections::HashMap<String, crate::api::UserRef> = ids
        .iter()
        .map(|id| (author_key(*id), author_ref(*id, None, None)))
        .collect();
    for chunk in ids.chunks(500) {
        let sql = format!(
            "SELECT id, name, body FROM automations WHERE id IN ({})",
            crate::api::placeholders(1, chunk.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for id in chunk {
            query = query.bind(*id);
        }
        let Ok(rows) = query.fetch_all(db).await else {
            continue;
        };
        for r in &rows {
            let (Ok(id), Ok(name)) = (r.try_get::<i64, _>(0), r.try_get::<String, _>(1)) else {
                continue;
            };
            let avatar = r
                .try_get::<String, _>(2)
                .ok()
                .and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok())
                .and_then(|b| b.get("avatar").and_then(|a| a.as_str()).map(str::to_string));
            out.insert(
                author_key(id),
                author_ref(id, Some(&name), avatar.as_deref()),
            );
        }
    }
    out
}

/// The automation an author key (`author_key`) names.
pub fn automation_of(author: &str) -> Option<i64> {
    author.strip_prefix("@auto:")?.parse().ok()
}

/// The engine's state in one copy of the instance.
#[derive(Default)]
pub struct Runtime {
    pub cache: Cache,
    /// The detector windows of this copy: sends, texts and joins per server, cooldowns.
    detect: Mutex<Memory>,
    /// The posting buckets of this copy: one per posting automation and one per server.
    meters: Mutex<Meters>,
    wake: Notify,
}

#[derive(Default)]
struct Meters {
    automations: HashMap<i64, Meter>,
    servers: HashMap<String, Bucket>,
}

/// How a run of a posting automation stands against the buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metered {
    Run,
    /// The server's bucket is empty: the run waits.
    Wait,
    /// The automation's own bucket is empty: the run is refused, and with `pause` it was
    /// refused in each of five minutes in a row.
    Refused {
        pause: bool,
    },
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

    /// Takes a run of posting automation `id` of `server` from the buckets: the automation's
    /// own of a tenth of `per_minute` (at least 60) and the server's of `per_minute`. `now_ms`
    /// is the clock's time.
    pub fn meter(&self, server: &str, id: i64, per_minute: u32, now_ms: i64) -> Metered {
        let mut meters = self.meters.lock().unwrap_or_else(|e| e.into_inner());
        let Meters {
            automations,
            servers,
        } = &mut *meters;
        let own = automations.entry(id).or_insert_with(|| {
            Meter::new(
                id,
                budget::Kind::Posting,
                budget::automation_rate(per_minute),
                now_ms,
            )
        });
        let shared = servers
            .entry(server.to_string())
            .or_insert_with(|| Bucket::new(per_minute, now_ms));
        match own.post(shared, now_ms) {
            Admit::Run => Metered::Run,
            Admit::Wait => Metered::Wait,
            Admit::Refuse => Metered::Refused {
                pause: own.paused(),
            },
        }
    }

    /// Starts the bucket of automation `id` afresh.
    pub fn forget_meter(&self, id: i64) {
        let mut meters = self.meters.lock().unwrap_or_else(|e| e.into_inner());
        meters.automations.remove(&id);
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
