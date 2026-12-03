use std::sync::Arc;

use rchat_automation::model::Automation;
use rchat_automation::validate;
use serde_json::{Value, json};
use sqlx::Row;

use super::exec::{self, RunOutcome};
use super::produce::{self, Event, Produced, Spot};
use super::queue::{self, Cause, Claimable, Kind, NewJob};
use crate::api::Settings;
use crate::api::access::perms::Perm;
use crate::api::test_util::{TempDb, add_member, each_db};
use crate::clock::Clock;
use crate::db::{Db, db_now};
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

async fn exec(db: &Db, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(db)
        .await
        .expect(sql);
}

async fn int(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .expect(sql)
        .try_get(0)
        .expect("value")
}

async fn text(db: &Db, sql: &str) -> Option<String> {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .expect(sql)
        .try_get(0)
        .expect("value")
}

async fn now(db: &Db) -> i64 {
    db_now(&mut db.acquire().await.expect("conn"))
        .await
        .expect("db time")
}

struct World {
    state: AppState,
    temp: TempDb,
    general: i64,
    mods: i64,
}

impl World {
    fn db(&self) -> &Db {
        &self.state.db
    }

    async fn done(self) {
        self.temp.done(self.state).await;
    }
}

/// Club, made by alice (an admin). bob holds the mods role (Kick, Manage messages and Manage
/// automations); carol is a plain member.
async fn world(state: AppState, temp: TempDb) -> World {
    let db = &state.db;
    exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)").await;
    for name in ["alice", "bob", "carol"] {
        crate::db::NewUser::plain(name).add(db).await;
    }
    add_member(db, "club", "alice", 1, 0, 1).await;
    add_member(db, "club", "bob", 0, 0, 1).await;
    add_member(db, "club", "carol", 0, 0, 1).await;
    let general = int(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 1) RETURNING id").await;
    let bits = Perm::Kick as i64 | Perm::DeleteMessages as i64 | Perm::ManageAutomations as i64;
    let mods = int(db, &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#ffffff', {bits}, 5) RETURNING id")).await;
    exec(
        db,
        &format!("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', {mods})"),
    )
    .await;
    World {
        state,
        temp,
        general,
        mods,
    }
}

async fn worlds(tag: &str) -> Vec<World> {
    let mut out = Vec::new();
    for (state, temp) in each_db(tag).await {
        out.push(world(state, temp).await);
    }
    out
}

/// Saves an automation of club as `owner`, as the API would, and drops what the cache kept.
async fn save(w: &World, owner: Option<&str>, body: Value) -> i64 {
    let a: Automation = serde_json::from_value(body.clone()).expect("automation");
    let c = validate::validate(&a, &w.state.limits.automation_caps()).expect("valid");
    let id = sqlx::query("INSERT INTO automations(server, name, enabled, body, events, guard, owner, created_at, updated_at) VALUES('club', $1, 1, $2, $3, $4, $5, 1, 1) RETURNING id")
        .bind(&a.name)
        .bind(body.to_string())
        .bind(i64::from(c.event))
        .bind(i64::from(c.guard))
        .bind(owner)
        .fetch_one(w.db())
        .await
        .expect("automation")
        .try_get(0)
        .expect("id");
    exec(
        w.db(),
        "UPDATE servers SET automations_version = automations_version + 1 WHERE name = 'club'",
    )
    .await;
    w.state.automations.cache.forget("club");
    id
}

fn bouncer(name: &str) -> Value {
    json!({
        "name": name,
        "trigger": {"type": "member_joined"},
        "actions": [{"aid": "k", "type": "kick"}]
    })
}

fn greeter(w: &World, name: &str) -> Value {
    json!({
        "name": name,
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": [{"aid": "hi", "type": "send_message", "channel": {"channel": w.general}, "text": "Hi"}]
    })
}

fn locked(mut v: Value) -> Value {
    v["options"] = json!({"locked": true});
    v
}

async fn fire(w: &World, ev: &Event) -> Produced {
    let mut tx = w.db().begin().await.expect("tx");
    let out = produce::event(&mut tx, &w.state, "club", ev, &Cause::none())
        .await
        .expect("produce");
    tx.commit().await.expect("commit");
    out
}

fn joined(who: &str) -> Event {
    Event::new("member_joined", who).about(who)
}

async fn switch(w: &World, key: &str, on: bool) {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(if on { "1" } else { "0" })
        .execute(w.db())
        .await
        .expect("switch");
    Settings::forget(w.db());
}

async fn queue_job(w: &World, kind: Kind, automation: Option<i64>, due_at: i64) -> i64 {
    let mut conn = w.db().acquire().await.expect("conn");
    let made = queue::insert(
        &mut conn,
        &NewJob {
            server: Some("club"),
            username: Some("carol"),
            automation,
            kind,
            payload: &json!({"key": format!("{}:{due_at}", kind.name())}),
            cause: &Cause::none(),
            due_at,
            dedupe: None,
        },
        due_at,
    )
    .await
    .expect("insert");
    assert!(made);
    drop(conn);
    int(w.db(), "SELECT MAX(id) FROM automation_jobs").await
}

async fn runs(w: &World, id: i64) -> Vec<(String, Value)> {
    sqlx::query("SELECT outcome, detail FROM automation_runs WHERE automation_id = $1 ORDER BY id")
        .bind(id)
        .fetch_all(w.db())
        .await
        .expect("runs")
        .iter()
        .map(|r| {
            let detail: String = r.try_get(1).expect("detail");
            (
                r.try_get(0).expect("outcome"),
                serde_json::from_str(&detail).expect("json"),
            )
        })
        .collect()
}

async fn status(w: &World, id: i64) -> (String, Option<String>) {
    let r = sqlx::query("SELECT status, status_detail FROM automations WHERE id = $1")
        .bind(id)
        .fetch_one(w.db())
        .await
        .expect("status");
    (r.try_get(0).expect("status"), r.try_get(1).expect("detail"))
}

#[tokio::test]
async fn two_copies_with_different_clocks_claim_a_job_once_by_the_database_time() {
    for w in worlds("auto_claim").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let due = now(w.db()).await;
        queue_job(&w, Kind::Event, Some(id), due).await;
        let behind = w.state.clone().with_clock(Clock::fixed(1_000));
        let ahead = w.state.clone().with_clock(Clock::fixed(4_000_000_000));
        let settings = Settings::cached(w.db()).await;
        let first = queue::claim(&ahead.db, &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        let second = queue::claim(&behind.db, &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        assert_eq!((first.jobs.len(), second.jobs.len()), (1, 0));
        let until = int(w.db(), "SELECT claimed_until FROM automation_jobs").await;
        assert!(
            until >= first.now + queue::LEASE && until <= first.now + queue::LEASE + 60,
            "the lease runs on the database's clock: {until} at {}",
            first.now
        );
        let late = queue::claim(&w.state.db, &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        assert!(late.jobs.is_empty(), "a held job is not claimed again");
        assert!(
            !queue::finish(w.db(), &late.token, &first.jobs[0])
                .await
                .expect("finish"),
            "another token deletes nothing"
        );
        assert!(
            queue::finish(w.db(), &first.token, &first.jobs[0])
                .await
                .expect("finish")
        );
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await, 0);
        w.done().await;
    }
}

#[tokio::test]
async fn a_run_cut_off_between_its_effect_and_its_finish_makes_the_effect_once() {
    for w in worlds("auto_effect").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        queue_job(&w, Kind::Event, Some(id), now(w.db()).await).await;
        let settings = Settings::cached(w.db()).await;
        let key = queue::effect_key(id, "member_joined:carol", "k");
        assert_eq!(key, format!("{id}:member_joined:carol:k"));
        let mut made = 0;
        for round in 0..2 {
            let claim = queue::claim(w.db(), &Claimable::of(&settings), 10)
                .await
                .expect("claim");
            assert_eq!(claim.jobs.len(), 1, "{round}: the job is there to claim");
            let mut tx = w.db().begin().await.expect("tx");
            if queue::effect(&mut tx, &key, claim.now)
                .await
                .expect("effect")
                .is_some()
            {
                exec_on(&mut tx, "UPDATE automations SET runs = runs + 1").await;
                made += 1;
            }
            tx.commit().await.expect("commit");
            if round == 0 {
                exec(w.db(), "UPDATE automation_jobs SET claimed_until = 0").await;
            } else {
                assert!(
                    queue::finish(w.db(), &claim.token, &claim.jobs[0])
                        .await
                        .expect("finish")
                );
            }
        }
        assert_eq!(made, 1);
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT runs FROM automations WHERE id = {id}")
            )
            .await,
            1
        );
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_effects").await,
            1
        );
        w.done().await;
    }
}

async fn exec_on(conn: &mut sqlx::AnyConnection, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(conn)
        .await
        .expect(sql);
}

#[tokio::test]
async fn a_finished_event_leaves_a_tombstone_that_stops_its_replay_for_a_day() {
    for w in worlds("auto_tombstone").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        assert_eq!(fire(&w, &joined("carol")).await.queued, vec![id]);
        assert_eq!(
            fire(&w, &joined("carol")).await.queued,
            Vec::<i64>::new(),
            "the job is still queued"
        );
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        let until = int(w.db(), "SELECT until FROM automation_dedupe").await;
        assert!(until >= now(w.db()).await + queue::TOMBSTONE - 60);
        assert_eq!(
            text(w.db(), "SELECT key FROM automation_dedupe").await,
            Some(format!("{id}:member_joined:carol"))
        );
        assert_eq!(
            fire(&w, &joined("carol")).await.queued,
            Vec::<i64>::new(),
            "a replay within a day queues nothing"
        );
        assert_eq!(fire(&w, &joined("dave")).await.queued, vec![id]);
        exec(w.db(), "UPDATE automation_dedupe SET until = 0").await;
        assert_eq!(fire(&w, &joined("carol")).await.queued, vec![id]);
        w.done().await;
    }
}

#[tokio::test]
async fn undo_and_finish_jobs_never_expire_outlive_their_automation_and_run_while_automations_are_off()
 {
    for w in worlds("auto_undo").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let long_ago = now(w.db()).await - 3 * 86_400;
        let undo = queue_job(&w, Kind::Undo, Some(id), long_ago).await;
        let finish = queue_job(&w, Kind::Finish, Some(id), long_ago).await;
        let personal = queue_job(&w, Kind::Personal, None, long_ago).await;
        let event = queue_job(&w, Kind::Event, Some(id), long_ago).await;
        exec(w.db(), &format!("DELETE FROM automations WHERE id = {id}")).await;
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_jobs WHERE automation_id IS NULL"
            )
            .await,
            4,
            "deleting the automation keeps its jobs"
        );
        switch(&w, "automations", false).await;
        let t = now(w.db()).await;
        crate::db::sweep_stale_at(w.db(), &w.state.limits, t)
            .await
            .expect("sweep");
        let left = |id: i64| format!("SELECT COUNT(*) FROM automation_jobs WHERE id = {id}");
        for kept in [undo, finish, personal] {
            assert_eq!(int(w.db(), &left(kept)).await, 1, "{kept} never expires");
        }
        assert_eq!(
            int(w.db(), &left(event)).await,
            0,
            "the event job is dropped"
        );
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 3);
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await,
            0,
            "they ran with automations off"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn event_jobs_wait_while_automations_are_off_and_drop_a_day_past_due_with_a_run() {
    for w in worlds("auto_expire").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let other = save(&w, Some("bob"), bouncer("Second")).await;
        switch(&w, "automations", false).await;
        let t = now(w.db()).await;
        let waits = queue_job(&w, Kind::Event, Some(id), t).await;
        let schedule = queue_job(&w, Kind::Schedule, Some(id), t).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0);
        exec(
            w.db(),
            &format!(
                "UPDATE automation_jobs SET due_at = {} WHERE id IN ({waits}, {schedule})",
                t - queue::EXPIRES - 10
            ),
        )
        .await;
        crate::db::sweep_stale_at(w.db(), &w.state.limits, t)
            .await
            .expect("sweep");
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await, 0);
        let had = runs(&w, id).await;
        assert_eq!(had.len(), 2);
        for (outcome, detail) in &had {
            assert_eq!(outcome, "expired");
            assert_eq!(detail["why"], "expired");
        }
        switch(&w, "automations", true).await;
        queue_job(&w, Kind::Event, Some(other), t - queue::EXPIRES - 10).await;
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 1);
        assert_eq!(
            runs(&w, other).await[0].0,
            "expired",
            "a worker drops it too"
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT runs FROM automations WHERE id = {other}")
            )
            .await,
            0
        );
        w.done().await;
    }
}

#[tokio::test]
async fn an_owner_who_lacks_a_need_is_held_or_is_gone_pauses_the_automation_and_a_check_resumes_it()
{
    for w in worlds("auto_owner").await {
        let mut events = w.state.hub.subscribe();
        let kick = save(&w, Some("bob"), bouncer("Bouncer")).await;
        exec(
            w.db(),
            &format!(
                "DELETE FROM user_roles WHERE username = 'bob' AND role_id = {}",
                w.mods
            ),
        )
        .await;
        let before = int(
            w.db(),
            "SELECT automations_version FROM servers WHERE name = 'club'",
        )
        .await;
        fire(&w, &joined("carol")).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, kick).await,
            ("paused_owner".into(), Some("bob doesn't have Kick".into()))
        );
        let after = int(
            w.db(),
            "SELECT automations_version FROM servers WHERE name = 'club'",
        )
        .await;
        assert_eq!(after, before + 1);
        let mut told = None;
        while let Ok(ev) = events.try_recv() {
            if let WsEvent::AutomationsChanged { server, version } = ev {
                told = Some((server, version));
            }
        }
        assert_eq!(told, Some(("club".to_string(), after)));
        let (outcome, detail) = runs(&w, kick).await.remove(0);
        assert_eq!(outcome, "paused");
        assert_eq!(detail["paused"], "bob doesn't have Kick");
        assert_eq!(
            fire(&w, &joined("dave")).await.queued,
            Vec::<i64>::new(),
            "a paused automation takes no jobs"
        );

        exec(
            w.db(),
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', {})",
                w.mods
            ),
        )
        .await;
        let mut tx = w.db().begin().await.expect("tx");
        assert_eq!(
            exec::queue_owner_checks(&mut tx, "club", "bob")
                .await
                .expect("checks"),
            1
        );
        tx.commit().await.expect("commit");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(status(&w, kick).await, ("ok".into(), None), "resumed");

        exec(w.db(), "UPDATE members SET gate = 2 WHERE username = 'bob'").await;
        fire(&w, &joined("erin")).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, kick).await,
            (
                "paused_owner".into(),
                Some("bob is held in the waiting room".into())
            )
        );
        exec(w.db(), "UPDATE members SET gate = 1 WHERE username = 'bob'").await;
        let mut tx = w.db().begin().await.expect("tx");
        exec::queue_owner_checks(&mut tx, "club", "bob")
            .await
            .expect("checks");
        tx.commit().await.expect("commit");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, kick).await,
            ("ok".into(), None),
            "an owner who waits for the first time keeps their rights"
        );

        exec(
            w.db(),
            &format!(
                "DELETE FROM user_roles WHERE username = 'bob' AND role_id = {}",
                w.mods
            ),
        )
        .await;
        let mut tx = w.db().begin().await.expect("tx");
        exec::queue_owner_checks(&mut tx, "club", "bob")
            .await
            .expect("checks");
        tx.commit().await.expect("commit");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, kick).await,
            ("paused_owner".into(), Some("bob doesn't have Kick".into())),
            "a check pauses it too"
        );

        let orphan = save(&w, None, bouncer("Orphan")).await;
        fire(&w, &joined("frank")).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, orphan).await,
            ("paused_owner".into(), Some(exec::OWNER_GONE.into()))
        );
        let left = save(&w, Some("carol"), json!({
            "name": "Left",
            "trigger": {"type": "member_joined"},
            "actions": [{"aid": "hi", "type": "send_message", "channel": {"channel": w.general}, "text": "Hi"}]
        }))
        .await;
        exec(w.db(), "DELETE FROM members WHERE username = 'carol'").await;
        fire(&w, &joined("gina")).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            status(&w, left).await,
            ("paused_owner".into(), Some(exec::OWNER_GONE.into())),
            "an owner who left is gone"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn pause_all_keeps_locked_automations_running() {
    for w in worlds("auto_pause_all").await {
        let open = save(&w, Some("bob"), bouncer("Open")).await;
        let kept = save(&w, Some("bob"), locked(bouncer("Kept"))).await;
        exec(
            w.db(),
            "UPDATE servers SET automations_paused = 1, automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");
        assert_eq!(fire(&w, &joined("carol")).await.queued, vec![kept]);
        let t = now(w.db()).await;
        queue_job(&w, Kind::Event, Some(open), t).await;
        queue::run_due(&w.state).await.expect("run");
        let (outcome, detail) = runs(&w, open).await.remove(0);
        assert_eq!(
            (outcome.as_str(), &detail["why"]),
            ("skipped", &json!("paused_all"))
        );
        let (outcome, detail) = runs(&w, kept).await.remove(0);
        assert_eq!(outcome, "skipped", "it ran; kicks aren't built");
        assert_eq!(detail["skipped"], json!([{"aid": "k", "why": "not_built"}]));
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT runs FROM automations WHERE id = {kept}")
            )
            .await,
            1
        );
        assert!(
            text(
                w.db(),
                &format!("SELECT CAST(last_run_at AS TEXT) FROM automations WHERE id = {kept}")
            )
            .await
            .is_some()
        );
        w.done().await;
    }
}

#[tokio::test]
async fn one_event_queues_at_most_its_cap_and_a_full_server_drops_event_jobs_only() {
    for w in worlds("auto_caps").await {
        let limits = Limits {
            automation_jobs_per_event: 2,
            automation_jobs_per_server: 3,
            ..Limits::default()
        };
        let w = World {
            state: w.state.with_limits(Arc::new(limits)),
            ..w
        };
        let ids = [
            save(&w, Some("bob"), greeter(&w, "One")).await,
            save(&w, Some("bob"), greeter(&w, "Two")).await,
            save(&w, Some("bob"), greeter(&w, "Three")).await,
        ];
        let other = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'other', 'text', 1) RETURNING id").await;
        let sent = |id: i64, channel: i64| {
            Event::new("message_sent", id.to_string()).at(Spot {
                channel,
                category: None,
            })
        };
        assert_eq!(
            fire(&w, &sent(1, other)).await,
            Produced::default(),
            "out of every scope"
        );
        let first = fire(&w, &sent(2, w.general)).await;
        assert_eq!(first.queued, ids[..2].to_vec());
        assert_eq!(first.capped, vec![ids[2]]);
        let (outcome, detail) = runs(&w, ids[2]).await.remove(0);
        assert_eq!(
            (outcome.as_str(), &detail["why"]),
            ("skipped", &json!("event_cap"))
        );
        assert_eq!(detail["event"], "message_sent:2");
        let second = fire(&w, &sent(3, w.general)).await;
        assert_eq!(second.queued, vec![ids[0]]);
        assert_eq!(second.dropped, vec![ids[1]]);
        assert_eq!(runs(&w, ids[1]).await[0].1["why"], "queue_full");
        let t = now(w.db()).await;
        queue_job(&w, Kind::Undo, Some(ids[0]), t).await;
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await,
            4,
            "an undo job is never refused"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn chains_never_come_back_to_an_automation_and_stop_at_three() {
    for w in worlds("auto_chain").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let produce_with = |cause: Cause| {
            let w = &w;
            async move {
                let mut tx = w.db().begin().await.expect("tx");
                let out = produce::event(&mut tx, &w.state, "club", &joined("carol"), &cause)
                    .await
                    .expect("produce");
                tx.commit().await.expect("commit");
                out.queued
            }
        };
        assert_eq!(produce_with(Cause::of(vec![id])).await, Vec::<i64>::new());
        assert_eq!(
            produce_with(Cause::of(vec![90, 91, 92])).await,
            Vec::<i64>::new()
        );
        assert_eq!(produce_with(Cause::of(vec![90, 91])).await, vec![id]);
        assert!(Cause::of(vec![1, 2, 3]).sound());
        assert!(!Cause::of(vec![1, 2, 1]).sound());
        assert!(!Cause::of(vec![1, 2, 3, 4]).sound());
        assert_eq!(Cause::of(vec![1]).then(2), Cause::of(vec![1, 2]));
        w.done().await;
    }
}

#[tokio::test]
async fn jobs_of_one_automation_on_one_member_run_in_order() {
    for w in worlds("auto_order").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let other = save(&w, Some("bob"), bouncer("Other")).await;
        let t = now(w.db()).await;
        let delayed = queue_job(&w, Kind::Event, Some(id), t + 86_400).await;
        let first = queue_job(&w, Kind::Event, Some(id), t).await;
        queue_job(&w, Kind::Event, Some(id), t).await;
        let parallel = queue_job(&w, Kind::Event, Some(other), t).await;
        let settings = Settings::cached(w.db()).await;
        let claim = queue::claim(w.db(), &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        let mut got: Vec<i64> = claim.jobs.iter().map(|j| j.id).collect();
        got.sort_unstable();
        assert_eq!(got, vec![first, parallel]);
        let job = claim.jobs.iter().find(|j| j.id == first).expect("first");
        assert_eq!(
            queue::retry(w.db(), &claim.token, job)
                .await
                .expect("retry"),
            queue::Retried::Later(job_due(&w, first).await)
        );
        assert!(job_due(&w, first).await >= claim.now + queue::BACKOFF[0]);
        let again = queue::claim(w.db(), &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        assert!(again.jobs.is_empty(), "the second waits for the first");
        assert!(
            job_due(&w, delayed).await > t,
            "a job due later holds back none due sooner"
        );
        w.done().await;
    }
}

async fn job_due(w: &World, id: i64) -> i64 {
    int(
        w.db(),
        &format!("SELECT due_at FROM automation_jobs WHERE id = {id}"),
    )
    .await
}

#[tokio::test]
async fn a_job_that_keeps_failing_backs_off_then_records_a_failed_run() {
    for w in worlds("auto_backoff").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let job = queue_job(&w, Kind::Event, Some(id), now(w.db()).await).await;
        let settings = Settings::cached(w.db()).await;
        for (attempt, wait) in queue::BACKOFF.into_iter().enumerate() {
            exec(
                w.db(),
                &format!("UPDATE automation_jobs SET due_at = 0 WHERE id = {job}"),
            )
            .await;
            let claim = queue::claim(w.db(), &Claimable::of(&settings), 10)
                .await
                .expect("claim");
            assert_eq!(claim.jobs[0].attempts, attempt as i64);
            let moved = queue::retry(w.db(), &claim.token, &claim.jobs[0])
                .await
                .expect("retry");
            assert!(matches!(moved, queue::Retried::Later(due) if due >= claim.now + wait));
        }
        exec(
            w.db(),
            &format!("UPDATE automation_jobs SET due_at = 0 WHERE id = {job}"),
        )
        .await;
        let claim = queue::claim(w.db(), &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        assert_eq!(
            queue::retry(w.db(), &claim.token, &claim.jobs[0])
                .await
                .expect("retry"),
            queue::Retried::GaveUp
        );
        exec::failed(&w.state, &claim.jobs[0], "The database went away")
            .await
            .expect("failed");
        assert!(
            queue::finish(w.db(), &claim.token, &claim.jobs[0])
                .await
                .expect("finish")
        );
        let (outcome, detail) = runs(&w, id).await.remove(0);
        assert_eq!(outcome, "failed");
        assert_eq!(detail["errors"], json!(["The database went away"]));
        w.done().await;
    }
}

#[tokio::test]
async fn a_body_the_rules_refuse_now_marks_the_automation_invalid() {
    for w in worlds("auto_invalid").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        exec(
            w.db(),
            &format!("UPDATE automations SET body = '{{\"name\": \"Bouncer\"}}' WHERE id = {id}"),
        )
        .await;
        w.state.automations.cache.forget("club");
        let t = now(w.db()).await;
        queue_job(&w, Kind::Event, Some(id), t).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(status(&w, id).await.0, "invalid");
        assert_eq!(runs(&w, id).await[0].1["why"], "invalid");
        w.done().await;
    }
}

#[tokio::test]
async fn a_switch_turned_off_after_the_claim_lets_the_job_wait() {
    for w in worlds("auto_wait").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        queue_job(&w, Kind::Event, Some(id), now(w.db()).await).await;
        let settings = Settings::cached(w.db()).await;
        let claim = queue::claim(w.db(), &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        switch(&w, "automations", false).await;
        assert_eq!(
            exec::run(&w.state, &claim.jobs[0], claim.now).await,
            RunOutcome::Wait
        );
        queue::settle(&w.state, &claim.token, &claim.jobs[0], claim.now)
            .await
            .expect("settle");
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_jobs WHERE claimed_by IS NULL AND claimed_until = 0 AND attempts = 0").await,
            1
        );
        w.done().await;
    }
}

#[tokio::test]
async fn the_event_mask_follows_the_saved_automations() {
    for w in worlds("auto_mask").await {
        let cache = &w.state.automations.cache;
        assert!(!cache.wants("club", "member_joined"));
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        cache.load_masks(w.db()).await.expect("masks");
        assert!(cache.wants("club", "member_joined"));
        assert!(!cache.wants("club", "message_sent"));
        assert!(!cache.wants("club", "no_such_trigger"));
        assert!(!cache.wants("other", "member_joined"));
        exec(
            w.db(),
            &format!("UPDATE automations SET enabled = 0 WHERE id = {id}"),
        )
        .await;
        cache.reload_mask(w.db(), "club").await.expect("mask");
        assert!(!cache.wants("club", "member_joined"));
        save(&w, Some("bob"), greeter(&w, "Greeter")).await;
        fire(&w, &joined("carol")).await;
        assert!(
            cache.wants("club", "message_sent"),
            "reading the rules sets the mask"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn the_sweep_keeps_a_week_of_effects_and_runs_and_a_hundred_runs_each() {
    for w in worlds("auto_sweep").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let other = save(&w, Some("bob"), bouncer("Other")).await;
        let t = now(w.db()).await;
        let week = queue::EFFECTS_KEEP;
        for (key, until) in [("old", t - 1), ("live", t + 100)] {
            sqlx::query("INSERT INTO automation_dedupe(key, until) VALUES($1, $2)")
                .bind(key)
                .bind(until)
                .execute(w.db())
                .await
                .expect("dedupe");
        }
        for (key, at) in [("old", t - week - 1), ("live", t - week + 100)] {
            sqlx::query("INSERT INTO automation_effects(key, at) VALUES($1, $2)")
                .bind(key)
                .bind(at)
                .execute(w.db())
                .await
                .expect("effect");
        }
        for i in 0..105 {
            exec(
                w.db(),
                &format!("INSERT INTO automation_runs(automation_id, at, outcome) VALUES({id}, {}, 'ok')", t - 104 + i),
            )
            .await;
        }
        let keep = w.state.limits.automation_runs_keep_days * 86_400;
        exec(
            w.db(),
            &format!(
                "INSERT INTO automation_runs(automation_id, at, outcome) VALUES({other}, {}, 'ok')",
                t - keep - 1
            ),
        )
        .await;
        exec(
            w.db(),
            &format!(
                "INSERT INTO automation_runs(automation_id, at, outcome) VALUES({other}, {t}, 'ok')"
            ),
        )
        .await;
        let swept = crate::db::sweep_stale_at(w.db(), &w.state.limits, t)
            .await
            .expect("sweep");
        assert_eq!(swept.automations, 1 + 1 + 1 + 5);
        assert_eq!(
            text(w.db(), "SELECT key FROM automation_dedupe").await,
            Some("live".into())
        );
        assert_eq!(
            text(w.db(), "SELECT key FROM automation_effects").await,
            Some("live".into())
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM automation_runs WHERE automation_id = {id}")
            )
            .await,
            queue::RUNS_KEPT
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT MIN(at) FROM automation_runs WHERE automation_id = {id}")
            )
            .await,
            t - 99,
            "the newest are kept"
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM automation_runs WHERE automation_id = {other}")
            )
            .await,
            1
        );
        w.done().await;
    }
}

#[tokio::test]
async fn deleting_an_account_drops_its_jobs() {
    for w in worlds("auto_account").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        fire(&w, &joined("carol")).await;
        fire(&w, &joined("dave")).await;
        let _ = crate::api::admin::delete_user(
            axum::extract::State(w.state.clone()),
            crate::api::Authed(crate::api::test_util::mem_user("root", true)),
            axum::extract::Path("carol".to_string()),
        )
        .await
        .expect("deleted");
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_jobs WHERE username = 'carol'"
            )
            .await,
            0
        );
        assert_eq!(
            int(w.db(), &format!("SELECT COUNT(*) FROM automation_jobs WHERE username = 'dave' AND automation_id = {id}")).await,
            1
        );
        w.done().await;
    }
}
