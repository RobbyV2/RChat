//! The automation engine of hosted servers: the compiled automations of each server, the jobs
//! that events and timers queue, and the workers that run them.

pub mod cache;
pub(crate) mod cards;
pub mod chain;
pub mod commands;
pub mod exec;
pub mod facts;
pub mod guard;
pub mod marks;
pub mod members;
pub mod memory;
pub mod press;
pub mod produce;
pub mod queue;
pub mod sched;
pub mod windows;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rchat_automation::budget::{self, Admit, Bucket, Meter};
use rchat_automation::detect::Memory;
use rchat_automation::eval;
use rchat_automation::model::Trigger;
use rchat_automation::timing::{self, Reference, Timed};
use rchat_automation::validate::GuardSet;
use std::collections::HashMap;
use std::sync::LazyLock;

use tokio::sync::{Notify, Semaphore, broadcast};
use tokio::task::JoinHandle;

use crate::state::AppState;
use crate::ws::WsEvent;

pub use cache::Cache;

/// Refresh the management view for managers and the filtered palette for all members.
pub(crate) fn changed(state: &AppState, server: &str, version: i64) {
    state.automations.cache.forget(server);
    state.hub.broadcast(WsEvent::AutomationsChanged {
        server: server.to_string(),
        version,
    });
    state.hub.broadcast(WsEvent::CommandsChanged {
        server: server.to_string(),
        version,
    });
}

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
        reply_preference: None,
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
    /// What times guard sets instead of the real clock, in tests.
    timer: Mutex<Option<Timer>>,
    /// The servers whose guard set this copy timed again after the shared rules changed, by the
    /// version of their automations then.
    retimed: Mutex<HashMap<String, i64>>,
    /// The recent presses of this copy.
    presses: Mutex<press::Presses>,
    /// The recent command runs of this copy.
    command_runs: Mutex<commands::Runs>,
}

/// Times a guard set against a budget in microseconds.
pub type Timer = fn(&GuardSet, f64) -> Timed;

static REFERENCE: LazyLock<Reference> = LazyLock::new(Reference::build);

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

    pub fn presses(&self) -> MutexGuard<'_, press::Presses> {
        self.presses.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn command_runs(&self) -> MutexGuard<'_, commands::Runs> {
        self.command_runs.lock().unwrap_or_else(|e| e.into_inner())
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

    /// Card posts wait for the server bucket without touching an automation's own meter.
    fn take_card(&self, server: &str, per_minute: u32, now_ms: i64) -> bool {
        let mut meters = self.meters.lock().unwrap_or_else(|e| e.into_inner());
        meters
            .servers
            .entry(server.to_owned())
            .or_insert_with(|| Bucket::new(per_minute, now_ms))
            .take(now_ms)
    }

    /// Starts the bucket of automation `id` afresh.
    pub fn forget_meter(&self, id: i64) {
        let mut meters = self.meters.lock().unwrap_or_else(|e| e.into_inner());
        meters.automations.remove(&id);
    }

    /// Times `set` on the shared corpus against `budget` microseconds, calibrated by the
    /// reference workload timed at the same moment.
    pub fn time(&self, set: &GuardSet, budget: f64) -> Timed {
        let timer = *self.timer.lock().unwrap_or_else(|e| e.into_inner());
        match timer {
            Some(timer) => timer(set, budget),
            None => timing::time_set(set, &REFERENCE, budget),
        }
    }

    /// Times guard sets with `timer` instead of the real clock.
    #[cfg(test)]
    pub fn set_timer(&self, timer: Timer) {
        *self.timer.lock().unwrap_or_else(|e| e.into_inner()) = Some(timer);
    }

    /// Whether this copy still has to time `server`'s guard set again at `version`: true once.
    pub fn retime(&self, server: &str, version: i64) -> bool {
        let mut done = self.retimed.lock().unwrap_or_else(|e| e.into_inner());
        done.insert(server.to_string(), version) != Some(version)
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

/// Reads which servers have automations and queues the slots their schedules lack.
async fn catch_up(state: &AppState) {
    if let Err(e) = state.automations.cache.load_masks(&state.db).await {
        tracing::warn!("reading which servers have automations failed: {e}");
    }
    if let Err(e) = sched::keep_all(state).await {
        tracing::warn!("queueing schedule slots failed: {e}");
    }
}

/// Starts the workers, the cache's follower of `automations_changed`, which also keeps the
/// schedule slots of a changed server in line, and the keeper of the slots of every server.
pub fn spawn(state: &AppState) -> Vec<JoinHandle<()>> {
    let follower = state.clone();
    let mut events = state.hub.subscribe();
    let follow = tokio::spawn(async move {
        catch_up(&follower).await;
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
                    if let Err(e) = sched::keep(&follower, &server).await {
                        tracing::warn!("queueing the schedule slots of a server failed: {e}");
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    follower.automations.cache.forget_all();
                    catch_up(&follower).await;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    let keeper = state.clone();
    let keep = tokio::spawn(async move {
        loop {
            tokio::time::sleep(sched::KEEP_EVERY).await;
            if let Err(e) = sched::keep_all(&keeper).await {
                tracing::warn!("queueing schedule slots failed: {e}");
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
    vec![follow, work, keep]
}

/// Saves automation `body` of `server` owned by `owner` as the API would, switched on, and drops
/// what the cache kept of the server.
#[cfg(test)]
pub(crate) async fn saved(
    state: &AppState,
    server: &str,
    owner: &str,
    body: serde_json::Value,
) -> i64 {
    use sqlx::Row;
    let a: rchat_automation::model::Automation =
        serde_json::from_value(body.clone()).expect("automation");
    let c =
        rchat_automation::validate::validate(&a, &state.limits.automation_caps()).expect("valid");
    let id = sqlx::query("INSERT INTO automations(server, name, enabled, body, events, guard, owner, created_at, updated_at) VALUES($1, $2, 1, $3, $4, $5, $6, 1, 1) RETURNING id")
        .bind(server)
        .bind(&a.name)
        .bind(body.to_string())
        .bind(i64::from(c.event))
        .bind(i64::from(c.guard))
        .bind(owner)
        .fetch_one(&state.db)
        .await
        .expect("automation")
        .try_get(0)
        .expect("id");
    sqlx::query("UPDATE servers SET automations_version = automations_version + 1, guards_timed_with = $2 WHERE name = $1")
        .bind(server)
        .bind(rchat_automation::timing::VERSION)
        .execute(&state.db)
        .await
        .expect("version");
    state.automations.cache.forget(server);
    state
        .automations
        .cache
        .reload_mask(&state.db, server)
        .await
        .expect("mask");
    id
}

/// A guard of every channel that blocks messages naming one of `words` with `message`, and
/// runs `more` besides.
#[cfg(test)]
pub(crate) fn words_guard(
    words: &[&str],
    message: &str,
    more: serde_json::Value,
) -> serde_json::Value {
    let mut actions = vec![serde_json::json!({"aid": "b", "type": "block", "message": message})];
    actions.extend(more.as_array().cloned().unwrap_or_default());
    serde_json::json!({
        "name": "Words",
        "trigger": {"type": "message_sent", "channels": "all", "guard": true, "edits": true},
        "conditions": [{"type": "keywords", "list": words}],
        "actions": actions,
    })
}
