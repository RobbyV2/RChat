use serde_json::{Value, json};

use super::*;
use crate::automations::sched;

const DAYS: [&str; 7] = ["thu", "fri", "sat", "sun", "mon", "tue", "wed"];

/// An automation that posts in general on `schedule`.
fn timed(w: &World, schedule: Value) -> Value {
    json!({
        "name": "Standup",
        "trigger": {"type": "schedule", "schedule": schedule},
        "actions": [{"aid": "s", "type": "send_message", "channel": {"channel": w.general}, "text": "Standup"}]
    })
}

fn every_ten(w: &World) -> Value {
    timed(w, json!({"kind": "every", "minutes": 10}))
}

/// The slots queued for automation `id`, oldest job first: the jobs of slots themselves, not of
/// delayed actions.
async fn slots(w: &World, id: i64) -> Vec<i64> {
    sqlx::query("SELECT payload, due_at, dedupe FROM automation_jobs WHERE automation_id = $1 AND kind = 'schedule' ORDER BY id")
        .bind(id)
        .fetch_all(w.db())
        .await
        .expect("jobs")
        .iter()
        .filter_map(|r| {
            let payload: Value =
                serde_json::from_str(&r.try_get::<String, _>(0).expect("payload")).expect("json");
            let slot = payload["slot"].as_i64()?;
            if payload.get("from").is_some() {
                return None;
            }
            assert_eq!(r.try_get::<i64, _>(1).expect("due"), slot);
            assert_eq!(
                r.try_get::<Option<String>, _>(2).expect("dedupe"),
                Some(format!("{id}:slot:{slot}"))
            );
            assert_eq!(payload["key"], format!("slot:{slot}"));
            Some(slot)
        })
        .collect()
}

/// Queues `slot` for `id` in place of the slot it has queued, as if time had passed since.
async fn requeue(w: &World, id: i64, slot: i64) {
    let payload = json!({"key": format!("slot:{slot}"), "slot": slot});
    let moved = sqlx::query("UPDATE automation_jobs SET due_at = $1, payload = $2, dedupe = $3 WHERE automation_id = $4 AND kind = 'schedule'")
        .bind(slot)
        .bind(payload.to_string())
        .bind(format!("{id}:slot:{slot}"))
        .bind(id)
        .execute(w.db())
        .await
        .expect("requeue")
        .rows_affected();
    assert_eq!(moved, 1);
}

/// Changes a column of automation `id` as a save would: the server's version moves and the
/// cache forgets it.
async fn change(w: &World, sql: &str) {
    exec(w.db(), sql).await;
    exec(
        w.db(),
        "UPDATE servers SET automations_version = automations_version + 1 WHERE name = 'club'",
    )
    .await;
    w.state.automations.cache.forget("club");
    w.state
        .automations
        .cache
        .reload_mask(w.db(), "club")
        .await
        .expect("mask");
}

async fn keep(w: &World) {
    sched::keep(&w.state, "club").await.expect("keep");
}

#[tokio::test]
async fn a_schedule_keeps_one_slot_queued_and_each_slot_queues_the_next() {
    for w in worlds("sched_chain").await {
        let id = save(&w, Some("bob"), every_ten(&w)).await;
        assert!(slots(&w, id).await.is_empty());
        let t = now(w.db()).await;
        sched::keep_all(&w.state).await.expect("keep all");
        let queued = slots(&w, id).await;
        assert_eq!(queued.len(), 1);
        let slot = queued[0];
        assert!(slot > t && slot <= t + 601 && slot % 600 == 0, "{slot}");
        keep(&w).await;
        sched::keep_all(&w.state).await.expect("keep all");
        assert_eq!(slots(&w, id).await, [slot], "kept, not queued twice");
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0, "not due");
        assert!(posts_of(&w, id).await.is_empty());

        let due = slot - 600;
        requeue(&w, id, due).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        let posts = posts_of(&w, id).await;
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].1, "Standup");
        let had = runs(&w, id).await;
        assert_eq!(had.len(), 1);
        assert_eq!(had[0].0, "ok");
        assert_eq!(had[0].1["job"], "schedule");
        assert_eq!(had[0].1["event"], format!("slot:{due}"));
        let after = slots(&w, id).await;
        assert_eq!(after.len(), 1, "the slot queued the one after it");
        assert!(after[0] >= slot && after[0] % 600 == 0);

        keep(&w).await;
        assert_eq!(slots(&w, id).await, after);
        let again = sqlx::query("INSERT INTO automation_jobs(server, automation_id, kind, payload, due_at, dedupe, created_at) SELECT 'club', $1, 'schedule', $2, $3, $4, $3 WHERE NOT EXISTS(SELECT 1 FROM automation_dedupe WHERE key = $4 AND until > $3)")
            .bind(id)
            .bind(json!({"key": format!("slot:{due}"), "slot": due}).to_string())
            .bind(due)
            .bind(format!("{id}:slot:{due}"))
            .execute(w.db())
            .await
            .expect("insert")
            .rows_affected();
        assert_eq!(again, 0, "a slot that ran is not queued again");
        w.done().await;
    }
}

#[tokio::test]
async fn after_an_outage_a_slot_more_than_an_hour_late_is_skipped_with_one_catch_up_at_most() {
    for w in worlds("sched_outage").await {
        let id = save(&w, Some("bob"), every_ten(&w)).await;
        keep(&w).await;
        let slot = slots(&w, id).await[0];

        requeue(&w, id, slot - 4800).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        assert!(posts_of(&w, id).await.is_empty(), "too late to run");
        let had = runs(&w, id).await;
        assert_eq!(had.len(), 1);
        assert_eq!(
            (had[0].0.as_str(), &had[0].1["why"]),
            ("skipped", &json!("missed"))
        );
        let next = slots(&w, id).await;
        assert_eq!(next.len(), 1);
        assert!(
            next[0] > now(w.db()).await - 1,
            "the next slot counts from now"
        );

        requeue(&w, id, slot - 3000).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        assert_eq!(posts_of(&w, id).await.len(), 1, "the one catch-up");
        let next = slots(&w, id).await;
        assert_eq!(next.len(), 1, "the slots in between are not made up");
        assert!(next[0] > now(w.db()).await - 1);
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0);
        w.done().await;
    }
}

#[tokio::test]
async fn a_changed_schedule_replaces_its_queued_slot_and_one_that_stopped_has_none() {
    for w in worlds("sched_change").await {
        let daily = |at: &str| timed(&w, json!({"kind": "daily", "every": 1, "at": at}));
        let id = save(&w, Some("bob"), daily("09:00")).await;
        let kept = save(&w, Some("bob"), locked(daily("12:00"))).await;
        keep(&w).await;
        let first = slots(&w, id).await;
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].rem_euclid(86_400), 9 * 3600);

        let body = daily("10:00").to_string();
        change(
            &w,
            &format!("UPDATE automations SET body = '{body}' WHERE id = {id}"),
        )
        .await;
        keep(&w).await;
        let second = slots(&w, id).await;
        assert_eq!(second.len(), 1, "the old slot went");
        assert_eq!(second[0].rem_euclid(86_400), 10 * 3600);

        change(
            &w,
            &format!("UPDATE automations SET enabled = 0 WHERE id = {id}"),
        )
        .await;
        keep(&w).await;
        assert!(slots(&w, id).await.is_empty(), "switched off");
        change(
            &w,
            &format!("UPDATE automations SET enabled = 1 WHERE id = {id}"),
        )
        .await;
        keep(&w).await;
        assert_eq!(slots(&w, id).await, second);

        change(
            &w,
            &format!("UPDATE automations SET status = 'paused_owner' WHERE id = {id}"),
        )
        .await;
        keep(&w).await;
        assert!(slots(&w, id).await.is_empty(), "paused");
        change(
            &w,
            &format!("UPDATE automations SET status = 'ok' WHERE id = {id}"),
        )
        .await;
        keep(&w).await;
        assert_eq!(slots(&w, id).await, second);

        change(
            &w,
            "UPDATE servers SET automations_paused = 1 WHERE name = 'club'",
        )
        .await;
        keep(&w).await;
        assert!(slots(&w, id).await.is_empty(), "Pause all");
        assert_eq!(slots(&w, kept).await.len(), 1, "a locked one keeps running");
        change(
            &w,
            "UPDATE servers SET automations_paused = 0 WHERE name = 'club'",
        )
        .await;
        keep(&w).await;
        assert_eq!(slots(&w, id).await, second);

        switch(&w, "automations", false).await;
        change(
            &w,
            &format!(
                "UPDATE automations SET body = '{}' WHERE id = {id}",
                daily("11:00")
            ),
        )
        .await;
        keep(&w).await;
        assert_eq!(
            slots(&w, id).await,
            second,
            "nothing is queued or dropped while the site has automations off"
        );
        switch(&w, "automations", true).await;
        keep(&w).await;
        let third = slots(&w, id).await;
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].rem_euclid(86_400), 11 * 3600);
        w.done().await;
    }
}

#[tokio::test]
async fn a_slot_of_a_schedule_that_changed_since_is_dropped_without_a_run() {
    for w in worlds("sched_stale").await {
        let id = save(&w, Some("bob"), every_ten(&w)).await;
        keep(&w).await;
        let slot = slots(&w, id).await[0];
        requeue(&w, id, slot - 1200 + 60).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        assert!(posts_of(&w, id).await.is_empty());
        assert!(runs(&w, id).await.is_empty(), "not a slot of the schedule");
        let next = slots(&w, id).await;
        assert_eq!(next.len(), 1, "the right slot is queued instead");
        assert_eq!(next[0] % 600, 0);
        w.done().await;
    }
}

#[tokio::test]
async fn a_slot_reads_its_conditions_at_its_own_time() {
    for w in worlds("sched_conditions").await {
        let t = now(w.db()).await;
        let slot = t.div_euclid(600) * 600;
        let day = |shift: i64| DAYS[(slot.div_euclid(86_400) + shift).rem_euclid(7) as usize];
        let on = |name: &str, day: &str| {
            let mut a = every_ten(&w);
            a["name"] = name.into();
            a["conditions"] =
                json!([{"type": "time_window", "days": [day], "from": "00:00", "to": "00:00"}]);
            a
        };
        let today = save(&w, Some("bob"), on("Today", day(0))).await;
        let tomorrow = save(&w, Some("bob"), on("Tomorrow", day(1))).await;
        keep(&w).await;
        requeue(&w, today, slot).await;
        requeue(&w, tomorrow, slot).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 2);
        assert_eq!(posts_of(&w, today).await.len(), 1);
        assert!(posts_of(&w, tomorrow).await.is_empty());
        let had = runs(&w, tomorrow).await;
        assert_eq!(
            (had[0].0.as_str(), &had[0].1["why"]),
            ("skipped", &json!("conditions"))
        );
        assert_eq!(
            slots(&w, tomorrow).await.len(),
            1,
            "a slot whose conditions aren't met still queues the next"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_delayed_action_of_a_slot_runs_later_and_queues_no_slot() {
    for w in worlds("sched_delay").await {
        let mut body = every_ten(&w);
        body["actions"] = json!([
            {"aid": "s", "type": "send_message", "channel": {"channel": w.general}, "text": "Standup"},
            {"aid": "l", "type": "send_message", "channel": {"channel": w.general}, "text": "Wrap up", "after": 60}
        ]);
        let id = save(&w, Some("bob"), body).await;
        keep(&w).await;
        let slot = slots(&w, id).await[0];
        requeue(&w, id, slot - 600).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        assert_eq!(posts_of(&w, id).await.len(), 1);
        let jobs = int(
            w.db(),
            &format!("SELECT COUNT(*) FROM automation_jobs WHERE automation_id = {id}"),
        )
        .await;
        assert_eq!(jobs, 2, "the next slot and the delayed action");
        let next = slots(&w, id).await;
        assert_eq!(next.len(), 1);
        keep(&w).await;
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM automation_jobs WHERE automation_id = {id}")
            )
            .await,
            2,
            "the delayed action is left alone"
        );
        exec(
            w.db(),
            &format!(
                "UPDATE automation_jobs SET due_at = {} WHERE automation_id = {id} AND due_at <> {}",
                now(w.db()).await - 1,
                next[0]
            ),
        )
        .await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        let posts = posts_of(&w, id).await;
        assert_eq!(
            posts.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(),
            ["Standup", "Wrap up"]
        );
        assert_eq!(slots(&w, id).await, next, "it queued no slot of its own");
        w.done().await;
    }
}
