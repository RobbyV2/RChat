use axum::http::StatusCode;
use rchat_automation::onboarding::{Choice, Pick, Question, Rule, Rules, When};
use serde_json::json;

use super::*;
use crate::api::access::perms::Perm;
use crate::api::test_util::{add_member, done, mem_user, profanity_on, temp_state};

async fn exec(db: &Db, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(db)
        .await
        .expect(sql);
}

async fn id_of(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .expect(sql)
        .try_get(0)
        .expect("id")
}

struct World {
    state: AppState,
    path: std::path::PathBuf,
    general: i64,
    elsewhere: i64,
    voice: i64,
    plain: i64,
    pingers: i64,
    mods: i64,
    beyond: i64,
}

/// Club: alice is an admin, bob manages automations and channels, carol only automations,
/// dave only channels, erin is a plain member. `beyond` holds no permission, but its rule in
/// `general` gives Manage messages there. `elsewhere` is a text channel of another server.
async fn world(tag: &str) -> World {
    let (state, path) = temp_state(tag).await;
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
    let channel = |name: &str, kind: &str| {
        format!(
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', '{name}', '{kind}', 1) RETURNING id"
        )
    };
    let general = id_of(db, &channel("general", "text")).await;
    exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('other', 'Other', 'alice', 1)").await;
    let elsewhere = id_of(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('other', 'general', 'text', 1) RETURNING id").await;
    let voice = id_of(db, &channel("lounge", "voice")).await;
    let role = |name: &str, perms: i64, position: i64| {
        format!(
            "INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id"
        )
    };
    let automations = Perm::ManageAutomations as i64;
    let channels = Perm::ManageChannels as i64;
    let both = id_of(db, &role("managers", automations | channels, 10)).await;
    let only_auto = id_of(db, &role("builders", automations, 9)).await;
    let only_channels = id_of(db, &role("tidy", channels, 8)).await;
    let plain = id_of(db, &role("plain", 0, 1)).await;
    let pingers = id_of(db, &role("pingers", Perm::MentionEveryone as i64, 2)).await;
    let mods = id_of(db, &role("mods", Perm::Kick as i64, 3)).await;
    let beyond = id_of(db, &role("insiders", 0, 4)).await;
    for (who, id) in [("bob", both), ("carol", only_auto), ("dave", only_channels)] {
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', '{who}', {id})"
            ),
        )
        .await;
    }
    exec(db, &format!("INSERT INTO channel_perms(channel_id, subject, allow) VALUES({general}, 'r:{beyond}', {})", Perm::DeleteMessages as i64)).await;
    World {
        state,
        path,
        general,
        elsewhere,
        voice,
        plain,
        pingers,
        mods,
        beyond,
    }
}

fn question(id: &str, roles: Vec<i64>, channels: Vec<i64>) -> Question {
    Question {
        id: id.into(),
        title: "What brings you here?".into(),
        help: String::new(),
        kind: Pick::Single,
        required: true,
        when: When::Before,
        options: vec![Choice {
            id: "art".into(),
            label: "Art".into(),
            emoji: None,
            description: String::new(),
            roles: roles.into_iter().map(Id::Num).collect(),
            channels: channels.into_iter().map(Id::Num).collect(),
        }],
    }
}

fn config(w: &World) -> Onboarding {
    Onboarding {
        enabled: true,
        rules: Rules {
            version: 0,
            intro: "Read these".into(),
            items: vec![Rule {
                id: "kind".into(),
                text: "Be kind".into(),
            }],
        },
        questions: vec![question("why", vec![w.plain], vec![w.general])],
        default_channels: vec![Id::Num(w.general)],
        ..Onboarding::default()
    }
}

async fn put(
    w: &World,
    who: &str,
    server: &str,
    c: Onboarding,
) -> Result<ServerOnboarding, ApiError> {
    put_onboarding(
        State(w.state.clone()),
        Authed(mem_user(who, false)),
        Path(server.to_string()),
        Json(c),
    )
    .await
    .map(|Json(saved)| saved)
}

async fn get(w: &World, who: Option<&str>, server: &str) -> Result<ServerOnboarding, ApiError> {
    get_onboarding(
        State(w.state.clone()),
        MaybeAuthed(who.map(|name| mem_user(name, false))),
        HeaderMap::new(),
        Path(server.to_string()),
    )
    .await
    .map(|Json(read)| read)
}

fn refusal(e: ApiError) -> (StatusCode, Option<String>, Vec<(String, String)>) {
    let ApiError(code, _, reason) = e;
    let reason = reason.map(|r| *r);
    (
        code,
        reason.as_ref().and_then(|r| r.control.clone()),
        reason
            .and_then(|r| r.problems)
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.path, p.reason))
            .collect(),
    )
}

#[tokio::test]
async fn saving_needs_manage_automations_and_manage_channels() {
    let w = world("onboarding_rights").await;
    for (who, control) in [
        ("carol", "ManageChannels"),
        ("dave", "ManageAutomations"),
        ("erin", "ManageAutomations"),
    ] {
        let e = put(&w, who, "club", config(&w)).await.err().expect(who);
        let (code, got, _) = refusal(e);
        assert_eq!(
            (code, got.as_deref()),
            (StatusCode::FORBIDDEN, Some(control)),
            "{who}"
        );
    }
    assert_eq!(
        id_of(&w.state.db, "SELECT COUNT(*) FROM server_onboarding").await,
        0
    );
    let saved = put(&w, "bob", "club", config(&w)).await.expect("bob saves");
    assert_eq!(saved.owner.as_deref(), Some("bob"));
    done(w.state, w.path).await;
}

#[tokio::test]
async fn a_server_people_cant_open_answers_the_same_404() {
    let w = world("onboarding_outside").await;
    for who in [Some("frank"), Some("erin")] {
        let missing = get(&w, who, "nowhere").await.err().expect("missing");
        let vault = get(&w, who, "vault").await.err().expect("vault");
        assert_eq!(missing.0, StatusCode::NOT_FOUND, "{who:?}");
        assert_eq!(
            (vault.0, vault.1, vault.2),
            (missing.0, missing.1, missing.2),
            "{who:?}"
        );
    }
    let vault = put(&w, "erin", "vault", config(&w))
        .await
        .err()
        .expect("vault");
    let missing = put(&w, "erin", "nowhere", config(&w))
        .await
        .err()
        .expect("missing");
    assert_eq!(vault.0, StatusCode::NOT_FOUND);
    assert_eq!(
        (vault.0, vault.1, vault.2),
        (missing.0, missing.1, missing.2)
    );
    let joinable = get(&w, Some("frank"), "club")
        .await
        .expect("a server frank may join");
    assert_eq!(joinable.version, 0);
    done(w.state, w.path).await;
}

#[tokio::test]
async fn problems_come_back_together_with_their_paths() {
    let w = world("onboarding_problems").await;
    let mut c = config(&w);
    c.questions[0].title = String::new();
    c.rules.items.push(Rule {
        id: "kind".into(),
        text: "t".repeat(301),
    });
    c.default_channels = vec![Id::Num(w.general), Id::Num(w.voice), Id::Num(99_999)];
    c.questions[0].options[0].roles = vec![Id::Num(99_999)];
    let e = put(&w, "alice", "club", c).await.err().expect("refused");
    let (code, _, problems) = refusal(e);
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(p, r)| (p.to_string(), r.to_string()))
            .collect()
    };
    assert_eq!(
        problems,
        pairs(&[
            ("rules.items.1.id", "duplicate"),
            ("rules.items.1.text", "too_long"),
            ("questions.0.title", "too_short"),
            ("questions.0.options.0.roles.0", "unknown_role"),
            ("default_channels.1", "unknown_channel"),
            ("default_channels.2", "unknown_channel"),
        ])
    );
    done(w.state, w.path).await;
}

#[tokio::test]
async fn a_channel_the_saver_cant_name_is_refused_like_an_unknown_one() {
    let w = world("onboarding_hidden").await;
    for id in [w.voice, w.elsewhere, 99_999] {
        let mut c = config(&w);
        c.land_channel = Some(Id::Num(id));
        let e = put(&w, "bob", "club", c).await.err().expect("refused");
        assert_eq!(
            refusal(e).2,
            [("land_channel".to_string(), "unknown_channel".to_string())],
            "{id}"
        );
    }
    let mut c = config(&w);
    c.land_channel = Some(Id::Num(w.general));
    put(&w, "bob", "club", c)
        .await
        .expect("a text channel of the server");
    done(w.state, w.path).await;
}

#[tokio::test]
async fn a_role_a_choice_gives_passes_the_self_service_rule_and_the_role_checks() {
    let w = world("onboarding_roles").await;
    let with_role = |id: i64| {
        let mut c = config(&w);
        c.questions[0].options[0].roles = vec![Id::Num(id)];
        c
    };
    let e = put(&w, "alice", "club", with_role(w.mods))
        .await
        .err()
        .expect("kick");
    assert_eq!(
        refusal(e).2,
        [(
            "questions.0.options.0.roles.0".to_string(),
            "gives_permissions".to_string()
        )]
    );
    let mut marked = with_role(w.mods);
    marked.may_give = vec![Id::Num(w.mods)];
    let e = put(&w, "bob", "club", marked.clone())
        .await
        .err()
        .expect("bob");
    let (code, control, _) = refusal(e);
    assert_eq!(
        (code, control.as_deref()),
        (StatusCode::FORBIDDEN, Some("ManageAdmins")),
        "marking a role needs Manage admins"
    );
    put(&w, "alice", "club", marked.clone())
        .await
        .expect("alice marks it");
    let e = put(&w, "bob", "club", marked)
        .await
        .err()
        .expect("bob can't grant Kick");
    assert_eq!(refusal(e).2[0].1, "owner_cant_grant");
    let e = put(&w, "bob", "club", with_role(w.pingers))
        .await
        .err()
        .expect("bob lacks Mention everyone");
    assert_eq!(refusal(e).2[0].1, "owner_cant_grant");
    let e = put(&w, "bob", "club", with_role(w.beyond))
        .await
        .err()
        .expect("a channel right bob lacks");
    assert_eq!(
        refusal(e).2,
        [(
            "questions.0.options.0.roles.0".to_string(),
            "owner_cant_grant".to_string()
        )]
    );
    put(&w, "bob", "club", with_role(w.plain))
        .await
        .expect("a plain role");
    put(&w, "alice", "club", with_role(w.pingers))
        .await
        .expect("within Mention everyone");
    done(w.state, w.path).await;
}

#[tokio::test]
async fn the_instance_filter_screens_the_text() {
    let w = world("onboarding_profanity").await;
    profanity_on(&w.state.db).await;
    let mut c = config(&w);
    c.welcome.message = "fuck".into();
    let e = put(&w, "alice", "club", c).await.err().expect("blocked");
    assert_eq!(
        refusal(e).2,
        [("welcome.message".to_string(), "blocked".to_string())]
    );
    done(w.state, w.path).await;
}

#[tokio::test]
async fn every_save_bumps_the_version_and_a_changed_rule_list_the_rules_version() {
    let w = world("onboarding_versions").await;
    let mut rx = w.state.hub.subscribe();
    let first = put(&w, "alice", "club", config(&w)).await.expect("first");
    assert_eq!((first.version, first.rules_version), (1, 1));
    assert_eq!(first.config.rules.version, 1);
    let mut c = config(&w);
    c.rules.intro = "Other words".into();
    c.rules.items[0].text = "  Be kind ".into();
    let second = put(&w, "alice", "club", c.clone()).await.expect("second");
    assert_eq!((second.version, second.rules_version), (2, 1));
    c.rules.items[0].text = "Be kinder".into();
    let third = put(&w, "bob", "club", c).await.expect("third");
    assert_eq!((third.version, third.rules_version), (3, 2));
    let read = get(&w, Some("erin"), "club").await.expect("erin reads");
    assert_eq!(
        (read.version, read.rules_version, read.enabled),
        (3, 2, true)
    );
    assert_eq!(read.config.rules.items[0].text, "Be kinder");
    let mut versions = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let WsEvent::OnboardingChanged { server, version } = ev {
            assert_eq!(server, "club");
            versions.push(version);
        }
    }
    assert_eq!(versions, [1, 2, 3]);
    let frame = serde_json::to_value(WsEvent::OnboardingChanged {
        server: "club".into(),
        version: 3,
    })
    .expect("json");
    assert_eq!(
        frame,
        json!({"type": "onboarding_changed", "server": "club", "version": 3})
    );
    done(w.state, w.path).await;
}

#[tokio::test]
async fn a_save_is_audited_and_managers_read_who_owns_it() {
    let w = world("onboarding_audit").await;
    let mut c = config(&w);
    c.questions[0].options[0].roles = vec![Id::Num(w.mods)];
    c.may_give = vec![Id::Num(w.mods)];
    put(&w, "alice", "club", c).await.expect("saved");
    let rows = sqlx::query("SELECT actor, action, details FROM audit_log WHERE server = 'club'")
        .fetch_all(&w.state.db)
        .await
        .expect("audit");
    assert_eq!(rows.len(), 1);
    let (actor, action, detail): (Option<String>, String, String) = (
        rows[0].try_get(0).expect("actor"),
        rows[0].try_get(1).expect("action"),
        rows[0].try_get(2).expect("detail"),
    );
    assert_eq!(
        (actor.as_deref(), action.as_str()),
        (Some("alice"), "server.onboarding")
    );
    let detail: serde_json::Value = serde_json::from_str(&detail).expect("json");
    assert_eq!(detail["version"], 1);
    assert_eq!(detail["rules_version"], 1);
    assert_eq!(detail["may_give"], json!([w.mods]));
    let manager = get(&w, Some("carol"), "club").await.expect("carol");
    assert_eq!(manager.owner.as_deref(), Some("alice"));
    assert_eq!(manager.status.as_deref(), Some("ok"));
    assert_eq!(manager.config.may_give, [Id::Num(w.mods)]);
    let member = get(&w, Some("erin"), "club").await.expect("erin");
    assert_eq!((member.owner, member.status), (None, None));
    assert_eq!(member.config.may_give, Vec::<Id>::new());
    assert_eq!(
        member.config.questions[0].options[0].roles,
        [Id::Num(w.mods)]
    );
    done(w.state, w.path).await;
}

#[tokio::test]
async fn an_account_purge_and_a_server_deletion_take_the_onboarding_rows() {
    let w = world("onboarding_purge").await;
    let db = &w.state.db;
    put(&w, "bob", "club", config(&w)).await.expect("saved");
    for sql in [
        "INSERT INTO member_onboarding(server, username, held_by, created_at) VALUES('club', 'erin', 'bob', 1), ('club', 'bob', NULL, 1)".to_string(),
        format!("INSERT INTO member_channels(server, username, channel_id) VALUES('club', 'bob', {}), ('club', 'erin', {})", w.general, w.general),
    ] {
        exec(db, &sql).await;
    }
    let mut tx = db.begin().await.expect("begin");
    crate::api::admin::hide_user_in(
        &mut tx,
        "bob",
        crate::api::admin::PurgeKind::User,
        w.state.clock.unix(),
    )
    .await
    .expect("hide");
    tx.commit().await.expect("commit");
    for (sql, n) in [
        (
            "SELECT COUNT(*) FROM member_onboarding WHERE username = 'bob'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM member_channels WHERE username = 'bob'",
            0,
        ),
        (
            "SELECT COUNT(*) FROM member_onboarding WHERE held_by IS NOT NULL",
            0,
        ),
        (
            "SELECT COUNT(*) FROM member_onboarding WHERE username = 'erin'",
            1,
        ),
        (
            "SELECT COUNT(*) FROM server_onboarding WHERE owner IS NULL AND updated_by IS NULL",
            1,
        ),
    ] {
        assert_eq!(id_of(db, sql).await, n, "{sql}");
    }
    exec(
        db,
        &format!("DELETE FROM channels WHERE id = {}", w.general),
    )
    .await;
    assert_eq!(id_of(db, "SELECT COUNT(*) FROM member_channels").await, 0);
    exec(db, "DELETE FROM servers WHERE name = 'club'").await;
    for table in ["server_onboarding", "member_onboarding"] {
        assert_eq!(
            id_of(db, &format!("SELECT COUNT(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
    done(w.state, w.path).await;
}

#[tokio::test]
async fn the_site_switch_off_answers_404_and_keeps_what_was_saved() {
    let w = world("onboarding_switch").await;
    put(&w, "alice", "club", config(&w)).await.expect("saved");
    exec(
        &w.state.db,
        "UPDATE settings SET value = '0' WHERE key = 'server_onboarding'",
    )
    .await;
    Settings::forget(&w.state.db);
    for refused in [
        get(&w, Some("alice"), "club").await.err(),
        put(&w, "alice", "club", config(&w)).await.err(),
    ] {
        let (code, control, _) = refusal(refused.expect("refused"));
        assert_eq!(
            (code, control.as_deref()),
            (StatusCode::NOT_FOUND, Some("server_onboarding"))
        );
    }
    exec(
        &w.state.db,
        "UPDATE settings SET value = '1' WHERE key = 'server_onboarding'",
    )
    .await;
    Settings::forget(&w.state.db);
    let read = get(&w, Some("alice"), "club").await.expect("read");
    assert_eq!((read.enabled, read.version), (true, 1));
    done(w.state, w.path).await;
}
