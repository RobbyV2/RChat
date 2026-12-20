use crate::api::SettingsExt as _;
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
        &format!("UPDATE servers SET automations_version = automations_version + 1, guards_timed_with = '{}' WHERE name = 'club'", rchat_automation::timing::VERSION),
    )
    .await;
    w.state.automations.cache.forget("club");
    w.state
        .automations
        .cache
        .reload_mask(w.db(), "club")
        .await
        .expect("mask");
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
    let out = produce::event(&mut tx, &w.state, "club", ev)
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

/// An event job's payload: an event of the automation's own trigger, by carol in general.
async fn payload_of(w: &World, kind: Kind, automation: Option<i64>, due_at: i64) -> Value {
    let key = format!("{}:{due_at}", kind.name());
    let trigger = match automation {
        Some(id) => sqlx::query("SELECT body FROM automations WHERE id = $1")
            .bind(id)
            .fetch_optional(w.db())
            .await
            .expect("body")
            .and_then(|r| r.try_get::<String, _>(0).ok())
            .and_then(|b| serde_json::from_str::<Value>(&b).ok())
            .and_then(|b| b["trigger"]["type"].as_str().map(str::to_string)),
        None => None,
    };
    match trigger {
        Some(t) => {
            json!({"key": key, "event": {"kind": t, "at": due_at, "channel": w.general, "member": {"name": "carol"}}})
        }
        None => json!({ "key": key }),
    }
}

async fn queue_job(w: &World, kind: Kind, automation: Option<i64>, due_at: i64) -> i64 {
    let payload = payload_of(w, kind, automation, due_at).await;
    let mut conn = w.db().acquire().await.expect("conn");
    let made = queue::insert(
        &mut conn,
        &NewJob {
            server: Some("club"),
            username: Some("carol"),
            automation,
            kind,
            payload: &payload,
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
        assert_eq!(outcome, "ok", "it ran");
        assert_eq!(detail["done"], json!(["k"]));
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
                let chain = super::chain::Chain {
                    cause,
                    answers: None,
                };
                let out = super::chain::within(
                    chain,
                    produce::event(&mut tx, &w.state, "club", &joined("carol")),
                )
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
        sqlx::query(
            "INSERT INTO automation_runs(automation_id, at, outcome, detail) VALUES($1, 1, 'skipped', $2)",
        )
        .bind(id)
        .bind(
            json!({
                "job": "event",
                "skipped": [{"aid": "kick", "why": "cant_act", "target": "carol"}]
            })
            .to_string(),
        )
        .execute(w.db())
        .await
        .expect("run history");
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
        let detail: Value = sqlx::query_scalar::<_, String>(
            "SELECT detail FROM automation_runs WHERE automation_id = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(id)
        .fetch_one(w.db())
        .await
        .map(|text| serde_json::from_str(&text).expect("run json"))
        .expect("run history");
        assert_eq!(detail["skipped"][0]["target"], Value::Null);
        assert!(detail["skipped"][0].get("target").is_none());
        w.done().await;
    }
}

#[tokio::test]
async fn server_and_account_rights_changes_queue_owner_checks() {
    for w in worlds("auto_rights_checks").await {
        let bob = save(&w, Some("bob"), bouncer("Bob")).await;
        let carol = save(&w, Some("carol"), bouncer("Carol")).await;
        let mut tx = w.db().begin().await.expect("tx");
        assert_eq!(
            crate::automations::members::rights_of_everyone(&mut tx, "club")
                .await
                .expect("everyone checks"),
            2
        );
        assert_eq!(
            crate::automations::members::rights_of_account(&mut tx, "bob")
                .await
                .expect("account checks"),
            1
        );
        tx.commit().await.expect("commit");
        let jobs: Vec<(i64, String)> = sqlx::query_as(
            "SELECT automation_id, username FROM automation_jobs WHERE kind = 'owner_check' ORDER BY id",
        )
        .fetch_all(w.db())
        .await
        .expect("jobs");
        assert_eq!(jobs.len(), 3);
        assert_eq!(
            jobs.iter()
                .filter(|(id, user)| *id == bob && user == "bob")
                .count(),
            2
        );
        assert_eq!(
            jobs.iter()
                .filter(|(id, user)| *id == carol && user == "carol")
                .count(),
            1
        );
        w.done().await;
    }
}

fn read<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).expect("request")
}

fn as_user(name: &str) -> crate::api::Authed {
    crate::api::Authed(crate::api::test_util::mem_user(name, false))
}

/// Runs every queued job and answers the event keys of the runs of `id`, oldest first.
async fn ran(w: &World, id: i64) -> Vec<String> {
    queue::run_due(&w.state).await.expect("run");
    runs(w, id)
        .await
        .into_iter()
        .filter_map(|(_, d)| d["event"].as_str().map(str::to_string))
        .collect()
}

fn kinds(keys: &[String]) -> Vec<&str> {
    keys.iter()
        .map(|k| k.split(':').next().unwrap_or(""))
        .collect()
}

fn on(trigger: Value) -> Value {
    json!({"name": "On", "trigger": trigger, "actions": [{"aid": "n", "type": "notify", "text": "hi"}]})
}

async fn send(w: &World, who: &str, channel: i64, text: &str) -> i64 {
    use axum::Json;
    use axum::extract::{Path, State};
    let Json(m) = crate::api::messages::send_channel_message(
        State(w.state.clone()),
        Path(channel),
        as_user(who),
        Json(read(json!({ "content": text }))),
    )
    .await
    .expect("sent");
    m.id
}

#[tokio::test]
async fn messages_and_reactions_fire_each_trigger_once_in_scope() {
    use axum::Json;
    use axum::extract::{Path, State};
    for w in worlds("auto_msg").await {
        let only = json!({"only": [{"channel": w.general}]});
        let sent = save(
            &w,
            Some("bob"),
            on(json!({"type": "message_sent", "channels": only})),
        )
        .await;
        let edited = save(&w, Some("bob"), on(json!({"type": "message_edited"}))).await;
        let deleted = save(&w, Some("bob"), on(json!({"type": "message_deleted"}))).await;
        let added = save(
            &w,
            Some("bob"),
            on(json!({"type": "reaction_added", "emojis": ["👍"]})),
        )
        .await;
        let removed = save(&w, Some("bob"), on(json!({"type": "reaction_removed"}))).await;
        let other = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'other', 'text', 1) RETURNING id").await;
        let id = send(&w, "carol", w.general, "hello there").await;
        send(&w, "carol", other, "elsewhere").await;
        let payload: String =
            sqlx::query("SELECT payload FROM automation_jobs WHERE automation_id = $1")
                .bind(sent)
                .fetch_one(w.db())
                .await
                .expect("job")
                .try_get(0)
                .expect("payload");
        assert!(
            !payload.contains("hello there"),
            "no text is stored: {payload}"
        );
        assert_eq!(ran(&w, sent).await, vec![format!("message_sent:{id}")]);
        let _ = crate::api::messages::edit_message(
            State(w.state.clone()),
            Path(id),
            as_user("carol"),
            Json(read(json!({"content": "hello again"}))),
        )
        .await
        .expect("edited");
        for (emoji, on) in [("👍", true), ("🎉", true), ("👍", false)] {
            let path = Path((id, emoji.to_string()));
            match on {
                true => crate::api::reactions::add_reaction(
                    State(w.state.clone()),
                    path,
                    as_user("bob"),
                )
                .await
                .map(|_| ()),
                false => crate::api::reactions::remove_reaction(
                    State(w.state.clone()),
                    path,
                    as_user("bob"),
                )
                .await
                .map(|_| ()),
            }
            .expect("reacted");
        }
        let _ = crate::api::messages::delete_message(
            State(w.state.clone()),
            Path(id),
            as_user("carol"),
        )
        .await
        .expect("deleted");
        assert_eq!(kinds(&ran(&w, edited).await), ["message_edited"]);
        assert_eq!(
            kinds(&ran(&w, added).await),
            ["reaction_added"],
            "one emoji listed"
        );
        assert_eq!(kinds(&ran(&w, removed).await), ["reaction_removed"]);
        assert_eq!(
            ran(&w, deleted).await,
            vec![format!("message_deleted:{id}")]
        );
        assert_eq!(
            ran(&w, sent).await.len(),
            1,
            "the other channel is out of scope"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn counter_actions_persist_values_and_fire_reached_triggers() {
    for w in worlds("auto_counters").await {
        let bump = save(
            &w,
            Some("bob"),
            json!({
                "name": "Bump",
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
                "actions": [{"aid": "c", "type": "counter_add", "name": "xp", "amount": {"fixed": 1}}]
            }),
        )
        .await;
        let reached = save(
            &w,
            Some("bob"),
            json!({
                "name": "Reached",
                "trigger": {"type": "counter_reached", "counter": "xp", "value": 2},
                "actions": [{"aid": "n", "type": "notify", "text": "reached {count}"}]
            }),
        )
        .await;
        send(&w, "carol", w.general, "one").await;
        queue::run_due(&w.state).await.expect("first counter");
        send(&w, "carol", w.general, "two").await;
        queue::run_due(&w.state).await.expect("second counter");
        assert_eq!(
            int(w.db(), "SELECT value FROM automation_counters WHERE server = 'club' AND name = 'xp' AND target = 'carol'").await,
            2
        );
        assert!(
            int(
                w.db(),
                &format!("SELECT runs FROM automations WHERE id = {reached}")
            )
            .await
                >= 1,
            "counter_reached did not run"
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT runs FROM automations WHERE id = {bump}")
            )
            .await,
            2
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_change_rolled_back_queues_nothing_and_a_guest_fires_nothing() {
    for w in worlds("auto_rollback").await {
        let sent = save(&w, Some("bob"), on(json!({"type": "message_sent"}))).await;
        let joins = save(&w, Some("bob"), on(json!({"type": "member_joined"}))).await;
        let mut tx = w.db().begin().await.expect("tx");
        produce::message_sent(
            &mut tx,
            &w.state,
            w.general,
            9,
            "carol",
            false,
            Some("x"),
            false,
        )
        .await
        .expect("produce");
        super::members::joined(
            &mut tx,
            "club",
            "carol",
            "open",
            rchat_automation::onboarding::Gate::In,
        )
        .await
        .expect("joined");
        tx.rollback().await.expect("rollback");
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await, 0);
        let guest = Event::new("message_sent", "10")
            .at(Spot {
                channel: w.general,
                category: None,
            })
            .with(|e| e.author = rchat_automation::eval::Author::Guest);
        assert_eq!(fire(&w, &guest).await, Produced::default());
        assert!(ran(&w, sent).await.is_empty());
        assert!(ran(&w, joins).await.is_empty());
        w.done().await;
    }
}

#[tokio::test]
async fn a_log_of_message_text_keeps_the_old_text_of_the_channels_it_lists() {
    for w in worlds("auto_old_text").await {
        let listed = json!({"only": [{"channel": w.general}]});
        let logs = save(
            &w,
            Some("bob"),
            json!({"name": "Log", "trigger": {"type": "message_deleted", "channels": listed},
                   "actions": [{"aid": "l", "type": "log", "channel": w.general, "content": "text"}]}),
        )
        .await;
        let plain = save(&w, Some("bob"), on(json!({"type": "message_edited"}))).await;
        let id = send(&w, "carol", w.general, "the words").await;
        let mut tx = w.db().begin().await.expect("tx");
        produce::message_edited(&mut tx, &w.state, w.general, id, "carol", "the words")
            .await
            .expect("edited");
        produce::message_deleted(
            &mut tx,
            &w.state,
            w.general,
            id,
            "carol",
            produce::DeletedBy::Staff,
        )
        .await
        .expect("deleted");
        tx.commit().await.expect("commit");
        let payload = |id: i64| {
            let w = &w;
            async move {
                let p: String =
                    sqlx::query("SELECT payload FROM automation_jobs WHERE automation_id = $1")
                        .bind(id)
                        .fetch_one(w.db())
                        .await
                        .expect("job")
                        .try_get(0)
                        .expect("payload");
                serde_json::from_str::<Value>(&p).expect("json")
            }
        };
        let kept = payload(logs).await;
        assert_eq!(kept["old"], "the words");
        assert_eq!(kept["event"]["by"], produce::STAFF);
        assert_eq!(payload(plain).await.get("old"), None);
        w.done().await;
    }
}

#[tokio::test]
async fn members_and_roles_fire_their_triggers_and_owner_checks_resume_an_automation() {
    use axum::Json;
    use axum::extract::{Path, State};
    for w in worlds("auto_members").await {
        crate::db::NewUser::plain("dave").add(w.db()).await;
        let joins = save(&w, Some("alice"), on(json!({"type": "member_joined"}))).await;
        let admits = save(&w, Some("alice"), on(json!({"type": "member_admitted"}))).await;
        let kicks = save(
            &w,
            Some("alice"),
            on(json!({"type": "member_left", "kicked": true})),
        )
        .await;
        let leaves = save(&w, Some("alice"), on(json!({"type": "member_left"}))).await;
        let given = save(
            &w,
            Some("alice"),
            on(json!({"type": "role_added", "roles": [w.mods]})),
        )
        .await;
        let taken = save(&w, Some("alice"), on(json!({"type": "role_removed"}))).await;
        let bouncer = save(
            &w,
            Some("bob"),
            json!({"name": "Bouncer", "trigger": {"type": "member_left"}, "actions": [{"aid": "k", "type": "kick"}]}),
        )
        .await;
        let _ = crate::api::servers::join_server(
            State(w.state.clone()),
            as_user("dave"),
            Path("club".into()),
            None,
        )
        .await
        .expect("joined");
        assert_eq!(kinds(&ran(&w, joins).await), ["member_joined"]);
        assert_eq!(kinds(&ran(&w, admits).await), ["member_admitted"]);
        let _ = crate::api::servers::assign_role(
            State(w.state.clone()),
            as_user("alice"),
            Path(("club".into(), w.mods)),
            Json(read(json!({"username": "dave"}))),
        )
        .await
        .expect("given");
        let _ = crate::api::servers::unassign_role(
            State(w.state.clone()),
            as_user("alice"),
            Path(("club".into(), w.mods, "bob".into())),
        )
        .await
        .expect("taken");
        assert_eq!(kinds(&ran(&w, given).await), ["role_added"]);
        assert_eq!(kinds(&ran(&w, taken).await), ["role_removed"]);
        assert_eq!(
            status(&w, bouncer).await,
            ("paused_owner".into(), Some("bob doesn't have Kick".into())),
            "taking bob's role checks his automations"
        );
        let _ = crate::api::servers::assign_role(
            State(w.state.clone()),
            as_user("alice"),
            Path(("club".into(), w.mods)),
            Json(read(json!({"username": "bob"}))),
        )
        .await
        .expect("given back");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(status(&w, bouncer).await, ("ok".into(), None), "resumed");
        let _ = crate::api::servers::kick_member(
            State(w.state.clone()),
            as_user("alice"),
            Path("club".into()),
            Json(read(json!({"username": "dave"}))),
        )
        .await
        .expect("kicked");
        let _ = crate::api::servers::leave_server(
            State(w.state.clone()),
            as_user("carol"),
            Path("club".into()),
        )
        .await
        .expect("left");
        assert_eq!(
            kinds(&ran(&w, kicks).await),
            ["member_left"],
            "only the kick"
        );
        assert_eq!(
            kinds(&ran(&w, leaves).await),
            ["member_left", "member_left"]
        );
        let left: Value =
            sqlx::query("SELECT detail FROM automation_runs WHERE automation_id = $1 ORDER BY id")
                .bind(kicks)
                .fetch_one(w.db())
                .await
                .map(|r| {
                    serde_json::from_str(&r.try_get::<String, _>(0).expect("detail")).expect("json")
                })
                .expect("run");
        assert_eq!(left["job"], "event");
        w.done().await;
    }
}

#[tokio::test]
async fn audit_entries_and_server_reports_fire_their_triggers() {
    use axum::Json;
    use axum::extract::{Path, State};
    for w in worlds("auto_audit").await {
        let kicks = save(
            &w,
            Some("alice"),
            on(json!({"type": "audit_entry", "actions": ["member.kick"]})),
        )
        .await;
        let all = save(&w, Some("alice"), on(json!({"type": "audit_entry"}))).await;
        let _ = crate::api::servers::kick_member(
            State(w.state.clone()),
            crate::api::Authed(crate::api::test_util::mem_user("alice", false)),
            Path("club".into()),
            Json(read(json!({"username": "carol"}))),
        )
        .await
        .expect("kicked");
        assert_eq!(kinds(&ran(&w, kicks).await), ["audit_entry"]);
        assert!(!ran(&w, all).await.is_empty());
        let reports = save(&w, Some("alice"), on(json!({"type": "report_filed"}))).await;
        let ev = Event::new("report_filed", "7")
            .about("bob")
            .with(|e| e.reason = Some("spam".into()));
        let mut tx = w.db().begin().await.expect("tx");
        assert!(produce::later(&mut tx, "club", &ev).await.expect("later"));
        tx.commit().await.expect("commit");
        assert_eq!(ran(&w, reports).await, vec!["report_filed:7".to_string()]);
        w.done().await;
    }
}

#[tokio::test]
async fn a_profile_change_fans_out_past_fifty_servers() {
    for w in worlds("auto_profile").await {
        let mut ids = Vec::new();
        for i in 0..(produce::PROFILE_BATCH + 10) {
            let server = format!("s{i:03}");
            exec(
                w.db(),
                &format!(
                    "INSERT INTO servers(name, display_name, created_at) VALUES('{server}', 'S', 1)"
                ),
            )
            .await;
            add_member(w.db(), &server, "carol", 0, 0, 1).await;
            add_member(w.db(), &server, "alice", 1, 0, 1).await;
            let body = on(json!({"type": "profile_updated"}));
            let a: Automation = serde_json::from_value(body.clone()).expect("automation");
            let c = validate::validate(&a, &w.state.limits.automation_caps()).expect("valid");
            ids.push(int(w.db(), &format!("INSERT INTO automations(server, name, enabled, body, events, guard, owner, created_at, updated_at) VALUES('{server}', 'On', 1, '{body}', {}, 0, 'alice', 1, 1) RETURNING id", c.event)).await);
        }
        w.state
            .automations
            .cache
            .load_masks(w.db())
            .await
            .expect("masks");
        let mut tx = w.db().begin().await.expect("tx");
        produce::profile(&mut tx, &w.state, "carol")
            .await
            .expect("profile");
        tx.commit().await.expect("commit");
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_jobs WHERE kind = 'event'"
            )
            .await,
            produce::PROFILE_BATCH as i64
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_jobs WHERE kind = 'fanout'"
            )
            .await,
            1
        );
        queue::run_due(&w.state).await.expect("run");
        for id in ids {
            assert_eq!(runs(&w, id).await.len(), 1, "one run in every server");
        }
        w.done().await;
    }
}

#[tokio::test]
async fn voice_presence_is_queued_at_once_and_given_up_after_its_tries() {
    for w in worlds("auto_voice").await {
        let room = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'talk', 'voice', 1) RETURNING id").await;
        let joins = save(
            &w,
            Some("bob"),
            on(json!({"type": "voice_joined", "channels": {"only": [{"channel": room}]}})),
        )
        .await;
        produce::voice(&w.state, room, "carol", true).await;
        produce::voice(&w.state, w.general, "carol", true).await;
        assert_eq!(kinds(&ran(&w, joins).await), ["voice_joined"]);
        exec(
            w.db(),
            "CREATE TABLE stash AS SELECT * FROM automation_dedupe",
        )
        .await;
        exec(w.db(), "DROP TABLE automation_dedupe").await;
        produce::voice(&w.state, room, "carol", true).await;
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await,
            0,
            "given up"
        );
        exec(
            w.db(),
            "CREATE TABLE automation_dedupe(key TEXT PRIMARY KEY, until INTEGER NOT NULL)",
        )
        .await;
        w.done().await;
    }
}

#[tokio::test]
async fn a_burst_of_joins_fires_join_rate_once_a_window() {
    for w in worlds("auto_raid").await {
        let raid = save(
            &w,
            Some("alice"),
            on(json!({"type": "join_rate", "joins": 3, "seconds": 3600})),
        )
        .await;
        for i in 0..8 {
            let who = format!("joiner{i}");
            let mut tx = w.db().begin().await.expect("tx");
            super::members::joined(
                &mut tx,
                "club",
                &who,
                "open",
                rchat_automation::onboarding::Gate::In,
            )
            .await
            .expect("joined");
            tx.commit().await.expect("commit");
            queue::run_due(&w.state).await.expect("run");
        }
        let fired = ran(&w, raid).await;
        assert_eq!(kinds(&fired), ["join_rate"], "{fired:?}");
        assert!(fired[0].starts_with("join_rate:3600:"));
        w.done().await;
    }
}

#[tokio::test]
async fn run_time_conditions_are_recorded_with_the_run() {
    for w in worlds("auto_conditions").await {
        let id = save(
            &w,
            Some("bob"),
            json!({"name": "Spam", "trigger": {"type": "message_sent"},
                   "conditions": [{"type": "keywords", "list": ["spam"]}, {"type": "has_role", "roles": [w.mods]}],
                   "actions": [{"aid": "n", "type": "notify", "text": "hi"}]}),
        )
        .await;
        send(&w, "carol", w.general, "buy spam").await;
        send(&w, "bob", w.general, "spam here").await;
        queue::run_due(&w.state).await.expect("run");
        let all = runs(&w, id).await;
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, "skipped");
        assert_eq!(all[0].1["why"], "conditions");
        assert_eq!(
            all[0].1["conditions"],
            json!([{"type": "keywords", "met": "yes"}, {"type": "has_role", "met": "no"}])
        );
        assert_eq!(
            all[1].1["conditions"],
            json!([{"type": "keywords", "met": "yes"}, {"type": "has_role", "met": "yes"}])
        );
        assert_eq!(
            (all[1].0.as_str(), &all[1].1["done"]),
            ("ok", &json!(["n"]))
        );
        w.done().await;
    }
}

fn honeypot(w: &World, actions: Value) -> Value {
    json!({
        "name": "Honeypot",
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": actions
    })
}

/// Gives the mods role `bits` besides its own.
async fn mods_also(w: &World, bits: i64) {
    exec(
        w.db(),
        &format!(
            "UPDATE roles SET perms = perms | {bits} WHERE id = {}",
            w.mods
        ),
    )
    .await;
}

async fn member(w: &World, name: &str) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM members WHERE server = 'club' AND username = '{name}'"),
    )
    .await
        == 1
}

/// The actor, automation and details of the newest audit entry of `action`.
async fn audited(w: &World, action: &str) -> (Option<String>, Option<i64>, Value) {
    let r = sqlx::query("SELECT actor, automation_id, details FROM audit_log WHERE server = 'club' AND action = $1 ORDER BY id DESC LIMIT 1")
        .bind(action)
        .fetch_one(w.db())
        .await
        .expect(action);
    let details: String = r.try_get(2).expect("details");
    (
        r.try_get(0).expect("actor"),
        r.try_get(1).expect("automation"),
        serde_json::from_str(&details).expect("json"),
    )
}

async fn last_run(w: &World, id: i64) -> (String, Value) {
    runs(w, id).await.pop().expect("a run")
}

/// A message of `who` in general, written without the send path.
async fn message(w: &World, who: &str) -> i64 {
    int(
        w.db(),
        &format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({}, '{who}', 'hello', 1) RETURNING id", w.general),
    )
    .await
}

async fn sent_by(w: &World, who: &str, at: i64) -> i64 {
    let id = message(w, who).await;
    let ev = Event::new("message_sent", id.to_string())
        .at(Spot {
            channel: w.general,
            category: None,
        })
        .about(who)
        .with(|e| {
            e.at = at;
            e.message = Some(rchat_automation::eval::Id::Num(id));
        });
    fire(w, &ev).await;
    id
}

#[tokio::test]
async fn an_automation_kicks_as_itself_for_its_owner() {
    for w in worlds("auto_mod_kick").await {
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "k", "type": "kick"}])),
        )
        .await;
        send(&w, "carol", w.general, "free stuff").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(!member(&w, "carol").await);
        let (actor, automation, details) = audited(&w, "member.kick").await;
        assert_eq!(actor, Some(format!("@auto:{id}")));
        assert_eq!(automation, Some(id));
        assert_eq!(
            details["automation"],
            json!({"id": id, "name": "Honeypot", "owner": "bob"})
        );
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!((outcome.as_str(), &detail["done"]), ("ok", &json!(["k"])));
        let mut conn = w.db().acquire().await.expect("conn");
        crate::api::audit::forget_user(&mut conn, "bob")
            .await
            .expect("forget");
        drop(conn);
        let (_, _, details) = audited(&w, "member.kick").await;
        assert_eq!(
            details["automation"],
            json!({"id": id, "name": "Honeypot", "owner": null})
        );
        w.done().await;
    }
}

#[tokio::test]
async fn an_automation_bans_with_a_purge() {
    for w in worlds("auto_mod_ban").await {
        mods_also(&w, Perm::BanMembers as i64).await;
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "b", "type": "ban", "purge_hours": 1}])),
        )
        .await;
        send(&w, "carol", w.general, "second").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(!member(&w, "carol").await);
        assert_eq!(
            text(
                w.db(),
                "SELECT banned_by FROM server_bans WHERE server = 'club' AND username = 'carol'"
            )
            .await
            .as_deref(),
            Some("bob")
        );
        let (actor, automation, details) = audited(&w, "member.ban").await;
        assert_eq!((actor, automation), (Some(format!("@auto:{id}")), Some(id)));
        assert_eq!(details["purge_hours"], 1);
        assert_eq!(details["automation"]["owner"], "bob");
        assert!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM bulk_delete_jobs WHERE username = 'bob' AND author_filter = 'carol'"
            )
            .await
                >= 1
        );
        w.done().await;
    }
}

#[tokio::test]
async fn an_automation_times_out_holds_strips_roles_and_deletes_the_message() {
    for w in worlds("auto_mod_more").await {
        mods_also(&w, Perm::TimeoutMembers as i64 | Perm::AssignRoles as i64).await;
        let low = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'low', '#ffffff', 0, 1) RETURNING id").await;
        let high = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'high', '#ffffff', 0, 9) RETURNING id").await;
        exec(w.db(), &format!("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'carol', {low}), ('club', 'carol', {high})")).await;
        let id = save(
            &w,
            Some("bob"),
            honeypot(
                &w,
                json!([
                    {"aid": "t", "type": "timeout", "seconds": 600},
                    {"aid": "r", "type": "strip_roles"},
                    {"aid": "d", "type": "delete_message"},
                    {"aid": "h", "type": "hold", "reason": "Spam"}
                ]),
            ),
        )
        .await;
        let at = now(w.db()).await;
        let sent = sent_by(&w, "carol", at).await;
        queue::run_due(&w.state).await.expect("run");
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!(
            (outcome.as_str(), &detail["done"]),
            ("ok", &json!(["t", "r", "d", "h"]))
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT until FROM member_timeouts WHERE server = 'club' AND username = 'carol'"
            )
            .await,
            at + 600
        );
        assert_eq!(
            text(
                w.db(),
                "SELECT set_by FROM member_timeouts WHERE server = 'club' AND username = 'carol'"
            )
            .await
            .as_deref(),
            Some("bob")
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT role_id FROM user_roles WHERE server = 'club' AND username = 'carol'"
            )
            .await,
            high,
            "a role above the owner stays"
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE id = {sent}")
            )
            .await,
            0
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT gate FROM members WHERE server = 'club' AND username = 'carol'"
            )
            .await,
            2
        );
        assert_eq!(
            text(w.db(), "SELECT hold_kind FROM member_onboarding WHERE server = 'club' AND username = 'carol'").await.as_deref(),
            Some("automation")
        );
        for action in [
            "member.timeout",
            "role.unassign",
            "message.delete",
            "member.hold",
        ] {
            let (actor, automation, _) = audited(&w, action).await;
            assert_eq!(
                (actor, automation),
                (Some(format!("@auto:{id}")), Some(id)),
                "{action}"
            );
        }
        w.done().await;
    }
}

#[tokio::test]
async fn an_automation_skips_whom_its_owner_cant_moderate_and_a_pending_owner_keeps_rights() {
    for w in worlds("auto_mod_rank").await {
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "k", "type": "kick"}])),
        )
        .await;
        send(&w, "alice", w.general, "hello").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(member(&w, "alice").await);
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!(outcome, "skipped");
        assert_eq!(
            detail["skipped"],
            json!([{"aid": "k", "why": "cant_act", "target": "alice"}])
        );
        assert_eq!(status(&w, id).await.0, "ok", "a skip never pauses");
        let joins = save(&w, Some("bob"), bouncer("Bouncer")).await;
        exec(
            w.db(),
            "UPDATE members SET gate = 1 WHERE server = 'club' AND username = 'bob'",
        )
        .await;
        fire(&w, &joined("carol")).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(!member(&w, "carol").await, "a pending owner keeps rights");
        assert_eq!(last_run(&w, joins).await.0, "ok");
        w.done().await;
    }
}

#[tokio::test]
async fn a_run_a_member_set_off_acts_only_within_their_rights() {
    for w in worlds("auto_mod_member").await {
        crate::db::NewUser::plain("dave").add(w.db()).await;
        add_member(w.db(), "club", "dave", 0, 0, 1).await;
        let id = save(
            &w,
            Some("bob"),
            json!({"name": "Cleaner", "trigger": {"type": "message_deleted"}, "actions": [{"aid": "k", "type": "kick"}]}),
        )
        .await;
        let deleted = |by: &'static str| {
            let w = &w;
            async move {
                let mid = message(w, "carol").await;
                let mut tx = w.db().begin().await.expect("tx");
                produce::message_deleted(
                    &mut tx,
                    &w.state,
                    w.general,
                    mid,
                    "carol",
                    produce::DeletedBy::Member(by),
                )
                .await
                .expect("produce");
                tx.commit().await.expect("commit");
                queue::run_due(&w.state).await.expect("run");
            }
        };
        deleted("dave").await;
        assert!(member(&w, "carol").await, "dave can't kick");
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "k", "why": "cant_act", "target": "carol"}])
        );
        deleted("bob").await;
        assert!(!member(&w, "carol").await);
        w.done().await;
    }
}

#[tokio::test]
async fn many_matches_by_one_member_are_one_punishment_and_a_replay_does_nothing_more() {
    for w in worlds("auto_mod_merge").await {
        mods_also(&w, Perm::TimeoutMembers as i64).await;
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "t", "type": "timeout", "seconds": 600}])),
        )
        .await;
        let t = now(w.db()).await;
        let minute = t - t.rem_euclid(60);
        for k in 0..20 {
            sent_by(&w, "carol", minute + k).await;
        }
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM audit_log WHERE action = 'member.timeout'"
            )
            .await,
            1
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT until FROM member_timeouts WHERE username = 'carol'"
            )
            .await,
            minute + 600
        );
        let all = runs(&w, id).await;
        assert_eq!(all.len(), 20);
        assert_eq!(all.iter().filter(|(o, _)| o == "ok").count(), 1);
        assert!(
            all[1..]
                .iter()
                .all(|(_, d)| d["skipped"][0]["why"] == "merged")
        );
        queue_job(&w, Kind::Event, Some(id), minute).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            last_run(&w, id).await.1["skipped"][0]["why"],
            "already",
            "the same timeout again changes nothing"
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM audit_log WHERE action = 'member.timeout'"
            )
            .await,
            1
        );
        w.done().await;
    }
}

#[tokio::test]
async fn what_an_action_causes_carries_its_chain_and_audit_entries_skip_their_own_chain() {
    for w in worlds("auto_mod_chain").await {
        let kicker = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "k", "type": "kick"}])),
        )
        .await;
        let leaves = save(&w, Some("bob"), on(json!({"type": "member_left"}))).await;
        send(&w, "carol", w.general, "spam").await;
        let settings = Settings::cached(w.db()).await;
        let queue::Claim { token, now, jobs } = queue::claim(w.db(), &Claimable::of(&settings), 10)
            .await
            .expect("claim");
        assert_eq!(jobs.len(), 1);
        queue::settle(&w.state, &token, &jobs[0], now)
            .await
            .expect("settle");
        let r = sqlx::query("SELECT cause, payload FROM automation_jobs WHERE kind = 'fanout'")
            .fetch_one(w.db())
            .await
            .expect("fanout");
        let (cause, payload): (String, String) = (r.try_get(0).unwrap(), r.try_get(1).unwrap());
        assert_eq!(cause, format!("[{kicker}]"));
        let payload: Value = serde_json::from_str(&payload).expect("payload");
        assert_eq!(payload["answers"], "carol");
        assert_eq!(payload["event"]["by"], format!("@auto:{kicker}"));
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(runs(&w, leaves).await.len(), 1, "the leave fires the next");

        let mine = save(&w, Some("bob"), on(json!({"type": "audit_entry"}))).await;
        let theirs = save(&w, Some("bob"), on(json!({"type": "audit_entry"}))).await;
        let before = (runs(&w, mine).await.len(), runs(&w, theirs).await.len());
        let mut tx = w.db().begin().await.expect("tx");
        let chain = super::chain::Chain {
            cause: Cause::of(vec![mine]),
            answers: None,
        };
        super::chain::within(
            chain,
            produce::audited(&mut tx, "club", 1, "member.kick", Some("bob")),
        )
        .await
        .expect("audited");
        tx.commit().await.expect("commit");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(runs(&w, mine).await.len(), before.0, "its own entry");
        assert_eq!(runs(&w, theirs).await.len(), before.1 + 1);
        w.done().await;
    }
}

#[tokio::test]
async fn a_channel_event_runs_only_where_the_owner_views_now() {
    for w in worlds("auto_mod_view").await {
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "k", "type": "kick"}])),
        )
        .await;
        exec(
            w.db(),
            &format!(
                "UPDATE channels SET restrict_view = 1 WHERE id = {}",
                w.general
            ),
        )
        .await;
        let at = now(w.db()).await;
        sent_by(&w, "carol", at).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(member(&w, "carol").await);
        assert_eq!(last_run(&w, id).await.1["why"], "unseen");
        w.done().await;
    }
}

#[tokio::test]
async fn being_taken_out_of_voice_is_a_voice_left_by_whoever_did_it() {
    for w in worlds("auto_mod_voice").await {
        let voice = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'talk', 'voice', 1) RETURNING id").await;
        let id = save(&w, Some("bob"), on(json!({"type": "voice_left"}))).await;
        produce::voice_out(&w.state, voice, "carol", Some("bob".into())).await;
        produce::voice_out(&w.state, voice, "@guest:0123456789abcdef", None).await;
        let payloads: Vec<String> =
            sqlx::query("SELECT payload FROM automation_jobs WHERE automation_id = $1")
                .bind(id)
                .fetch_all(w.db())
                .await
                .expect("jobs")
                .iter()
                .map(|r| r.try_get(0).expect("payload"))
                .collect();
        assert_eq!(payloads.len(), 1, "guests start no run");
        let payload: Value = serde_json::from_str(&payloads[0]).expect("json");
        assert_eq!(payload["event"]["member"]["name"], "carol");
        assert_eq!(payload["event"]["by"], "bob");
        assert_eq!(payload["event"]["channel"], voice);
        w.done().await;
    }
}

/// The posts of automation `id`: content, thread root, the message replied to and the name it
/// posted with, oldest first.
async fn posts_of(
    w: &World,
    id: i64,
) -> Vec<(i64, String, Option<i64>, Option<i64>, Option<String>)> {
    sqlx::query("SELECT id, content, thread_root_id, reply_to, webhook_name FROM messages WHERE author = $1 AND kind = 'user' ORDER BY id")
        .bind(format!("@auto:{id}"))
        .fetch_all(w.db())
        .await
        .expect("posts")
        .iter()
        .map(|r| {
            (
                r.try_get(0).unwrap(),
                r.try_get(1).unwrap(),
                r.try_get(2).unwrap(),
                r.try_get(3).unwrap(),
                r.try_get(4).unwrap(),
            )
        })
        .collect()
}

fn poster(w: &World, actions: Value) -> Value {
    json!({
        "name": "Greeter",
        "avatar": "#12AB34",
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": actions
    })
}

#[tokio::test]
async fn an_automation_sends_replies_and_starts_threads_as_a_named_author() {
    for w in worlds("auto_posts").await {
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([
                    {"aid": "r", "type": "reply", "text": "Thanks {member} in {channel} for {message.link}"},
                    {"aid": "s", "type": "send_message", "text": "Hi {member.name} in {server}"},
                    {"aid": "t", "type": "start_thread", "name": "About this"}
                ]),
            ),
        )
        .await;
        exec(
            w.db(),
            "UPDATE users SET display_name = 'Carol C' WHERE username = 'carol'",
        )
        .await;
        let first = send(&w, "carol", w.general, "hello").await;
        queue::run_due(&w.state).await.expect("run");
        let wj = '\u{2060}';
        let posts = posts_of(&w, id).await;
        assert_eq!(posts.len(), 3, "{posts:?}");
        let route = format!("/s/club/{}/", w.general);
        assert_eq!(
            posts[0].1,
            format!(
                "Thanks {wj}Carol C{wj} in {wj}[Channel]({route}){wj} for {wj}[Message]({route}{first}/){wj}"
            )
        );
        assert_eq!((posts[0].2, posts[0].3), (None, Some(first)));
        assert_eq!(posts[1].1, format!("Hi {wj}carol{wj} in {wj}Club{wj}"));
        assert_eq!(
            (posts[2].1.as_str(), posts[2].2),
            ("About this", Some(first))
        );
        assert!(posts.iter().all(|p| p.4.as_deref() == Some("Greeter")));
        let shown = crate::api::messages::load_message(
            w.db(),
            posts[0].0,
            crate::api::messages::Quotes::Skip,
        )
        .await
        .expect("load")
        .expect("message");
        assert_eq!(shown.author.username, format!("@auto:{id}"));
        assert_eq!(shown.author.display_name, "Greeter");
        assert_eq!(shown.author.avatar_color.as_deref(), Some("#12ab34"));
        assert!(shown.webhook.is_none());
        let refs = crate::api::user_refs(w.db(), &[format!("@auto:{id}")]).await;
        assert_eq!(refs[&format!("@auto:{id}")].display_name, "Greeter");
        let r = sqlx::query("SELECT cause, answers FROM automation_posts WHERE message_id = $1")
            .bind(posts[0].0)
            .fetch_one(w.db())
            .await
            .expect("cause");
        let (cause, answers): (String, Option<String>) =
            (r.try_get(0).unwrap(), r.try_get(1).unwrap());
        assert_eq!(
            (cause, answers.as_deref()),
            (format!("[{id}]"), Some("carol"))
        );
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!(
            (outcome.as_str(), &detail["done"]),
            ("ok", &json!(["r", "s", "t"]))
        );
        assert_eq!(runs(&w, id).await.len(), 1, "its own posts never fire it");
        w.done().await;
    }
}

#[tokio::test]
async fn a_replayed_run_posts_once_and_a_deleted_post_never_comes_back() {
    for w in worlds("auto_post_replay").await {
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([{"aid": "s", "type": "send_message", "text": "Welcome"}]),
            ),
        )
        .await;
        send(&w, "carol", w.general, "hello").await;
        let job = queue::claim(w.db(), &Claimable::of(&Settings::cached(w.db()).await), 10)
            .await
            .expect("claim")
            .jobs
            .remove(0);
        let at = now(w.db()).await;
        assert_eq!(exec::run(&w.state, &job, at).await, RunOutcome::Done);
        assert_eq!(exec::run(&w.state, &job, at).await, RunOutcome::Done);
        let posts = posts_of(&w, id).await;
        assert_eq!(posts.len(), 1);
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "s", "why": "already"}])
        );
        exec(
            w.db(),
            &format!("DELETE FROM messages WHERE id = {}", posts[0].0),
        )
        .await;
        assert_eq!(exec::run(&w.state, &job, at).await, RunOutcome::Done);
        assert!(
            posts_of(&w, id).await.is_empty(),
            "a deleted post is not posted again"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn substituted_values_never_ping_and_everyone_pings_only_within_the_members_right() {
    for w in worlds("auto_post_pings").await {
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([{"aid": "s", "type": "send_message", "text": "@everyone meet {member}", "ping": true}]),
            ),
        )
        .await;
        exec(
            w.db(),
            "UPDATE users SET display_name = '@here' WHERE username = 'carol'",
        )
        .await;
        let last = format!(
            "SELECT group_mentions FROM messages WHERE author = '@auto:{id}' ORDER BY id DESC LIMIT 1"
        );
        mods_also(&w, Perm::MentionEveryone as i64).await;
        send(&w, "carol", w.general, "one").await;
        queue::run_due(&w.state).await.expect("run");
        let wj = '\u{2060}';
        let posts = posts_of(&w, id).await;
        assert_eq!(posts[0].1, format!("@everyone meet {wj}@{wj}here{wj}"));
        assert_eq!(
            text(w.db(), &last).await,
            None,
            "carol, whose message set it off, can't mention everyone"
        );
        exec(
            w.db(),
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'carol', {})",
                w.mods
            ),
        )
        .await;
        send(&w, "carol", w.general, "three").await;
        queue::run_due(&w.state).await.expect("run");
        let stored = text(w.db(), &last).await.expect("a group mention");
        assert!(
            stored.contains("everyone") && !stored.contains("here"),
            "{stored}"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn automation_posts_bypass_slow_mode() {
    for w in worlds("auto_post_slow").await {
        let id = save(
            &w,
            Some("bob"),
            poster(&w, json!([{"aid": "r", "type": "reply", "text": "Noted"}])),
        )
        .await;
        exec(
            w.db(),
            &format!(
                "UPDATE channels SET slowmode_seconds = 600 WHERE id = {}",
                w.general
            ),
        )
        .await;
        send(&w, "bob", w.general, "first").await;
        send(&w, "carol", w.general, "one").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(posts_of(&w, id).await.len(), 2, "both messages got a reply");
        w.done().await;
    }
}

#[tokio::test]
async fn reactions_and_pins_are_made_as_the_automation() {
    for w in worlds("auto_post_react").await {
        mods_also(&w, Perm::PinMessages as i64).await;
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([
                    {"aid": "e", "type": "react", "emojis": ["👍", "🎉", "👍"]},
                    {"aid": "p", "type": "pin"}
                ]),
            ),
        )
        .await;
        let mine = send(&w, "bob", w.general, "pin me").await;
        queue::run_due(&w.state).await.expect("run");
        let key = format!("@auto:{id}");
        assert_eq!(
            int(w.db(), &format!("SELECT COUNT(*) FROM reactions WHERE message_id = {mine} AND username = '{key}'")).await,
            2,
            "each emoji once"
        );
        let (pinned_by,): (Option<String>,) = (text(
            w.db(),
            &format!("SELECT pinned_by FROM messages WHERE id = {mine}"),
        )
        .await,);
        assert_eq!(pinned_by.as_deref(), Some(key.as_str()));
        let (actor, automation, _) = audited(&w, "message.pin").await;
        assert_eq!((actor, automation), (Some(key.clone()), Some(id)));
        let theirs = send(&w, "carol", w.general, "and me").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(
            text(
                w.db(),
                &format!("SELECT pinned_by FROM messages WHERE id = {theirs}")
            )
            .await
            .is_none()
        );
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "p", "why": "cant_act", "target": "carol"}]),
            "carol, whose message set it off, can't pin"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_posting_automation_is_refused_past_its_bucket_and_pauses_after_five_minutes() {
    for mut w in worlds("auto_post_bucket").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([{"aid": "s", "type": "send_message", "text": "Hi"}]),
            ),
        )
        .await;
        let mut events = w.state.hub.subscribe();
        let per_minute = w.state.limits.automation_runs_per_minute as u32;
        for minute in 0..5 {
            for _ in 0..60 {
                w.state
                    .automations
                    .meter("club", id, per_minute, w.state.clock.unix_ms());
            }
            send(&w, "carol", w.general, "hello").await;
            queue::run_due(&w.state).await.expect("run");
            let (outcome, detail) = last_run(&w, id).await;
            assert_eq!(detail["why"], "rate", "{minute}");
            match minute {
                4 => assert_eq!(outcome, "paused"),
                _ => assert_eq!(outcome, "skipped", "{minute}"),
            }
            w.state.clock.advance(60);
        }
        assert!(posts_of(&w, id).await.is_empty());
        assert_eq!(
            status(&w, id).await,
            ("paused_rate".into(), Some(exec::PAUSED_RATE.into()))
        );
        let mut changed = false;
        while let Ok(e) = events.try_recv() {
            changed |=
                matches!(e, WsEvent::AutomationsChanged { ref server, .. } if server == "club");
        }
        assert!(changed);
        send(&w, "carol", w.general, "again").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(posts_of(&w, id).await.is_empty(), "it stays paused");
        w.done().await;
    }
}

#[tokio::test]
async fn the_server_bucket_makes_posts_wait() {
    for mut w in worlds("auto_post_wait").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        let id = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([{"aid": "s", "type": "send_message", "text": "Hi"}]),
            ),
        )
        .await;
        let per_minute = w.state.limits.automation_runs_per_minute as u32;
        for _ in 0..per_minute {
            w.state
                .automations
                .meter("club", -1, per_minute, w.state.clock.unix_ms());
            w.state.automations.forget_meter(-1);
        }
        send(&w, "carol", w.general, "hello").await;
        let before = int(w.db(), "SELECT due_at FROM automation_jobs").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(posts_of(&w, id).await.is_empty());
        assert!(runs(&w, id).await.is_empty(), "a wait is no run");
        assert_eq!(
            int(w.db(), "SELECT attempts FROM automation_jobs").await,
            0,
            "and no try"
        );
        assert!(int(w.db(), "SELECT due_at FROM automation_jobs").await > before);
        w.done().await;
    }
}

#[tokio::test]
async fn automation_posts_fire_only_automations_that_react_to_them() {
    for w in worlds("auto_post_loop").await {
        let speaker = save(
            &w,
            Some("bob"),
            poster(
                &w,
                json!([{"aid": "s", "type": "send_message", "text": "Hi"}]),
            ),
        )
        .await;
        let deaf = save(&w, Some("bob"), on(json!({"type": "message_sent"}))).await;
        let mut hearing = on(json!({"type": "message_sent"}));
        hearing["options"] = json!({"react_to_automations": true});
        let hearing = save(&w, Some("bob"), hearing).await;
        send(&w, "carol", w.general, "hello").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            posts_of(&w, speaker).await.len(),
            1,
            "its own post never fires it"
        );
        assert_eq!(runs(&w, speaker).await.len(), 1);
        let fired = |all: Vec<(String, Value)>| {
            all.iter()
                .filter(|(_, d)| d["why"] != "trigger" && d["why"] != "loop")
                .count()
        };
        assert_eq!(fired(runs(&w, deaf).await), 1, "carol's message only");
        assert_eq!(
            fired(runs(&w, hearing).await),
            2,
            "carol's message and the post"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_guard_deletes_an_automation_post_as_the_member_its_run_answered_to() {
    for w in worlds("auto_post_author").await {
        let echo = save(
            &w,
            Some("bob"),
            poster(&w, json!([{"aid": "r", "type": "reply", "text": "Echo"}])),
        )
        .await;
        let cleaner = save(
            &w,
            Some("bob"),
            json!({"name": "Cleaner", "trigger": {"type": "message_sent"},
                   "options": {"react_to_automations": true},
                   "actions": [{"aid": "d", "type": "delete_message"}]}),
        )
        .await;
        send(&w, "alice", w.general, "from the admin").await;
        queue::run_due(&w.state).await.expect("run");
        let posts = posts_of(&w, echo).await;
        assert_eq!(
            posts.len(),
            1,
            "bob can't moderate alice, so her echo stays"
        );
        let skipped = runs(&w, cleaner)
            .await
            .into_iter()
            .flat_map(|(_, d)| d["skipped"].as_array().cloned().unwrap_or_default())
            .collect::<Vec<_>>();
        assert!(
            skipped.contains(
                &json!({"aid": "d", "why": "cant_act", "target": format!("@auto:{echo}")})
            ),
            "{skipped:?}"
        );
        send(&w, "carol", w.general, "from carol").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            posts_of(&w, echo).await.len(),
            1,
            "carol's echo is deleted like her own message"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn deleting_a_message_needs_manage_messages_in_its_channel() {
    for w in worlds("delete_channel_right").await {
        exec(
            w.db(),
            &format!(
                "INSERT INTO channel_perms(channel_id, subject, allow, deny) VALUES({}, 'u:bob', 0, {})",
                w.general,
                Perm::DeleteMessages as i64
            ),
        )
        .await;
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "d", "type": "delete_message"}])),
        )
        .await;
        let at = now(w.db()).await;
        let sent = sent_by(&w, "carol", at).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE id = {sent}")
            )
            .await,
            1,
            "bob doesn't manage messages in the channel"
        );
        let (_, detail) = last_run(&w, id).await;
        assert_eq!(detail["skipped"][0]["why"], json!("cant_act"), "{detail}");
        w.done().await;
    }
}

mod changes;
mod cleanup;
mod commands;
mod giveaways;
mod guards;
mod kits;
mod logs;
mod memory;
mod notices;
mod panels;
mod presses;
mod reminders;
mod runs;
mod safety;
mod schedules;
mod tickets;
mod undo;
