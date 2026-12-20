//! Schedule slots: each scheduled automation that runs keeps one queued `schedule` job, due at
//! its next slot. A slot's job queues the next one when it is done.

use crate::api::SettingsExt as _;
use std::collections::HashSet;
use std::time::Duration;

use rchat_automation::model::Trigger;
use rchat_automation::schedule::{self, CATCH_UP_SECS, Schedule};
use rchat_settings::features::Automations;
use serde_json::json;
use sqlx::AnyConnection;

use super::cache::{Entry, Rules};
use super::queue::{self, Cause, Job, Kind, NewJob};
use crate::api::Settings;
use crate::api::access::switches::On;
use crate::db::db_now;
use crate::state::AppState;

/// How often every copy looks for schedules that have no slot queued: after the site switched
/// automations back on, a slot was dropped past due, or a change never reached this copy.
pub const KEEP_EVERY: Duration = Duration::from_secs(300);

/// The slot a job runs: the job of the slot itself, not of a delayed action of its run.
pub fn slot_of(job: &Job) -> Option<i64> {
    match (job.kind, job.payload.get("from")) {
        (Kind::Schedule, None) => job.payload.get("slot")?.as_i64(),
        _ => None,
    }
}

/// The time a `schedule` job's run reads as its event's: its slot, also for a delayed action.
pub fn at_of(job: &Job) -> i64 {
    job.payload
        .get("slot")
        .and_then(|s| s.as_i64())
        .unwrap_or(job.due_at)
}

/// The schedule of an automation that runs now: switched on, `ok`, valid and not stopped by
/// Pause all.
fn scheduled<'a>(rules: &'a Rules, entry: &'a Entry) -> Option<(&'a Schedule, &'a str)> {
    let (automation, _) = entry.live()?;
    match (&automation.trigger, rules.paused && !entry.locked()) {
        (Trigger::Schedule { schedule }, false) => Some((schedule, automation.tz.as_str())),
        _ => None,
    }
}

/// Whether `slot` is one of the schedule's.
fn is_slot(s: &Schedule, tz: &str, slot: i64) -> bool {
    schedule::zone(tz).is_some_and(|zone| schedule::next(s, &zone, slot - 1) == Some(slot))
}

/// How a slot's job stands with its automation as it is now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    /// The automation is not scheduled now, or the slot is not one of its schedule's.
    Stale,
    /// It came due more than `CATCH_UP_SECS` ago.
    Missed,
    Due,
}

/// How `slot` of automation `id` stands at `now`.
pub fn standing(rules: &Rules, id: i64, slot: i64, now: i64) -> Slot {
    let live = rules
        .get(id)
        .and_then(|e| scheduled(rules, e))
        .is_some_and(|(s, tz)| is_slot(s, tz, slot));
    match (live, now - slot > CATCH_UP_SECS) {
        (false, _) => Slot::Stale,
        (true, true) => Slot::Missed,
        (true, false) => Slot::Due,
    }
}

/// Queues the first slot of the schedule after `after`, while the site has automations on.
/// False when there is none, or it is queued or ran already.
async fn plan(
    conn: &mut AnyConnection,
    _on: &On<'_, Automations>,
    server: &str,
    id: i64,
    (s, tz): (&Schedule, &str),
    after: i64,
    now: i64,
) -> sqlx::Result<bool> {
    let Some(slot) = schedule::zone(tz).and_then(|zone| schedule::next(s, &zone, after)) else {
        return Ok(false);
    };
    let key = format!("slot:{slot}");
    let payload = json!({ "key": key, "slot": slot });
    queue::insert(
        conn,
        &NewJob {
            server: Some(server),
            username: None,
            automation: Some(id),
            kind: Kind::Schedule,
            payload: &payload,
            cause: &Cause::none(),
            due_at: slot,
            dedupe: Some(&format!("{id}:{key}")),
        },
        now,
    )
    .await
}

/// Brings the queued slots of `server` in line with its automations as they are now: a slot of
/// a schedule that changed or stopped goes, and every schedule that runs has its next one.
pub async fn keep(state: &AppState, server: &str) -> sqlx::Result<()> {
    let settings = Settings::cached(&state.db).await;
    let Some(on) = On::<Automations>::at_site(&settings) else {
        return Ok(());
    };
    let mut tx = state.db.begin().await?;
    let now = db_now(&mut tx).await?;
    let caps = state.limits.automation_caps();
    let Some(rules) = state
        .automations
        .cache
        .rules(&mut tx, &caps, server)
        .await?
    else {
        return Ok(());
    };
    let mut queued = HashSet::new();
    for (job, held) in queue::schedule_jobs(&mut tx, server, now).await? {
        let (Some(id), Some(slot)) = (job.automation, slot_of(&job)) else {
            continue;
        };
        let stale = standing(&rules, id, slot, now) == Slot::Stale;
        if held || !stale || !queue::drop_unheld(&mut tx, &job, now).await? {
            queued.insert(id);
        }
    }
    for entry in &rules.automations {
        if let Some(schedule) = scheduled(&rules, entry).filter(|_| !queued.contains(&entry.id)) {
            plan(&mut tx, &on, server, entry.id, schedule, now, now).await?;
        }
    }
    tx.commit().await
}

/// `keep` for every server with a scheduled automation.
pub async fn keep_all(state: &AppState) -> sqlx::Result<()> {
    for server in state.automations.cache.listening("schedule") {
        keep(state, &server).await?;
    }
    Ok(())
}

/// Queues the slot after `slot`, whose job is done at `now`: the next one from now, so the slots
/// an outage passed over are not made up.
pub async fn follow(state: &AppState, job: &Job, slot: i64, now: i64) -> sqlx::Result<()> {
    let (Some(server), Some(id)) = (&job.server, job.automation) else {
        return Ok(());
    };
    let settings = Settings::cached(&state.db).await;
    let Some(on) = On::<Automations>::at_site(&settings) else {
        return Ok(());
    };
    let mut conn = state.db.acquire().await?;
    let caps = state.limits.automation_caps();
    let Some(rules) = state
        .automations
        .cache
        .rules(&mut conn, &caps, server)
        .await?
    else {
        return Ok(());
    };
    if let Some(schedule) = rules.get(id).and_then(|e| scheduled(&rules, e)) {
        plan(&mut conn, &on, server, id, schedule, now.max(slot), now).await?;
    }
    Ok(())
}
