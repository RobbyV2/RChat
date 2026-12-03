use serde_json::{Value, json};

use super::*;

/// The channel's send restriction, slow mode and name.
async fn channel(w: &World, id: i64) -> (i64, i64, String) {
    let r = sqlx::query("SELECT restrict_send, slowmode_seconds, name FROM channels WHERE id = $1")
        .bind(id)
        .fetch_one(w.db())
        .await
        .expect("channel");
    (
        r.try_get(0).expect("send"),
        r.try_get(1).expect("slow"),
        r.try_get(2).expect("name"),
    )
}

fn in_general(w: &World, name: &str, actions: Value) -> Value {
    json!({
        "name": name,
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": actions
    })
}

fn admitted(name: &str, actions: Value) -> Value {
    json!({"name": name, "trigger": {"type": "member_admitted"}, "actions": actions})
}

async fn audits(w: &World, action: &str, id: i64) -> i64 {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM audit_log WHERE server = 'club' AND action = '{action}' AND actor = '@auto:{id}' AND automation_id = {id}"),
    )
    .await
}

/// Fixes the clock of the world at the database's time.
async fn fixed(w: &mut World) {
    w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
}

async fn role(w: &World, name: &str, perms: i64, position: i64) -> i64 {
    int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id")).await
}

async fn holds(w: &World, who: &str, role: i64) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM user_roles WHERE server = 'club' AND username = '{who}' AND role_id = {role}"),
    )
    .await
        == 1
}

fn admit(who: &str, n: usize) -> Event {
    Event::new("member_admitted", format!("{who}:{n}")).about(who)
}

#[tokio::test]
async fn an_automation_locks_slows_and_renames_a_channel_as_itself_within_the_members_rights() {
    for mut w in worlds("auto_channels").await {
        fixed(&mut w).await;
        let id = save(
            &w,
            Some("alice"),
            in_general(
                &w,
                "Quiet",
                json!([
                    {"aid": "l", "type": "lock_channel"},
                    {"aid": "s", "type": "slowmode", "seconds": 30},
                    {"aid": "r", "type": "rename_channel", "channel": w.general, "text": "lobby"},
                    {"aid": "lt", "type": "lock_channel", "for_seconds": 60},
                    {"aid": "st", "type": "slowmode", "seconds": 5, "for_seconds": 60}
                ]),
            ),
        )
        .await;
        send(&w, "bob", w.general, "calm down").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(channel(&w, w.general).await, (0, 0, "general".into()));
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([
                {"aid": "l", "why": "cant_act", "target": "bob"},
                {"aid": "s", "why": "cant_act", "target": "bob"},
                {"aid": "r", "why": "cant_act", "target": "bob"},
                {"aid": "lt", "why": "not_built"},
                {"aid": "st", "why": "not_built"}
            ]),
            "bob can't manage channels"
        );
        mods_also(&w, Perm::ManageChannels as i64).await;
        let mut events = w.state.hub.subscribe();
        send(&w, "bob", w.general, "calm down").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(channel(&w, w.general).await, (1, 30, "lobby".into()));
        let (outcome, detail) = last_run(&w, id).await;
        assert_eq!(
            (outcome.as_str(), &detail["done"]),
            ("ok", &json!(["l", "s", "r"]))
        );
        assert_eq!(audits(&w, "channel.update", id).await, 3);
        let (_, _, details) = audited(&w, "channel.update").await;
        assert_eq!(
            details["automation"],
            json!({"id": id, "name": "Quiet", "owner": "alice"})
        );
        let (mut perms, mut renamed, mut updated) = (0, 0, 0);
        while let Ok(ev) = events.try_recv() {
            match ev {
                WsEvent::ChannelPermsChanged { channel_id, .. } if channel_id == w.general => {
                    perms += 1
                }
                WsEvent::ChannelRenamed { channel, .. } if channel.id == w.general => renamed += 1,
                WsEvent::ChannelUpdated { channel, .. } if channel.id == w.general => updated += 1,
                _ => {}
            }
        }
        assert_eq!((perms, renamed, updated), (1, 1, 2));
        let other = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'other', 'text', 1) RETURNING id").await;
        let hall = save(
            &w,
            Some("alice"),
            json!({
                "name": "Hall",
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": other}]}},
                "actions": [{"aid": "h", "type": "rename_channel", "channel": w.general, "text": "hall"}]
            }),
        )
        .await;
        send(&w, "bob", other, "rename it").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(channel(&w, w.general).await.2, "lobby");
        assert_eq!(
            last_run(&w, hall).await.1["skipped"],
            json!([{"aid": "h", "why": "cap"}]),
            "renamed less than ten minutes ago"
        );
        w.state.clock.advance(exec::RENAME_EVERY + 1);
        send(&w, "bob", other, "rename it").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(channel(&w, w.general).await.2, "hall");
        w.done().await;
    }
}

#[tokio::test]
async fn an_automation_unlocks_a_channel_and_leaves_what_is_already_so() {
    for w in worlds("auto_unlock").await {
        mods_also(&w, Perm::ManageChannels as i64).await;
        exec(
            w.db(),
            &format!(
                "UPDATE channels SET restrict_send = 1, slowmode_seconds = 10 WHERE id = {}",
                w.general
            ),
        )
        .await;
        let id = save(
            &w,
            Some("alice"),
            in_general(
                &w,
                "Open",
                json!([
                    {"aid": "u", "type": "unlock_channel"},
                    {"aid": "s", "type": "slowmode", "seconds": 10}
                ]),
            ),
        )
        .await;
        send(&w, "bob", w.general, "open up").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(channel(&w, w.general).await, (0, 10, "general".into()));
        let detail = last_run(&w, id).await.1;
        assert_eq!(detail["done"], json!(["u"]));
        assert_eq!(detail["skipped"], json!([{"aid": "s", "why": "already"}]));
        assert_eq!(audits(&w, "channel.update", id).await, 1);
        w.done().await;
    }
}

#[tokio::test]
async fn an_automation_gives_and_takes_roles_as_itself() {
    for w in worlds("auto_roles").await {
        let fans = role(&w, "fans", 0, 1).await;
        let give = save(
            &w,
            Some("alice"),
            admitted(
                "Give",
                json!([
                    {"aid": "g", "type": "add_role", "role": fans},
                    {"aid": "t", "type": "add_role", "role": fans, "for_seconds": 60}
                ]),
            ),
        )
        .await;
        let mut events = w.state.hub.subscribe();
        fire(&w, &admit("carol", 0)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(holds(&w, "carol", fans).await);
        let detail = last_run(&w, give).await.1;
        assert_eq!(detail["done"], json!(["g"]));
        assert_eq!(detail["skipped"], json!([{"aid": "t", "why": "not_built"}]));
        assert_eq!(audits(&w, "role.assign", give).await, 1);
        let (_, _, details) = audited(&w, "role.assign").await;
        assert_eq!(details["role"]["id"], json!(fans));
        let mut told = false;
        while let Ok(ev) = events.try_recv() {
            if let WsEvent::MemberRolesChanged {
                username, role_ids, ..
            } = ev
            {
                told |= username == "carol" && role_ids == [fans];
            }
        }
        assert!(told);
        exec(w.db(), "UPDATE automations SET enabled = 0").await;
        let take = save(
            &w,
            Some("alice"),
            admitted(
                "Take",
                json!([{"aid": "x", "type": "remove_role", "role": fans}]),
            ),
        )
        .await;
        fire(&w, &admit("carol", 1)).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(!holds(&w, "carol", fans).await);
        assert_eq!(audits(&w, "role.unassign", take).await, 1);
        fire(&w, &admit("carol", 2)).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            last_run(&w, take).await.1["skipped"],
            json!([{"aid": "x", "why": "already"}])
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_toggle_is_resolved_when_its_job_is_made_and_capped_per_member_and_minute() {
    for mut w in worlds("auto_toggle").await {
        fixed(&mut w).await;
        let fans = role(&w, "fans", 0, 1).await;
        let id = save(
            &w,
            Some("alice"),
            admitted(
                "Toggle",
                json!([{"aid": "t", "type": "toggle_role", "role": fans}]),
            ),
        )
        .await;
        fire(&w, &admit("carol", 0)).await;
        let payload = text(
            w.db(),
            &format!("SELECT payload FROM automation_jobs WHERE automation_id = {id}"),
        )
        .await
        .expect("payload");
        let payload: Value = serde_json::from_str(&payload).expect("json");
        assert_eq!(payload["toggles"], json!({"t": true}));
        exec(
            w.db(),
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'carol', {fans})"
            ),
        )
        .await;
        queue::run_due(&w.state).await.expect("run");
        assert!(holds(&w, "carol", fans).await, "a run never flips it back");
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "t", "why": "already"}])
        );
        let mut changed = 0;
        for n in 1..=11 {
            fire(&w, &admit("carol", n)).await;
            queue::run_due(&w.state).await.expect("run");
            if last_run(&w, id).await.1["done"] == json!(["t"]) {
                changed += 1;
            }
        }
        assert_eq!(changed, 10);
        assert_eq!(
            last_run(&w, id).await.1["skipped"],
            json!([{"aid": "t", "why": "cap"}])
        );
        w.state.clock.advance(60);
        fire(&w, &admit("carol", 12)).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(last_run(&w, id).await.1["done"], json!(["t"]));
        w.done().await;
    }
}

#[tokio::test]
async fn a_role_above_what_its_owner_may_give_now_is_skipped_and_recorded() {
    for w in worlds("auto_role_above").await {
        mods_also(&w, Perm::AssignRoles as i64).await;
        let low = role(&w, "low", 0, 1).await;
        let high = role(&w, "high", 0, 9).await;
        let strong = role(&w, "strong", Perm::ManageServer as i64, 1).await;
        let id = save(
            &w,
            Some("bob"),
            admitted(
                "Grant",
                json!([
                    {"aid": "a", "type": "add_role", "role": low},
                    {"aid": "b", "type": "add_role", "role": high},
                    {"aid": "c", "type": "add_role", "role": strong}
                ]),
            ),
        )
        .await;
        fire(&w, &admit("carol", 0)).await;
        queue::run_due(&w.state).await.expect("run");
        let detail = last_run(&w, id).await.1;
        assert_eq!(detail["done"], json!(["a"]));
        assert_eq!(
            detail["skipped"],
            json!([{"aid": "b", "why": "above"}, {"aid": "c", "why": "above"}])
        );
        assert!(holds(&w, "carol", low).await);
        assert!(!holds(&w, "carol", high).await && !holds(&w, "carol", strong).await);
        w.done().await;
    }
}

#[tokio::test]
async fn a_run_a_member_set_off_gives_only_self_service_roles() {
    for w in worlds("auto_role_self").await {
        let plain = role(&w, "plain", Perm::MentionEveryone as i64, 1).await;
        let kicker = role(&w, "kicker", Perm::Kick as i64, 1).await;
        let id = save(
            &w,
            Some("alice"),
            in_general(
                &w,
                "Keyword",
                json!([
                    {"aid": "p", "type": "add_role", "role": plain},
                    {"aid": "k", "type": "add_role", "role": kicker}
                ]),
            ),
        )
        .await;
        send(&w, "carol", w.general, "give me roles").await;
        queue::run_due(&w.state).await.expect("run");
        let detail = last_run(&w, id).await.1;
        assert_eq!(detail["done"], json!(["p"]));
        assert_eq!(
            detail["skipped"],
            json!([{"aid": "k", "why": "cant_act", "target": "carol"}])
        );
        assert!(holds(&w, "carol", plain).await && !holds(&w, "carol", kicker).await);
        w.done().await;
    }
}

async fn join(w: &World, who: &str) -> Result<(), crate::api::ApiError> {
    use axum::extract::{Path, State};
    crate::db::NewUser::plain(who).add(w.db()).await;
    crate::api::servers::join_server(
        State(w.state.clone()),
        as_user(who),
        Path("club".to_string()),
        None,
    )
    .await
    .map(|_| ())
}

async fn gate(w: &World, who: &str) -> (i64, i64) {
    let r = sqlx::query("SELECT m.gate, COALESCE(o.approval_required, 0) FROM members m LEFT JOIN member_onboarding o ON o.server = m.server AND o.username = m.username WHERE m.server = 'club' AND m.username = $1")
        .bind(who)
        .fetch_one(w.db())
        .await
        .expect("member");
    (r.try_get(0).expect("gate"), r.try_get(1).expect("latch"))
}

#[tokio::test]
async fn a_burst_of_joins_pauses_joins_and_latches_approval_on_who_joins_in_the_window() {
    for mut w in worlds("auto_raid_preset").await {
        fixed(&mut w).await;
        let t = w.state.clock.unix();
        let _ = crate::api::onboarding::put_onboarding(
            axum::extract::State(w.state.clone()),
            as_user("alice"),
            axum::extract::Path("club".to_string()),
            axum::Json(rchat_automation::onboarding::Onboarding {
                enabled: true,
                ..Default::default()
            }),
        )
        .await
        .expect("onboarding");
        let preset = rchat_automation::presets::gallery()
            .iter()
            .find(|p| p.id == "raid_protection")
            .expect("preset");
        let mut body = serde_json::to_value(&preset.automations[0]).expect("body");
        body["enabled"] = json!(true);
        body["actions"][2]["channel"] = json!(w.general);
        let id = save(&w, Some("alice"), body).await;
        for i in 0..11 {
            join(&w, &format!("raider{i}")).await.expect("joins");
            queue::run_due(&w.state).await.expect("run");
        }
        queue::run_due(&w.state).await.expect("run");
        let detail = last_run(&w, id).await.1;
        assert_eq!(detail["done"], json!(["a1", "a2"]), "{detail}");
        assert_eq!(
            detail["skipped"],
            json!([{"aid": "a3", "why": "not_built"}])
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT joins_paused_until FROM servers WHERE name = 'club'"
            )
            .await,
            t + 15 * 60
        );
        assert_eq!(
            int(w.db(), "SELECT raid_until FROM servers WHERE name = 'club'").await,
            t + 60 * 60
        );
        assert_eq!(audits(&w, "access.invites_pause", id).await, 1);
        assert_eq!(audits(&w, "server.approval_window", id).await, 1);
        assert_eq!(gate(&w, "raider0").await, (0, 0));
        let refused = join(&w, "late").await.expect_err("paused");
        assert_eq!(refused.status().as_u16(), 403);
        w.state.clock.advance(16 * 60);
        join(&w, "after").await.expect("joins once the pause ends");
        assert_eq!(gate(&w, "after").await, (1, 1), "waits for approval");
        exec(
            w.db(),
            &format!(
                "UPDATE servers SET raid_until = {} WHERE name = 'club'",
                t - 1
            ),
        )
        .await;
        join(&w, "later").await.expect("joins");
        assert_eq!(gate(&w, "later").await, (0, 0));
        w.done().await;
    }
}
