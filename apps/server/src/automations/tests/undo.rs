use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use super::*;

/// The channel's send restriction and slow mode.
async fn rules_of(w: &World, id: i64) -> (i64, i64) {
    let r = sqlx::query("SELECT restrict_send, slowmode_seconds FROM channels WHERE id = $1")
        .bind(id)
        .fetch_one(w.db())
        .await
        .expect("channel");
    (r.try_get(0).expect("send"), r.try_get(1).expect("slow"))
}

fn in_general(w: &World, name: &str, actions: Value) -> Value {
    json!({
        "name": name,
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": actions
    })
}

async fn count(w: &World, sql: &str) -> i64 {
    int(w.db(), sql).await
}

/// Makes every queued job of `kind` due a moment ago.
async fn due(w: &World, kind: &str) {
    let t = now(w.db()).await - 1;
    exec(
        w.db(),
        &format!("UPDATE automation_jobs SET due_at = {t} WHERE kind = '{kind}'"),
    )
    .await;
}

/// Runs the due jobs of `kind` once; the others wait.
async fn run_only(w: &World, kind: Kind) -> usize {
    let settings = Settings::cached(w.db()).await;
    let claim = queue::claim(w.db(), &Claimable::of(&settings), 100)
        .await
        .expect("claim");
    let mut ran = 0;
    for job in &claim.jobs {
        if job.kind == kind {
            queue::settle(&w.state, &claim.token, job, claim.now)
                .await
                .expect("settle");
            ran += 1;
        } else {
            queue::release(w.db(), &claim.token, job)
                .await
                .expect("release");
        }
    }
    ran
}

async fn patch(w: &World, who: &str, channel: i64, body: Value) {
    let Json(_) = crate::api::servers::update_channel(
        State(w.state.clone()),
        as_user(who),
        Path(channel),
        Json(read(body)),
    )
    .await
    .expect("patched");
}

async fn role(w: &World, name: &str) -> i64 {
    int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', 0, 1) RETURNING id")).await
}

async fn holds(w: &World, who: &str, role: i64) -> bool {
    count(
        w,
        &format!("SELECT COUNT(*) FROM user_roles WHERE server = 'club' AND username = '{who}' AND role_id = {role}"),
    )
    .await
        == 1
}

async fn banned(w: &World, who: &str) -> bool {
    count(
        w,
        &format!("SELECT COUNT(*) FROM server_bans WHERE server = 'club' AND username = '{who}'"),
    )
    .await
        == 1
}

async fn marked(w: &World, key: &str) -> bool {
    count(
        w,
        &format!("SELECT COUNT(*) FROM automation_marks m JOIN automation_jobs j ON j.id = m.job_id WHERE m.key = '{key}' AND j.kind = 'undo'"),
    )
    .await
        == 1
}

async fn undo_runs(w: &World, id: i64) -> Vec<(String, Value)> {
    runs(w, id)
        .await
        .into_iter()
        .filter(|(_, d)| d["job"] == "undo")
        .collect()
}

#[tokio::test]
async fn a_timed_lock_and_slow_mode_are_put_back_unless_someone_changed_them_since() {
    for w in worlds("undo_channel").await {
        mods_also(&w, Perm::ManageChannels as i64).await;
        exec(
            w.db(),
            &format!(
                "UPDATE channels SET slowmode_seconds = 2 WHERE id = {}",
                w.general
            ),
        )
        .await;
        let id = save(
            &w,
            Some("bob"),
            in_general(
                &w,
                "Quiet",
                json!([
                    {"aid": "lt", "type": "lock_channel", "for_seconds": 60},
                    {"aid": "st", "type": "slowmode", "seconds": 5, "for_seconds": 60}
                ]),
            ),
        )
        .await;
        send(&w, "bob", w.general, "calm down").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, w.general).await, (1, 5));
        assert_eq!(last_run(&w, id).await.1["done"], json!(["lt", "st"]));
        let g = w.general;
        assert!(marked(&w, &format!("lock:{g}")).await);
        assert!(marked(&w, &format!("slow:{g}")).await);
        let t = now(w.db()).await;
        assert_eq!(
            count(&w, &format!("SELECT COUNT(*) FROM automation_jobs WHERE kind = 'undo' AND automation_id = {id} AND due_at BETWEEN {} AND {}", t + 50, t + 61)).await,
            2,
            "both are undone a minute after the run"
        );
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0);

        patch(&w, "alice", g, json!({"slowmode_seconds": 5})).await;
        assert!(!marked(&w, &format!("slow:{g}")).await, "alice keeps it");
        due(&w, "undo").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, g).await, (0, 5));
        let undone = undo_runs(&w, id).await;
        assert_eq!(undone.len(), 2);
        assert!(
            undone
                .iter()
                .any(|(o, d)| o == "ok" && d["done"] == json!(["lt"]))
        );
        assert!(undone.iter().any(
            |(o, d)| o == "skipped" && d["skipped"] == json!([{"aid": "st", "why": "changed"}])
        ));
        let (actor, automation, details) = audited(&w, "channel.update").await;
        assert_eq!((actor, automation), (Some(format!("@auto:{id}")), Some(id)));
        assert_eq!(details["automation"]["name"], "Quiet");
        assert_eq!(count(&w, "SELECT COUNT(*) FROM automation_marks").await, 0);
        assert_eq!(
            queue::run_due(&w.state).await.expect("run"),
            0,
            "it runs once"
        );

        send(&w, "bob", g, "calm down").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, g).await, (1, 5));
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "st", "why": "already"}])
        );
        patch(&w, "alice", g, json!({"restrict_send": true})).await;
        due(&w, "undo").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, g).await, (1, 5), "alice's lock stays");
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "lt", "why": "changed"}])
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_softbans_unban_lifts_its_own_ban_and_never_a_moderators_ban_made_since() {
    for w in worlds("undo_softban").await {
        mods_also(&w, Perm::BanMembers as i64).await;
        let id = save(
            &w,
            Some("bob"),
            honeypot(&w, json!([{"aid": "s", "type": "ban", "then_unban": true}])),
        )
        .await;
        send(&w, "carol", w.general, "free stuff").await;
        assert_eq!(run_only(&w, Kind::Event).await, 1);
        assert!(banned(&w, "carol").await && !member(&w, "carol").await);
        assert!(marked(&w, "ban:club:carol").await);
        queue::run_due(&w.state).await.expect("run");
        assert!(
            !banned(&w, "carol").await,
            "the softban lifts its ban at once"
        );
        assert!(!member(&w, "carol").await);
        let (actor, automation, _) = audited(&w, "member.unban").await;
        assert_eq!((actor, automation), (Some(format!("@auto:{id}")), Some(id)));
        let undone = undo_runs(&w, id).await;
        assert_eq!(
            (undone[0].0.as_str(), &undone[0].1["done"]),
            ("ok", &json!(["s"]))
        );

        add_member(w.db(), "club", "carol", 0, 0, 1).await;
        exec(w.db(), "DELETE FROM automation_effects").await;
        send(&w, "carol", w.general, "free stuff again").await;
        assert_eq!(run_only(&w, Kind::Event).await, 1);
        assert!(banned(&w, "carol").await);
        let Json(_) = crate::api::servers::ban_member(
            State(w.state.clone()),
            as_user("alice"),
            Path("club".to_string()),
            Json(crate::api::bans::BanReq::forever("carol")),
        )
        .await
        .expect("alice bans carol");
        assert!(!marked(&w, "ban:club:carol").await);
        queue::run_due(&w.state).await.expect("run");
        assert!(banned(&w, "carol").await, "alice's ban stays");
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "s", "why": "changed"}])
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_temp_role_is_taken_back_unless_a_moderator_gives_it_for_good() {
    for w in worlds("undo_role").await {
        mods_also(&w, Perm::AssignRoles as i64).await;
        let fans = role(&w, "fans").await;
        let id = save(
            &w,
            Some("bob"),
            json!({
                "name": "Trial",
                "trigger": {"type": "member_admitted"},
                "actions": [{"aid": "t", "type": "add_role", "role": fans, "for_seconds": 3600}]
            }),
        )
        .await;
        let admit = |n: usize| Event::new("member_admitted", format!("carol:{n}")).about("carol");
        fire(&w, &admit(0)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(holds(&w, "carol", fans).await);
        let key = format!("role:club:carol:{fans}");
        assert!(marked(&w, &key).await);
        assert_eq!(
            text(w.db(), &format!("SELECT username FROM automation_jobs WHERE kind = 'undo' AND automation_id = {id}")).await.as_deref(),
            Some("carol")
        );
        due(&w, "undo").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(!holds(&w, "carol", fans).await, "the role ends");
        let (actor, _, _) = audited(&w, "role.unassign").await;
        assert_eq!(actor, Some(format!("@auto:{id}")));

        fire(&w, &admit(1)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(holds(&w, "carol", fans).await);
        let Json(_) = crate::api::servers::assign_role(
            State(w.state.clone()),
            as_user("alice"),
            Path(("club".to_string(), fans)),
            Json(read(json!({"username": "carol"}))),
        )
        .await
        .expect("alice gives it for good");
        assert!(!marked(&w, &key).await);
        due(&w, "undo").await;
        queue::run_due(&w.state).await.expect("run");
        assert!(holds(&w, "carol", fans).await, "the role alice gave stays");
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "t", "why": "changed"}])
        );
        w.done().await;
    }
}

#[tokio::test]
async fn undo_jobs_run_once_after_an_outage_whatever_the_switch_status_owner_or_deletion() {
    for w in worlds("undo_outage").await {
        mods_also(&w, Perm::ManageChannels as i64).await;
        let other = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'other', 'text', 1) RETURNING id").await;
        let lock = |name: &str, channel: i64| {
            json!({
                "name": name,
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": channel}]}},
                "actions": [{"aid": "l", "type": "lock_channel", "for_seconds": 600}]
            })
        };
        let kept = save(&w, Some("bob"), lock("Kept", w.general)).await;
        let gone = save(&w, Some("bob"), lock("Gone", other)).await;
        send(&w, "bob", w.general, "lock").await;
        send(&w, "bob", other, "lock").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, w.general).await.0, 1);
        assert_eq!(rules_of(&w, other).await.0, 1);
        exec(
            w.db(),
            &format!("DELETE FROM automations WHERE id = {gone}"),
        )
        .await;
        exec(w.db(), &format!("UPDATE automations SET enabled = 0, status = 'paused_owner', status_detail = 'Its owner is gone' WHERE id = {kept}")).await;
        exec(
            w.db(),
            "UPDATE servers SET automations_paused = 1 WHERE name = 'club'",
        )
        .await;
        exec(
            w.db(),
            "DELETE FROM members WHERE server = 'club' AND username = 'bob'",
        )
        .await;
        switch(&w, "automations", false).await;
        let long_ago = now(w.db()).await - 3 * 86_400;
        exec(
            w.db(),
            &format!("UPDATE automation_jobs SET due_at = {long_ago} WHERE kind = 'undo'"),
        )
        .await;
        let t = now(w.db()).await;
        crate::db::sweep_stale_at(w.db(), &w.state.limits, t)
            .await
            .expect("sweep");
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 2);
        assert_eq!(rules_of(&w, w.general).await.0, 0);
        assert_eq!(rules_of(&w, other).await.0, 0, "its automation was deleted");
        assert_eq!(
            count(&w, &format!("SELECT COUNT(*) FROM audit_log WHERE action = 'channel.update' AND automation_id = {gone} AND details LIKE '%\"Gone\"%'")).await,
            2,
            "the lock and the unlock name the deleted automation"
        );
        let undone = undo_runs(&w, kept).await;
        assert_eq!(undone.len(), 1);
        assert_eq!(undone[0].0, "ok");
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0);
        w.done().await;
    }
}

#[tokio::test]
async fn a_delayed_action_runs_later_with_the_rest_of_the_run_and_its_rights_then() {
    for w in worlds("undo_after").await {
        mods_also(&w, Perm::ManageChannels as i64).await;
        let id = save(
            &w,
            Some("alice"),
            in_general(
                &w,
                "Steps",
                json!([
                    {"aid": "l", "type": "lock_channel"},
                    {"aid": "s", "type": "slowmode", "seconds": 10, "after": 60},
                    {"aid": "u", "type": "unlock_channel", "after": 30},
                    {"aid": "x", "type": "slowmode", "seconds": 20, "after": 120}
                ]),
            ),
        )
        .await;
        send(&w, "bob", w.general, "steps").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, w.general).await, (1, 0));
        let detail = last_run(&w, id).await.1;
        assert_eq!(
            (&detail["done"], &detail["later"]),
            (&json!(["l"]), &json!("s"))
        );
        let t = now(w.db()).await;
        let payload = text(
            w.db(),
            &format!("SELECT payload FROM automation_jobs WHERE kind = 'event' AND automation_id = {id} AND due_at BETWEEN {} AND {}", t + 50, t + 61),
        )
        .await
        .expect("the later job");
        let payload: Value = serde_json::from_str(&payload).expect("json");
        assert_eq!(
            (&payload["from"], &payload["waited"]),
            (&json!("s"), &json!(60))
        );
        assert!(payload["event"]["member"]["name"] == "bob");
        assert_eq!(queue::run_due(&w.state).await.expect("run"), 0);

        due(&w, "event").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, w.general).await, (0, 10));
        let detail = last_run(&w, id).await.1;
        assert_eq!(
            (&detail["done"], &detail["later"]),
            (&json!(["s", "u"]), &json!("x"))
        );

        exec(
            w.db(),
            &format!(
                "UPDATE roles SET perms = perms & ~{} WHERE id = {}",
                Perm::ManageChannels as i64,
                w.mods
            ),
        )
        .await;
        due(&w, "event").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(rules_of(&w, w.general).await, (0, 10));
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "x", "why": "cant_act", "target": "bob"}]),
            "the rights of the member it answers to are read when it runs"
        );
        assert_eq!(count(&w, "SELECT COUNT(*) FROM automation_jobs").await, 0);
        w.done().await;
    }
}

#[tokio::test]
async fn the_sweep_drops_markers_whose_job_is_gone() {
    for w in worlds("undo_sweep").await {
        let id = save(&w, Some("bob"), bouncer("Bouncer")).await;
        let job = int(w.db(), &format!("INSERT INTO automation_jobs(server, automation_id, kind, due_at, created_at) VALUES('club', {id}, 'undo', 1, 1) RETURNING id")).await;
        exec(w.db(), &format!("INSERT INTO automation_marks(key, job_id, automation_id, server, at) VALUES('lock:1', {job}, {id}, 'club', 1), ('lock:2', {}, {id}, 'club', 1)", job + 1000)).await;
        let t = now(w.db()).await;
        crate::db::sweep_stale_at(w.db(), &w.state.limits, t)
            .await
            .expect("sweep");
        assert_eq!(
            text(w.db(), "SELECT key FROM automation_marks")
                .await
                .as_deref(),
            Some("lock:1")
        );
        assert_eq!(count(&w, "SELECT COUNT(*) FROM automation_marks").await, 1);
        w.done().await;
    }
}
