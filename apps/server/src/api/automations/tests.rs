use axum::http::StatusCode;
use serde_json::{Value, json};

use super::*;
use crate::api::access::perms::Perm;
use crate::api::test_util::{add_member, each_db, mem_user, profanity_on};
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

struct World {
    state: AppState,
    general: i64,
    hidden: i64,
    artists: i64,
}

/// Club, made by alice: alice is an admin; bob manages automations, kicks and deletes messages;
/// carol only manages automations; dave also holds Delete server; erin is a plain member. All
/// three managers may assign roles.
/// `hidden` is a text channel only admins view. Vault is a password server alice alone is in.
async fn world(state: AppState) -> World {
    let db = &state.db;
    exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)").await;
    exec(db, "INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES('vault', 'Vault', 'alice', 'hash', 1)").await;
    for name in ["alice", "bob", "carol", "dave", "erin", "frank"] {
        crate::db::NewUser::plain(name).add(db).await;
    }
    add_member(db, "club", "alice", 1, 0, 1).await;
    for name in ["bob", "carol", "dave", "erin"] {
        add_member(db, "club", name, 0, 0, 1).await;
    }
    add_member(db, "vault", "alice", 1, 0, 1).await;
    let general = int(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 1) RETURNING id").await;
    let hidden = int(db, "INSERT INTO channels(server, name, kind, restrict_view, created_at) VALUES('club', 'staff', 'text', 1, 1) RETURNING id").await;
    let role = |name: &str, perms: i64, position: i64| {
        format!(
            "INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id"
        )
    };
    let auto = Perm::ManageAutomations as i64;
    let assign = Perm::AssignRoles as i64;
    let mods = int(
        db,
        &role(
            "mods",
            auto | assign | Perm::Kick as i64 | Perm::DeleteMessages as i64,
            9,
        ),
    )
    .await;
    let builders = int(db, &role("builders", auto | assign, 8)).await;
    let owners = int(
        db,
        &role("owners", auto | assign | Perm::DeleteServer as i64, 7),
    )
    .await;
    let artists = int(db, &role("artists", 0, 1)).await;
    for (who, id) in [("bob", mods), ("carol", builders), ("dave", owners)] {
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', '{who}', {id})"
            ),
        )
        .await;
    }
    World {
        state,
        general,
        hidden,
        artists,
    }
}

fn body(v: Value) -> Automation {
    serde_json::from_value(v).expect("automation")
}

fn welcome(w: &World) -> Automation {
    body(json!({
        "name": "Welcome",
        "trigger": {"type": "member_admitted"},
        "actions": [
            {"aid": "a", "type": "send_message", "channel": {"channel": w.general}, "text": "Hi"},
            {"aid": "b", "type": "add_role", "role": w.artists}
        ]
    }))
}

fn kicker() -> Automation {
    body(json!({
        "name": "Bouncer",
        "trigger": {"type": "message_sent", "guard": true},
        "conditions": [{"type": "keywords", "list": ["spam"]}],
        "actions": [{"aid": "a", "type": "block"}, {"aid": "k", "type": "kick"}]
    }))
}

fn locked(mut a: Automation) -> Automation {
    a.options.locked = true;
    a
}

async fn create_as(
    w: &World,
    who: &str,
    server: &str,
    a: Automation,
) -> Result<ServerAutomation, ApiError> {
    create_automation(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(server.to_string()),
        Json(NewAutomation { body: a }),
    )
    .await
    .map(|Json(a)| a)
}

async fn list_as(w: &World, who: &str, server: &str) -> Result<ServerAutomations, ApiError> {
    list_automations(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(server.to_string()),
    )
    .await
    .map(|Json(a)| a)
}

async fn get_as(w: &World, who: &str, id: i64) -> Result<ServerAutomation, ApiError> {
    get_automation(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(("club".to_string(), id)),
    )
    .await
    .map(|Json(a)| a)
}

async fn patch_as(
    w: &World,
    who: &str,
    id: i64,
    enabled: Option<bool>,
    a: Option<Automation>,
) -> Result<ServerAutomation, ApiError> {
    update_automation(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(("club".to_string(), id)),
        Json(AutomationChange { enabled, body: a }),
    )
    .await
    .map(|Json(a)| a)
}

async fn delete_as(w: &World, who: &str, id: i64) -> Result<(), ApiError> {
    delete_automation(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(("club".to_string(), id)),
    )
    .await
    .map(|_| ())
}

async fn take_as(w: &World, who: &str, id: i64) -> Result<ServerAutomation, ApiError> {
    take_over_automation(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(("club".to_string(), id)),
    )
    .await
    .map(|Json(a)| a)
}

async fn pause_as(w: &World, who: &str, paused: bool) -> Result<ServerAutomations, ApiError> {
    pause_automations(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path("club".to_string()),
        Json(PauseAutomations { paused }),
    )
    .await
    .map(|Json(a)| a)
}

fn refusal(e: ApiError) -> (StatusCode, String, Option<String>, Vec<(String, String)>) {
    let ApiError(code, error, reason) = e;
    let reason = reason.map(|r| *r);
    (
        code,
        error,
        reason.as_ref().and_then(|r| r.control.clone()),
        reason
            .and_then(|r| r.problems)
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.path, p.reason))
            .collect(),
    )
}

fn denied(e: ApiError) -> (StatusCode, String) {
    let (code, error, _, _) = refusal(e);
    (code, error)
}

#[tokio::test]
async fn managers_create_read_change_and_delete_automations_and_each_write_is_counted_audited_and_sent()
 {
    for (state, _db) in each_db("automations_crud").await {
        let w = world(state).await;
        let db = &w.state.db;
        let mut rx = w.state.hub.subscribe();
        let made = create_as(&w, "carol", "club", welcome(&w))
            .await
            .expect("carol saves");
        assert_eq!(
            (
                made.name.as_str(),
                made.enabled,
                made.owner.as_deref(),
                made.status.as_str()
            ),
            ("Welcome", true, Some("carol"), "ok")
        );
        assert_eq!(made.created_by.as_deref(), Some("carol"));
        assert_eq!(made.kit, None);
        assert_eq!(
            int(
                db,
                &format!("SELECT events FROM automations WHERE id = {}", made.id)
            )
            .await,
            i64::from(validate::event_bit("member_admitted").expect("bit"))
        );
        let all = list_as(&w, "bob", "club").await.expect("bob lists");
        assert_eq!(
            (all.paused, all.version, all.automations.len()),
            (false, 1, 1)
        );
        assert_eq!(
            get_as(&w, "bob", made.id).await.expect("read").body,
            welcome(&w)
        );
        let mut renamed = welcome(&w);
        renamed.name = "Hello".into();
        let changed = patch_as(&w, "bob", made.id, None, Some(renamed))
            .await
            .expect("bob edits");
        assert_eq!(
            (
                changed.name.as_str(),
                changed.owner.as_deref(),
                changed.updated_by.as_deref()
            ),
            ("Hello", Some("bob"), Some("bob")),
            "a new body makes its saver the owner"
        );
        let off = patch_as(&w, "carol", made.id, Some(false), None)
            .await
            .expect("off");
        assert_eq!(
            (off.enabled, off.body.enabled, off.owner.as_deref()),
            (false, false, Some("bob"))
        );
        delete_as(&w, "carol", made.id).await.expect("deleted");
        assert_eq!(list_as(&w, "carol", "club").await.expect("list").version, 4);
        assert_eq!(int(db, "SELECT COUNT(*) FROM automations").await, 0);
        let gone = get_as(&w, "carol", made.id).await.err().expect("gone");
        assert_eq!(denied(gone), (StatusCode::NOT_FOUND, UNKNOWN.to_string()));
        let rows = sqlx::query("SELECT action, automation_id, target_name, actor FROM audit_log WHERE server = 'club' ORDER BY id")
            .fetch_all(db)
            .await
            .expect("audit");
        type Row = (String, Option<i64>, Option<String>, Option<String>);
        let got: Vec<Row> = rows
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("action"),
                    r.try_get(1).expect("automation"),
                    r.try_get(2).expect("name"),
                    r.try_get(3).expect("actor"),
                )
            })
            .collect();
        let entry = |action: &str, name: &str, actor: &str| {
            (
                action.to_string(),
                Some(made.id),
                Some(name.to_string()),
                Some(actor.to_string()),
            )
        };
        assert_eq!(
            got,
            [
                entry("server.automation_create", "Welcome", "carol"),
                entry("server.automation_update", "Hello", "bob"),
                entry("server.automation_update", "Hello", "carol"),
                entry("server.automation_delete", "Hello", "carol"),
            ]
        );
        let details: String = sqlx::query("SELECT details FROM audit_log WHERE action = 'server.automation_update' ORDER BY id LIMIT 1")
            .fetch_one(db)
            .await
            .expect("details")
            .try_get(0)
            .expect("text");
        assert!(details.contains(r#""field":"name""#), "{details}");
        let mut versions = Vec::new();
        let mut commands = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                WsEvent::AutomationsChanged { server, version } => {
                    assert_eq!(server, "club");
                    versions.push(version);
                }
                WsEvent::CommandsChanged { server, version } => {
                    assert_eq!(server, "club");
                    commands.push(version);
                }
                _ => {}
            }
        }
        assert_eq!(versions, [1, 2, 3, 4]);
        assert_eq!(commands, versions);
        assert_eq!(
            serde_json::to_value(WsEvent::AutomationsChanged {
                server: "club".into(),
                version: 4,
            })
            .expect("json"),
            json!({"type": "automations_changed", "server": "club", "version": 4})
        );
    }
}

#[tokio::test]
async fn a_save_lists_its_problems_and_refuses_what_no_server_runs() {
    for (state, _db) in each_db("automations_problems").await {
        let w = world(state).await;
        let db = &w.state.db;
        let bad = body(json!({
            "name": "Mixed",
            "trigger": {"type": "counter_reached", "counter": "xp", "value": 3},
            "actions": [
                {"aid": "a", "type": "send_message", "channel": {"channel": w.hidden}, "text": "Hi"},
                {"aid": "b", "type": "add_role", "role": 99999},
                {"aid": "c", "type": "kick"},
                {"aid": "d", "type": "counter_add", "name": "xp", "amount": {"fixed": 1}}
            ]
        }));
        let e = create_as(&w, "carol", "club", bad)
            .await
            .err()
            .expect("refused");
        let (code, error, _, problems) = refusal(e);
        assert_eq!(
            (code, error.as_str()),
            (
                StatusCode::BAD_REQUEST,
                "Fix the problems in the automation"
            )
        );
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(p, r)| (p.to_string(), r.to_string()))
                .collect()
        };
        assert_eq!(
            problems,
            pairs(&[
                ("actions.0.channel", "unknown_channel"),
                ("actions.1.role", "unknown_role"),
                ("actions.2", "missing_permission"),
            ])
        );
        profanity_on(db).await;
        let mut rude = welcome(&w);
        rude.name = "shit list".into();
        let (_, _, _, problems) = refusal(
            create_as(&w, "carol", "club", rude)
                .await
                .err()
                .expect("rude"),
        );
        assert_eq!(problems, pairs(&[("name", "blocked")]));
        assert_eq!(int(db, "SELECT COUNT(*) FROM automations").await, 0);
        let mut capped = w.state.clone();
        let mut limits = (*capped.limits).clone();
        limits.automations_per_server = 1;
        capped.limits = std::sync::Arc::new(limits);
        let w = World { state: capped, ..w };
        create_as(&w, "carol", "club", welcome(&w))
            .await
            .expect("first");
        let (code, _, control, _) = refusal(
            create_as(&w, "carol", "club", welcome(&w))
                .await
                .err()
                .expect("full"),
        );
        assert_eq!(
            (code, control.as_deref()),
            (StatusCode::BAD_REQUEST, Some("automations_per_server"))
        );
    }
}

#[tokio::test]
async fn turning_off_deleting_and_taking_over_need_what_the_automation_uses() {
    for (state, _db) in each_db("automations_needs").await {
        let w = world(state).await;
        let made = create_as(&w, "bob", "club", kicker())
            .await
            .expect("bob kicks");
        let needs = |e: ApiError| denied(e) == (StatusCode::FORBIDDEN, NEEDS.to_string());
        assert!(needs(
            patch_as(&w, "carol", made.id, Some(false), None)
                .await
                .err()
                .expect("off")
        ));
        assert!(needs(
            delete_as(&w, "carol", made.id).await.expect_err("delete")
        ));
        assert!(needs(
            take_as(&w, "carol", made.id).await.err().expect("take")
        ));
        let (code, _, control, _) = refusal(list_as(&w, "erin", "club").await.err().expect("erin"));
        assert_eq!(
            (code, control.as_deref()),
            (StatusCode::FORBIDDEN, Some("ManageAutomations"))
        );
        exec(
            &w.state.db,
            &format!(
                "UPDATE automations SET status = 'paused_owner', status_detail = 'x' WHERE id = {}",
                made.id
            ),
        )
        .await;
        let taken = take_as(&w, "alice", made.id)
            .await
            .expect("alice takes over");
        assert_eq!(
            (
                taken.owner.as_deref(),
                taken.status.as_str(),
                taken.status_detail
            ),
            (Some("alice"), "ok", None)
        );
        assert_eq!(
            int(&w.state.db, "SELECT COUNT(*) FROM audit_log WHERE action = 'server.automation_takeover' AND automation_id IS NOT NULL").await,
            1
        );
        patch_as(&w, "bob", made.id, Some(false), None)
            .await
            .expect("bob turns it off");
        delete_as(&w, "bob", made.id).await.expect("bob deletes it");
    }
}

#[tokio::test]
async fn only_the_creator_changes_a_locked_automation_and_without_one_delete_server_holders() {
    for (state, _db) in each_db("automations_locked").await {
        let w = world(state).await;
        let creator_only =
            |e: ApiError| denied(e) == (StatusCode::FORBIDDEN, CREATOR_ONLY.to_string());
        assert!(creator_only(
            create_as(&w, "bob", "club", locked(kicker()))
                .await
                .err()
                .expect("bob")
        ));
        let made = create_as(&w, "alice", "club", locked(kicker()))
            .await
            .expect("the creator locks");
        assert!(creator_only(
            patch_as(&w, "bob", made.id, Some(false), None)
                .await
                .err()
                .expect("off")
        ));
        assert!(creator_only(
            patch_as(&w, "bob", made.id, None, Some(kicker()))
                .await
                .err()
                .expect("unlock")
        ));
        assert!(creator_only(
            delete_as(&w, "bob", made.id).await.expect_err("delete")
        ));
        assert!(creator_only(
            take_as(&w, "bob", made.id).await.err().expect("take")
        ));
        assert!(creator_only(
            take_as(&w, "dave", made.id)
                .await
                .err()
                .expect("dave while alice made it")
        ));
        let open = create_as(&w, "bob", "club", kicker()).await.expect("open");
        assert!(creator_only(
            patch_as(&w, "bob", open.id, None, Some(locked(kicker())))
                .await
                .err()
                .expect("lock")
        ));
        exec(
            &w.state.db,
            "UPDATE servers SET creator = NULL WHERE name = 'club'",
        )
        .await;
        assert!(creator_only(
            patch_as(&w, "bob", made.id, Some(false), None)
                .await
                .err()
                .expect("bob still")
        ));
        let mut dave = locked(welcome(&w));
        dave.name = "Dave's".into();
        patch_as(&w, "dave", made.id, None, Some(dave))
            .await
            .expect("dave holds Delete server");
        patch_as(&w, "alice", made.id, Some(false), None)
            .await
            .expect("an admin holds it too");
        let paused = pause_as(&w, "bob", true).await.expect("pause all");
        assert!(paused.paused);
        assert!(
            paused.automations.iter().any(|a| a.body.options.locked),
            "a locked automation is listed while all are paused; it keeps running"
        );
    }
}

#[tokio::test]
async fn pause_all_is_a_switch_that_is_counted_audited_and_sent() {
    for (state, _db) in each_db("automations_pause").await {
        let w = world(state).await;
        let db = &w.state.db;
        let mut rx = w.state.hub.subscribe();
        let on = pause_as(&w, "carol", true).await.expect("paused");
        assert_eq!((on.paused, on.version), (true, 1));
        assert_eq!(
            int(
                db,
                "SELECT automations_paused FROM servers WHERE name = 'club'"
            )
            .await,
            1
        );
        let off = pause_as(&w, "carol", false).await.expect("resumed");
        assert_eq!((off.paused, off.version), (false, 2));
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM audit_log WHERE action = 'server.automations_pause' AND automation_id IS NULL").await,
            2
        );
        let mut versions = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let WsEvent::AutomationsChanged { version, .. } = ev {
                versions.push(version);
            }
        }
        assert_eq!(versions, [1, 2]);
        let (code, _, control, _) = refusal(pause_as(&w, "erin", true).await.err().expect("erin"));
        assert_eq!(
            (code, control.as_deref()),
            (StatusCode::FORBIDDEN, Some("ManageAutomations"))
        );
    }
}

#[tokio::test]
async fn people_outside_get_the_same_404_and_the_site_switch_off_answers_404() {
    for (state, _db) in each_db("automations_outside").await {
        let w = world(state).await;
        made_and_kept(&w).await;
        for who in ["frank", "erin"] {
            let vault = list_as(&w, who, "vault").await.err().expect("vault");
            let missing = list_as(&w, who, "nowhere").await.err().expect("missing");
            assert_eq!(vault.0, StatusCode::NOT_FOUND, "{who}");
            assert_eq!(
                (vault.0, vault.1, vault.2),
                (missing.0, missing.1, missing.2),
                "{who}"
            );
            let vault = create_as(&w, who, "vault", welcome(&w))
                .await
                .err()
                .expect("vault");
            assert_eq!(vault.0, StatusCode::NOT_FOUND, "{who}");
            assert_eq!(vault.2, None, "{who}: a denial names no reason");
        }
        let builtin = list_as(&w, "alice", "rchat").await.err().expect("built-in");
        assert_ne!(builtin.0, StatusCode::OK);
        exec(
            &w.state.db,
            "UPDATE settings SET value = '0' WHERE key = 'automations'",
        )
        .await;
        crate::api::Settings::forget(&w.state.db);
        for refused in [
            list_as(&w, "alice", "club").await.err(),
            create_as(&w, "alice", "club", welcome(&w)).await.err(),
            pause_as(&w, "alice", true).await.err(),
        ] {
            let (code, _, control, _) = refusal(refused.expect("refused"));
            assert_eq!(
                (code, control.as_deref()),
                (StatusCode::NOT_FOUND, Some("automations"))
            );
        }
        exec(
            &w.state.db,
            "UPDATE settings SET value = '1' WHERE key = 'automations'",
        )
        .await;
        crate::api::Settings::forget(&w.state.db);
        assert_eq!(
            list_as(&w, "alice", "club")
                .await
                .expect("back")
                .automations
                .len(),
            1
        );
    }
}

async fn made_and_kept(w: &World) {
    create_as(w, "carol", "club", welcome(w))
        .await
        .expect("saved");
}

#[tokio::test]
async fn a_deleted_account_leaves_its_automations_without_an_owner_and_paused() {
    for (state, _db) in each_db("automations_deleted_owner").await {
        let w = world(state).await;
        let made = create_as(&w, "carol", "club", welcome(&w))
            .await
            .expect("saved");
        let other = create_as(&w, "bob", "club", kicker()).await.expect("bob's");
        let _ = crate::api::admin::delete_user(
            State(w.state.clone()),
            Authed(mem_user("root", true)),
            Path("carol".to_string()),
        )
        .await
        .expect("deleted");
        let row = get_as(&w, "bob", made.id).await.expect("kept");
        assert_eq!(
            (
                row.owner,
                row.status.as_str(),
                row.created_by,
                row.updated_by
            ),
            (None, "paused_owner", None, None)
        );
        let kept = get_as(&w, "bob", other.id).await.expect("bob's");
        assert_eq!(
            (kept.owner.as_deref(), kept.status.as_str()),
            (Some("bob"), "ok")
        );
        assert_eq!(list_as(&w, "bob", "club").await.expect("list").version, 3);
    }
}

#[tokio::test]
async fn distinct_counters_are_bounded_across_docs_including_nested_conditions() {
    for (state, _db) in each_db("automations_counter_cap").await {
        let w = world(state).await;
        let actions = (0..10).map(|i| json!({"aid":format!("a{i}"), "type":"counter_set","name":format!("p{i}"),"value":0})).collect::<Vec<_>>();
        let full = body(
            json!({"name":"Counters", "trigger":{"type":"member_admitted"}, "actions":actions}),
        );
        let saved = create_as(&w, "alice", "club", full.clone())
            .await
            .expect("at cap");
        patch_as(&w, "alice", saved.id, None, Some(full))
            .await
            .expect("editing an existing name");
        let eleventh = body(
            json!({"name":"Overflow", "trigger":{"type":"member_admitted"},
            "conditions":[{"type":"not","of":{"type":"counter","name":"another","at_least":2}}],
            "actions":[{"aid":"a","type":"notify","text":"Hi"}]}),
        );
        let error = create_as(&w, "alice", "club", eleventh)
            .await
            .err()
            .expect("past cap");
        assert_eq!(refusal(error).0, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn leaderboard_pages_visible_members_and_keeps_private_rank_and_counters() {
    use super::leaderboard::{
        LeaderboardHidden, LeaderboardQuery, get_leaderboard, member_counters,
        set_leaderboard_hidden,
    };
    for (state, _db) in each_db("automations_leaderboard").await {
        let w = world(state).await;
        let db = &w.state.db;
        let read = |who: &str, counter: &str, cursor: Option<String>| {
            get_leaderboard(
                State(w.state.clone()),
                Authed(mem_user(who, false)),
                Path("club".into()),
                axum::extract::Query(LeaderboardQuery {
                    counter: Some(counter.into()),
                    cursor,
                }),
            )
        };
        let hide = |hidden| {
            set_leaderboard_hidden(
                State(w.state.clone()),
                Authed(mem_user("erin", false)),
                Path("club".into()),
                Json(LeaderboardHidden { hidden }),
            )
        };
        let private = |who: &str| {
            member_counters(
                State(w.state.clone()),
                Authed(mem_user(who, false)),
                Path(("club".into(), "erin".into())),
            )
        };
        let _ = hide(true).await.expect("opt out before earning points");
        assert!(read("erin", "xp", None).await.expect("hidden").0.hidden);
        let now = crate::db::now();
        exec(
            db,
            &format!(
                "INSERT INTO automation_counters(server,name,target,value,window_hits,updated_at)
            VALUES('club','xp','erin',100,'[]',1),('club','strikes','erin',2,'[1,{now}]',1),
            ('club','xp','dave',999,'[]',1),('club','xp','frank',1000,'[]',1)"
            ),
        )
        .await;
        exec(
            db,
            "UPDATE members SET gate=1 WHERE server='club' AND username='dave'",
        )
        .await;
        for i in 0..50 {
            let name = format!("player{i:02}");
            crate::db::NewUser::plain(&name).add(db).await;
            add_member(db, "club", &name, 0, 0, 1).await;
            exec(
                db,
                &format!(
                    "INSERT INTO automation_counters(server,name,target,value,updated_at)
                VALUES('club','xp','{name}',255,1)"
                ),
            )
            .await;
        }
        let first = read("erin", "xp", None).await.expect("own hidden rank").0;
        assert_eq!(first.counters, ["xp"]);
        assert_eq!(first.entries.len(), 50);
        assert_eq!(first.entries[0].username, "player00");
        assert_eq!(first.entries[49].username, "player49");
        assert_eq!(first.entries[49].level, Some(2));
        assert_eq!(first.me.expect("my rank").rank, 51);
        assert!(first.next.is_none());
        assert!(
            read("alice", "xp", None)
                .await
                .expect("hidden for everyone")
                .0
                .next
                .is_none()
        );
        assert!(read("erin", "strikes", None).await.is_err());
        assert!(read("frank", "xp", None).await.is_err());
        assert!(private("erin").await.is_err());
        let rows = private("bob").await.expect("manager").0;
        assert_eq!(rows.len(), 2);
        assert_eq!((&*rows[0].name, rows[0].value), ("strikes", 1));
        let _ = hide(false).await.expect("back in");
        let page = read("erin", "xp", None).await.expect("first page").0;
        assert_eq!(page.me.expect("my rank").rank, 51);
        assert!(page.next.is_some());
        assert!(read("erin", "rep", page.next.clone()).await.is_err());
        let last = read("erin", "xp", page.next).await.expect("second page").0;
        assert_eq!(last.entries.len(), 1);
        assert_eq!(
            (&*last.entries[0].username, last.entries[0].rank),
            ("erin", 51)
        );
        assert!(last.next.is_none());
    }
}

#[tokio::test]
async fn staff_safety_is_creator_only_even_without_a_lock() {
    for (state, _db) in each_db("staff_safety_creator").await {
        let w = world(state).await;
        exec(
            &w.state.db,
            "UPDATE members SET is_admin = 1 WHERE server = 'club' AND username = 'bob'",
        )
        .await;
        let rule = || {
            serde_json::from_value::<Automation>(json!({
            "name": "Safety",
            "trigger": {"type":"staff_action_rate","actions":["member.kick"],"count":3,"minutes":2},
            "actions":[{"aid":"q","type":"quarantine"}]
        })).unwrap()
        };
        let only =
            |e: ApiError| assert_eq!(denied(e), (StatusCode::FORBIDDEN, CREATOR_ONLY.to_string()));
        only(
            create_as(&w, "bob", "club", rule())
                .await
                .err()
                .expect("create denied"),
        );
        let made = create_as(&w, "alice", "club", rule())
            .await
            .expect("creator saves");
        assert_eq!(made.owner.as_deref(), Some("alice"));
        only(
            patch_as(&w, "bob", made.id, Some(false), None)
                .await
                .err()
                .expect("switch denied"),
        );
        only(
            patch_as(&w, "bob", made.id, None, Some(kicker()))
                .await
                .err()
                .expect("edit denied"),
        );
        only(
            take_as(&w, "bob", made.id)
                .await
                .err()
                .expect("takeover denied"),
        );
        only(
            delete_as(&w, "bob", made.id)
                .await
                .expect_err("deletion denied"),
        );
        let normal = create_as(&w, "bob", "club", kicker())
            .await
            .expect("ordinary rule");
        only(
            patch_as(&w, "bob", normal.id, None, Some(rule()))
                .await
                .err()
                .expect("conversion denied"),
        );
    }
}

#[tokio::test]
async fn permissions_for_an_unlocked_rule_expire_on_a_concurrent_replacement() {
    for (state, _db) in each_db("automations_stale").await {
        let w = world(state).await;
        let made = create_as(&w, "alice", "club", kicker()).await.unwrap();
        let db = &w.state.db;
        let user = mem_user("bob", false);
        let access = server(&w.state, &user, "club").await.unwrap();
        let switches = access.switches(&Settings::cached(db).await);
        let on = switches.on::<Switch>().unwrap();
        let manage = access.grant::<grants::ManageAutomations>(db).await.unwrap();
        let before = one_of(db, &on, "club", made.id).await.unwrap();
        let held = covers(db, &access, &user, &before.row.body).await.unwrap();
        patch_as(&w, "alice", made.id, None, Some(locked(kicker())))
            .await
            .unwrap();
        let result = own(&w.state, &on, &manage, None, &held, before).await;
        assert_eq!(result.err().unwrap().0, StatusCode::CONFLICT);
        let current = get_as(&w, "alice", made.id).await.unwrap();
        assert_eq!(current.owner.as_deref(), Some("alice"));
        assert!(current.body.options.locked);
    }
}

#[tokio::test]
async fn moderation_notes_are_private_bounded_and_a_warning_notifies_once() {
    use crate::api::member_notes::*;
    for (state, _db) in each_db("member_notes").await {
        let w = world(state).await;
        let db = &w.state.db;
        let state = || State(w.state.clone());
        let who = |name| Authed(mem_user(name, false));
        let target = || Path(("club".into(), "erin".into()));
        let note = |note| Json(MemberNoteReq { note });
        for name in ["carol", "erin"] {
            assert_eq!(
                list_member_notes(state(), who(name), target())
                    .await
                    .err()
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
            assert!(
                add_member_note(state(), who(name), target(), note("private".into()))
                    .await
                    .is_err()
            );
            assert!(
                warn_member(
                    state(),
                    who(name),
                    target(),
                    Json(WarnMemberReq {
                        reason: "spam".into()
                    })
                )
                .await
                .is_err()
            );
        }
        for text in ["  ".to_string(), "🍎".repeat(1001)] {
            assert!(
                add_member_note(state(), who("bob"), target(), note(text))
                    .await
                    .is_err()
            );
        }
        let Json(made) = add_member_note(state(), who("bob"), target(), note("🍎".repeat(1000)))
            .await
            .unwrap();
        let Json(notes) = list_member_notes(state(), who("alice"), target())
            .await
            .unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].note, made.note);
        assert_eq!(notes[0].author.as_deref(), Some("bob"));
        let remove = |target: &str| Path(("club".into(), target.to_string(), made.id));
        assert!(
            delete_member_note(state(), who("bob"), remove("dave"))
                .await
                .is_err()
        );
        assert!(
            delete_member_note(state(), who("erin"), remove("erin"))
                .await
                .is_err()
        );
        let _ = delete_member_note(state(), who("alice"), remove("erin"))
            .await
            .unwrap();
        assert_eq!(int(db, "SELECT COUNT(*) FROM member_notes").await, 0);
        let mut tx = db.begin().await.unwrap();
        for _ in 0..100 {
            sqlx::query("INSERT INTO member_notes(server,username,note,created_at) VALUES('club','erin','memo',1)").execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        assert!(
            add_member_note(state(), who("alice"), target(), note("one too many".into()))
                .await
                .is_err()
        );
        let warn = || {
            Json(WarnMemberReq {
                reason: "  flooding  ".into(),
            })
        };
        assert!(
            warn_member(
                state(),
                who("bob"),
                Path(("club".into(), "alice".into())),
                warn()
            )
            .await
            .is_err()
        );
        assert!(
            warn_member(
                state(),
                who("bob"),
                Path(("club".into(), "frank".into())),
                warn()
            )
            .await
            .is_err()
        );
        let _ = warn_member(state(), who("bob"), target(), warn())
            .await
            .unwrap();
        assert_eq!(int(db,"SELECT COUNT(*) FROM notices WHERE kind='warning' AND username='erin' AND text='You got a warning in Club: flooding'").await,1);
        assert_eq!(int(db,"SELECT COUNT(*) FROM audit_log WHERE action='member.warn' AND actor='bob' AND target_name='erin'").await,1);
        assert_eq!(int(db,"SELECT value FROM automation_counters WHERE server='club' AND name='warnings' AND target='erin'").await,1);
    }
}
