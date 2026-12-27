use super::*;
use crate::api::controls::ConfigRecords;
use crate::api::test_util::{done, each_db, temp_state_config};
use crate::config::AppConfig;

fn inline(text: &str) -> AppConfig {
    AppConfig::from_map(&[("RCHAT_CONFIG_TOML", text)]).unwrap()
}

async fn apply_text(db: &Db, text: &str) -> anyhow::Result<ConfigStart> {
    let cfg = inline(text);
    run(
        db,
        &cfg.config_file,
        &cfg.controls,
        &cfg.limits,
        &cfg.sso,
        Action::Apply,
    )
    .await
}

async fn count(db: &Db, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(db).await.unwrap()
}

async fn row(db: &Db, key: &str) -> (String, Option<String>) {
    sqlx::query_as("SELECT value,source FROM settings WHERE key=$1")
        .bind(key)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn validation_names_the_line_and_never_the_code() {
    let secret = "never-print-this-registration-code";
    for (text, expected) in [
        ("version = 2", "version = 1"),
        (
            "version = 1\n[profiles.b]\nname='B'\ndm = false",
            ":4: [profiles.b] unknown option dm",
        ),
        (
            "version = 1\n[settings]\nguests_enabled='true'",
            "wrong type",
        ),
        (
            "version = 1\n[profiles.default]\ndm_creation='nobody'",
            "put dm_creation in [settings]",
        ),
        (
            "version = 1\n[profiles.default]\nupload_mib=10",
            "UPLOAD_MAX_MIB",
        ),
        ("version = 1\n[profiles.A]\nname='A'", "invalid profile key"),
        (
            "version = 1\n[registration_codes.a]\ncode='short'",
            "four words",
        ),
        ("version = 1\n[site_admins]\nmin=2", "min must be"),
        (
            "version = 1\n[registration_codes.a]\ncode='never-print-this-registration-code'\ncode_env='VAR'",
            "exactly one",
        ),
        (
            "version = 1\n[registration_codes.a]\ncode='never-print-this-registration-code",
            ":3:",
        ),
        (
            "version = 1\n[registration_codes.a]\ncode='never-print-this-registration-code'\nsite_admin=true",
            ":4:",
        ),
    ] {
        let c = inline(text);
        let err = c
            .config_file
            .read(&c.controls, &c.limits)
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains(expected), "{err}");
        assert!(!err.contains(secret));
        assert!(!format!("{:?} {:?}", c, c.db_options()).contains(secret));
    }
    assert!(
        AppConfig::from_map(&[("RCHAT_CONFIG", "a"), ("RCHAT_CONFIG_TOML", "version=1")]).is_err()
    );
}

#[tokio::test]
async fn empty_profile_server_lists_are_distinct_from_inheritance() {
    let cfg = inline(
        "version=1\n[profiles.empty]\nname='Empty'\nservers_listed=[]\nservers_auto_join=[]\n[profiles.inherited]\nname='Inherited'",
    );
    let file = cfg
        .config_file
        .read(&cfg.controls, &cfg.limits)
        .await
        .unwrap();
    for name in ["servers_listed", "servers_auto_join"] {
        assert_eq!(
            file.profiles["empty"].values[name],
            Value::Array(Vec::new())
        );
        assert!(!file.profiles["inherited"].values.contains_key(name));
    }
}

#[tokio::test]
async fn missing_or_broken_file_never_loosens() {
    let path = db::temp_db_path("access_config");
    let source = path.with_extension("db.toml");
    let cfg = |mode: &str| {
        AppConfig::from_map(&[
            ("RCHAT_CONFIG", source.to_str().unwrap()),
            ("AUTH_REGISTRATION", mode),
        ])
        .unwrap()
    };
    std::fs::write(&source, "version=1\n[settings]\nregistration='codes'").unwrap();
    let db = db::open_with(path.to_str(), &cfg("open").db_options())
        .await
        .unwrap();
    assert_eq!(
        row(&db, "registration").await,
        ("codes".into(), Some("file".into()))
    );
    std::fs::remove_file(&source).unwrap();
    for text in [
        None,
        Some("version=1\n[broken"),
        Some("version=1\n[settings]\nregistration='typo'"),
    ] {
        if let Some(text) = text {
            std::fs::write(&source, text).unwrap();
        }
        let error = db::open_with(path.to_str(), &cfg("closed").db_options())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(source.to_str().unwrap()), "{error}");
        assert_eq!(
            row(&db, "registration").await,
            ("codes".into(), Some("file".into()))
        );
        assert_eq!(row(&db, "env:registration").await.0, "open");
    }
    let no_file = AppConfig::from_map(&[("AUTH_REGISTRATION", "closed")]).unwrap();
    let copy = db::open_with(path.to_str(), &no_file.db_options())
        .await
        .unwrap();
    assert_eq!(row(&db, "env:registration").await.0, "closed");
    assert_eq!(
        row(&db, "registration").await,
        ("codes".into(), Some("file".into()))
    );
    let records = ConfigRecords::load(&db).await.unwrap();
    let control = Control::find("registration").unwrap();
    assert_eq!(
        records.editable(control).unwrap_err().error(),
        "Set in the config file"
    );
    db::close(&copy).await;
    std::fs::write(&source, "version=1").unwrap();
    let copy = db::open_with(path.to_str(), &cfg("closed").db_options())
        .await
        .unwrap();
    assert_eq!(row(&db, "registration").await, ("codes".into(), None));
    db::close(&copy).await;
    db::close(&db).await;
}

#[tokio::test]
async fn pinned_and_file_key_stops_the_start() {
    let cfg = AppConfig::from_map(&[
        (
            "RCHAT_CONFIG_TOML",
            "version=1\n[settings]\nregistration='codes'",
        ),
        ("SETTINGS_PINNED", "AUTH_REGISTRATION"),
        ("AUTH_REGISTRATION", "open"),
    ])
    .unwrap();
    let error = cfg
        .config_file
        .read(&cfg.controls, &cfg.limits)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("SETTINGS_PINNED names AUTH_REGISTRATION"),
        "{error}"
    );
}

#[tokio::test]
async fn sign_on_controls_use_the_same_file_and_environment_precedence() {
    let from_env = r#"[{"group":"group A","profile":"Default"}]"#;
    let file = r#"version=1
[settings]
sso_unmatched = "staff"
[profiles.staff]
name = "Support Team"
[sso]
group_profiles = [{group="Team",profile="staff"}, {group="Other",profile="Support Team"}]
"#;
    let cfg = AppConfig::from_map(&[
        ("RCHAT_CONFIG_TOML", file),
        ("SSO_GROUP_PROFILES", from_env),
        ("SETTINGS_PINNED", "SSO_GROUP_PROFILES"),
    ])
    .unwrap();
    let error = cfg
        .config_file
        .read(&cfg.controls, &cfg.limits)
        .await
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("SETTINGS_PINNED names SSO_GROUP_PROFILES")
    );

    let (state, path) = temp_state_config(
        "sign_on_merge",
        &[
            ("SSO_GROUP_PROFILES", from_env),
            ("RCHAT_CONFIG_TOML", file),
        ],
    )
    .await;
    let db = &state.db;
    let rules = row(db, sso_rules::GROUPS).await;
    assert_eq!(rules.1.as_deref(), Some("file"));
    assert_eq!(row(db, "env:sso_group_profiles").await.0, from_env);
    assert_eq!(
        row(db, sso_rules::UNMATCHED).await,
        ("staff".into(), Some("file".into()))
    );
    let exported = export::write(&mut db.acquire().await.unwrap(), false)
        .await
        .unwrap();
    assert_eq!(exported.matches("group_profiles =").count(), 1);
    assert!(exported.contains("[sso]\ngroup_profiles ="));
    apply_text(db, &exported).await.unwrap();
    assert_eq!(row(db, sso_rules::GROUPS).await, rules);
    for bad in [
        "version=1\n[settings]\nsso_unmatched='unknown'",
        "version=1\n[sso]\ngroup_profiles=[{group='A',profile='unknown'}]",
        "version=1\n[settings]\nsso_group_profiles='[]'\n[sso]\ngroup_profiles=[]",
    ] {
        assert!(apply_text(db, bad).await.is_err());
        assert_eq!(row(db, sso_rules::GROUPS).await, rules);
    }
    apply_text(db, "version=1\n[settings]\nsso_unmatched='staff'")
        .await
        .unwrap();
    assert_eq!(row(db, sso_rules::GROUPS).await, (rules.0, None));
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM profiles WHERE config_key='staff' AND archived_at IS NULL"
        )
        .await,
        1
    );
    done(state, path).await;
}

#[tokio::test]
async fn exported_pinned_rules_do_not_acquire_a_file_lock() {
    let env = [
        (
            "SSO_GROUP_PROFILES",
            r#"[{"group":"staff","profile":"Default"}]"#,
        ),
        ("SSO_UNMATCHED", "refuse"),
        ("SETTINGS_PINNED", "SSO_GROUP_PROFILES,SSO_UNMATCHED"),
    ];
    let (state, path) = temp_state_config("sign_on_export", &env).await;
    let text = export::write(&mut state.db.acquire().await.unwrap(), false)
        .await
        .unwrap();
    assert!(text.contains("# pinned: group_profiles ="));
    assert!(text.contains("# pinned: sso_unmatched ="));
    let cfg = inline(&text);
    let seeds = ControlSeeds::of(&env).unwrap();
    let parsed = cfg.config_file.read(&seeds, &cfg.limits).await.unwrap();
    assert!(parsed.rules.is_none());
    assert!(!parsed.settings.contains_key(sso_rules::UNMATCHED));
    done(state, path).await;
}

#[tokio::test]
async fn config_check_does_not_bind_and_names_never_rebind() {
    for (state, tmp) in each_db("config_bind").await {
        let db = &state.db;
        db::NewUser::plain("alice")
            .hash("hash")
            .at(100)
            .add(db)
            .await;
        let text = "version=1\n[users.alice]\nsite_admin=true\n[users.future]\nprofile='default'";
        let cfg = inline(text);
        let preview = run(
            db,
            &cfg.config_file,
            &cfg.controls,
            &cfg.limits,
            &cfg.sso,
            Action::Check(None),
        )
        .await
        .unwrap();
        assert_eq!(preview.access.bindings.len(), 1);
        assert_eq!(preview.access.bindings[0].created_at, 100);
        assert_eq!(count(db, "SELECT COUNT(*) FROM config_users").await, 0);
        let applied = apply_text(db, text).await.unwrap();
        assert_eq!(preview.access.bindings, applied.access.bindings);
        assert_eq!(count(db,"SELECT COUNT(*) FROM users WHERE site_admin_locked=1 AND is_site_admin=1 AND policy_locked=1").await,1);
        db::NewUser::plain("future").add(db).await;
        apply_text(db, text).await.unwrap();
        assert_eq!(
            count(
                db,
                "SELECT policy_locked FROM users WHERE username='future'"
            )
            .await,
            0
        );
        let uid = count(db, "SELECT uid FROM users WHERE username='future'").await;
        apply_text(db, &format!("{text}\nuid={uid}")).await.unwrap();
        assert_eq!(
            count(
                db,
                "SELECT policy_locked FROM users WHERE username='future'"
            )
            .await,
            1
        );
        sqlx::query("DELETE FROM users WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        db::NewUser::plain("alice").add(db).await;
        assert!(
            apply_text(db, text)
                .await
                .unwrap_err()
                .to_string()
                .contains("no account it is bound to")
        );
        let result = apply_text(db, "version=1\n[users.alice]\nprofile='default'")
            .await
            .unwrap();
        assert!(!result.access.warnings.is_empty());
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM users WHERE is_site_admin=1 OR policy_locked=1"
            )
            .await,
            0
        );
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn start_rolls_back_on_a_file_error() {
    let (state, path) = temp_state_config("config_lockout", &[("AUTH_REGISTRATION", "open")]).await;
    let db = &state.db;
    db::NewUser::plain("owner")
        .hash("hash")
        .admin(true)
        .add(db)
        .await;
    for bad in [
        "[site_admins]\nexclusive=true\n[users.typo]\nsite_admin=true",
        "[site_admins]\nexclusive=true",
        "[profiles.locked]\nname='Locked'\npassword_login=false\n[users.owner]\nprofile='locked'",
        "[profiles.locked]\nname='Locked'\nrequire_totp=true\n[users.owner]\nprofile='locked'",
    ] {
        let file = format!("version=1\n[settings]\nguests_enabled=false\n{bad}");
        let cfg = AppConfig::from_map(&[
            ("AUTH_REGISTRATION", "closed"),
            ("RCHAT_CONFIG_TOML", &file),
        ])
        .unwrap();
        let opts = DbOptions {
            ring: Some(db::ring(db)),
            ..cfg.db_options()
        };
        let err = db::open_with(path.to_str(), &opts).await.unwrap_err();
        assert!(err.to_string().contains("RCHAT_CONFIG_TOML:"), "{err}");
        assert_eq!(row(db, "registration").await.0, "open");
        assert_eq!(row(db, "env:registration").await.0, "open");
        assert_eq!(count(db, "SELECT COUNT(*) FROM config_users").await, 0);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM profiles WHERE is_default=0").await,
            0
        );
        assert_eq!(
            count(db, "SELECT is_site_admin FROM users WHERE username='owner'").await,
            1
        );
    }
    apply_text(db, "version=1\n[site_admins]\nmin=0\nexclusive=true")
        .await
        .unwrap();
    assert_eq!(
        count(db, "SELECT is_site_admin FROM users WHERE username='owner'").await,
        0
    );
    done(state, path).await;
}

#[tokio::test]
async fn policy_events_from_config_distinguish_assignments_edits_and_no_ops() {
    use rchat_wire::event::PolicyScope;
    for (state, tmp) in each_db("config_policy_events").await {
        let db = &state.db;
        db::NewUser::plain("bob").hash("hash").add(db).await;
        let file =
            "version=1\n[profiles.class]\nname='Class'\ncalls=false\n[users.bob]\nprofile='class'";
        let first = apply_text(db, file).await.unwrap();
        let id = count(db, "SELECT id FROM profiles WHERE config_key='class'").await;
        let uid = count(db, "SELECT uid FROM users WHERE username='bob'").await;
        let assigned = first.access.events().next();
        assert!(matches!(assigned, Some(WsEvent::PolicyChanged {
            scope: PolicyScope::Account, uid: Some(hit), ..
        }) if hit == uid));
        let same = apply_text(db, file).await.unwrap();
        assert_eq!(same.access.events().count(), 0);
        let edited = apply_text(db, &file.replace("calls=false", "calls=true"))
            .await
            .unwrap();
        let mut changes = edited.access.events();
        assert!(matches!(changes.next(), Some(WsEvent::PolicyChanged {
            scope: PolicyScope::Profile, profile_id: Some(hit), ..
        }) if hit == id));
        assert!(changes.next().is_none());
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn every_apply_runs_and_unchanged_files_write_nothing() {
    for (state, tmp) in each_db("config_converge").await {
        let db = &state.db;
        db::NewUser::plain("bob").hash("hash").add(db).await;
        let text = r#"version=1
[settings]
registration = "codes"
default_servers = ["rchat","gone"]
[profiles.group-b]
name = "Group B"
label = "Class"
dm_creation = "nobody"
dm_writes = false
servers_scope = "listed"
servers_listed = ["rchat"]
servers_auto_join = ["rchat"]
[users.bob]
profile = "group-b"
exceptions = { dm_creation = "servers" }
[registration_codes.b]
profile = "group-b"
code = "keep-this-code-private"
uses = 3
servers = ["rchat"]
expires = 2100-06-30T00:00:00Z
[sso]
group_profiles = [{ group="staff", profile="group-b" }]
"#;
        let r = apply_text(db, text).await.unwrap();
        assert_eq!(r.access.warnings.len(), 2);
        let audit = count(db, "SELECT COUNT(*) FROM instance_audit").await;
        let rev = count(db, "SELECT rev FROM profiles WHERE config_key='group-b'").await;
        let code = count(db, "SELECT id FROM registration_codes").await;
        assert_eq!(count(db, "SELECT COUNT(*) FROM profile_jobs").await, 1);
        let r = apply_text(db, text).await.unwrap();
        assert!(r.access.bindings.is_empty());
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM instance_audit").await,
            audit
        );
        assert_eq!(
            count(db, "SELECT rev FROM profiles WHERE config_key='group-b'").await,
            rev
        );
        assert_eq!(count(db, "SELECT COUNT(*) FROM profile_jobs").await, 1);
        for sql in [
            "SELECT COUNT(*) FROM settings WHERE value LIKE '%keep-this-code-private%'",
            "SELECT COUNT(*) FROM instance_audit WHERE detail LIKE '%keep-this-code-private%'",
        ] {
            assert_eq!(count(db, sql).await, 0);
        }
        let exported = export::write(&mut db.acquire().await.unwrap(), true)
            .await
            .unwrap();
        assert!(exported.contains("lookup = ") && !exported.contains("keep-this-code-private"));
        apply_text(db, &exported).await.unwrap();
        assert_eq!(count(db, "SELECT id FROM registration_codes").await, code);
        sqlx::query("UPDATE registration_codes SET uses=3")
            .execute(db)
            .await
            .unwrap();
        apply_text(db, "version=1").await.unwrap();
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM profiles WHERE archived_at IS NOT NULL AND source='site'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM registration_codes WHERE revoked_at IS NOT NULL"
            )
            .await,
            1
        );
        let revived=apply_text(db,"version=1\n[registration_codes.b]\nprofile='group-b'\ncode='keep-this-code-private'\nuses=3").await.unwrap();
        assert!(
            revived
                .access
                .warnings
                .iter()
                .any(|s| s.contains("used up"))
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM profiles WHERE archived_at IS NOT NULL"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                db,
                "SELECT id FROM registration_codes WHERE uses=3 AND revoked_at IS NULL"
            )
            .await,
            code
        );
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn rotated_code_file_and_failed_reload() {
    let secret = db::temp_db_path("config_secret");
    let source = db::temp_db_path("config_source");
    let file = format!(
        "version=1\n[registration_codes.a]\ncode_file='{}'",
        secret.display()
    );
    std::fs::write(&source, &file).unwrap();
    std::fs::write(&secret, "first-private-text\n").unwrap();
    let (state, path) =
        temp_state_config("code_file", &[("RCHAT_CONFIG", source.to_str().unwrap())]).await;
    let db = &state.db;
    let id = count(
        db,
        "SELECT id FROM registration_codes WHERE revoked_at IS NULL",
    )
    .await;
    std::fs::write(&secret, "second-private-text").unwrap();
    let rt = db::config_file(db);
    run(
        db,
        &rt.source,
        &rt.seeds,
        &state.limits,
        &state.sso.config,
        Action::Apply,
    )
    .await
    .unwrap();
    assert_ne!(
        count(
            db,
            "SELECT id FROM registration_codes WHERE revoked_at IS NULL"
        )
        .await,
        id
    );
    std::fs::write(&secret, "first-private-text").unwrap();
    run(
        db,
        &rt.source,
        &rt.seeds,
        &state.limits,
        &state.sso.config,
        Action::Apply,
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            db,
            "SELECT id FROM registration_codes WHERE revoked_at IS NULL"
        )
        .await,
        id
    );
    std::fs::remove_file(&secret).unwrap();
    assert!(
        run(
            db,
            &rt.source,
            &rt.seeds,
            &state.limits,
            &state.sso.config,
            Action::Apply
        )
        .await
        .is_err()
    );
    assert_eq!(
        count(
            db,
            "SELECT id FROM registration_codes WHERE revoked_at IS NULL"
        )
        .await,
        id
    );
    done(state, path).await;
}

#[tokio::test]
async fn referenced_profile_retires_only_after_its_last_file_reference() {
    for (state, tmp) in each_db("config_retire").await {
        let db = &state.db;
        db::NewUser::plain("pupil").hash("hash").add(db).await;
        let first = "version=1\n[profiles.school]\nname='School'\nservers_auto_join=['missing']\n[users.pupil]\nprofile='school'";
        let applied = apply_text(db, first).await.unwrap();
        assert_eq!(applied.access.warnings.len(), 1);
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM profile_values WHERE key='servers_auto_join' AND value='[]'"
            )
            .await,
            1
        );
        let reference = "version=1\n[users.pupil]\nprofile='school'";
        for _ in 0..2 {
            apply_text(db, reference).await.unwrap();
            assert_eq!(count(db, "SELECT COUNT(*) FROM profiles WHERE config_key='school' AND archived_at IS NULL AND source='site'").await,1);
        }
        let mut tx = db::begin_write(db).await.unwrap();
        let denied = crate::api::admin::hide_user_in(
            &mut tx,
            "pupil",
            crate::api::admin::PurgeKind::User,
            db::now(),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(denied.error(), "Set in the config file");
        tx.rollback().await.unwrap();
        apply_text(db, "version=1").await.unwrap();
        assert_eq!(count(db, "SELECT COUNT(*) FROM users u JOIN profiles p ON p.id=u.profile_id WHERE p.archived_at IS NOT NULL AND u.policy_locked=0 AND u.site_admin_locked=0").await,1);
        sqlx::query("UPDATE profiles SET archived_at=NULL WHERE config_key='school'")
            .execute(db)
            .await
            .unwrap();
        apply_text(db, "version=1").await.unwrap();
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM profiles WHERE archived_at IS NOT NULL"
            )
            .await,
            0
        );
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn reload_checks_new_bindings_again_before_committing() {
    use crate::api::Authed;
    use axum::{Json, extract::State};
    let source = db::temp_db_path("config_reload_file");
    std::fs::write(&source, "version=1").unwrap();
    let (state, path) = temp_state_config(
        "config_reload",
        &[("RCHAT_CONFIG", source.to_str().unwrap())],
    )
    .await;
    let db = &state.db;
    db::NewUser::plain("owner")
        .hash("hash")
        .admin(true)
        .add(db)
        .await;
    db::NewUser::plain("student").at(123).add(db).await;
    let actor = db::get_user(db, "owner").await.unwrap().unwrap();
    let reload = |request| {
        admin_config_reload(
            State(state.clone()),
            Authed(actor.clone()),
            Json(serde_json::from_value(request).unwrap()),
        )
    };
    std::fs::write(
        &source,
        "version=1\n[settings]\nregistration='closed'\n[users.student]\nprofile='default'",
    )
    .unwrap();
    let preview = serde_json::to_value(reload(json!({"check":true})).await.unwrap().0).unwrap();
    assert_eq!(preview["bindings"][0]["created_at"], 123);
    assert_eq!(count(db, "SELECT COUNT(*) FROM config_users").await, 0);
    sqlx::query("DELETE FROM users WHERE username='student'")
        .execute(db)
        .await
        .unwrap();
    db::NewUser::plain("student").at(456).add(db).await;
    let err = reload(json!({"bindings":preview["bindings"]}))
        .await
        .err()
        .unwrap();
    assert!(err.error().contains("bindings changed"));
    assert_eq!(count(db, "SELECT COUNT(*) FROM config_users").await, 0);
    assert_eq!(row(db, "registration").await.0, "open");
    let again = serde_json::to_value(reload(json!({"check":true})).await.unwrap().0).unwrap();
    assert_eq!(again["bindings"][0]["created_at"], 456);
    let _ = reload(json!({"bindings":again["bindings"]})).await.unwrap();
    assert_eq!(
        row(db, "registration").await,
        ("closed".to_owned(), Some("file".to_owned()))
    );
    std::fs::remove_file(&source).unwrap();
    assert!(reload(json!({"check":true})).await.is_err());
    let status = serde_json::to_value(view(&state).await.unwrap()).unwrap();
    assert_eq!(status["locked"]["accounts"], 1);
    assert_eq!(status["bindings"][0]["created_at"], 456);
    assert!(!status["errors"].as_array().unwrap().is_empty());
    done(state, path).await;
}

#[tokio::test]
async fn cli_check_apply_export_uses_the_selected_file_and_redacts_secrets() {
    use crate::config::effective::ConfigCommand;
    let path = db::temp_db_path("config_command");
    let file = path.with_extension("db.toml");
    let text = "version=1\n[settings]\nregistration='codes'\n[registration_codes.term]\ncode_env='TERM_CODE'\nuses=7";
    std::fs::write(&file, text).unwrap();
    let secret = "a-private-test-code";
    let cfg = AppConfig::from_map(&[
        ("DATABASE_URL", path.to_str().unwrap()),
        (
            "RCHAT_CONFIG_TOML",
            "version=1\n[settings]\nregistration='closed'",
        ),
        ("TERM_CODE", secret),
    ])
    .unwrap();
    let checked = command(
        &cfg,
        ConfigCommand::Check {
            file: Some(file.clone()),
        },
    )
    .await
    .unwrap();
    assert!(!checked.contains(secret));
    let before = command(&cfg, ConfigCommand::Export { users: false })
        .await
        .unwrap();
    assert!(!before.contains("[registration_codes.term]"));
    let applied = command(
        &cfg,
        ConfigCommand::Apply {
            file: Some(file.clone()),
        },
    )
    .await
    .unwrap();
    assert!(!applied.contains(secret));
    let after = command(&cfg, ConfigCommand::Export { users: false })
        .await
        .unwrap();
    assert!(!after.contains(secret));
    let doc: toml::Table = toml::from_str(&after).unwrap();
    assert_eq!(doc["settings"]["registration"].as_str(), Some("codes"));
    assert_eq!(
        doc["registration_codes"]["term"]["lookup"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    std::fs::write(&file, &after).unwrap();
    command(&cfg, ConfigCommand::Check { file: Some(file) })
        .await
        .unwrap();
}

#[tokio::test]
async fn domain_export_reapplies_without_retiring_or_rewriting_the_alias() {
    const SOURCE: &str = r#"
version = 1
[profiles.readers]
name = "Readers"
[domains.readers]
host = "read.example:8443"
listed = false
label = "School"
registration = "codes"
signup_profile = "readers"
signin_rule = { kind = "profiles", profiles = ["readers", "default"] }
[domains.readers.settings]
app_name = "Reading club"
guests_enabled = false
default_servers = ["rchat"]
"#;
    let config = |text: &str| {
        AppConfig::from_map(&[
            ("RCHAT_CONFIG_TOML", text),
            ("PUBLIC_URL", "https://chat.example"),
        ])
        .unwrap()
    };
    let (state, path) = temp_state_config(
        "domain_export",
        &[
            ("RCHAT_CONFIG_TOML", SOURCE),
            ("PUBLIC_URL", "https://chat.example"),
        ],
    )
    .await;
    let db = &state.db;
    let id = count(
        db,
        "SELECT id FROM site_domains WHERE source='file' AND state='active'",
    )
    .await;
    let exported = export::write(&mut db.acquire().await.unwrap(), false)
        .await
        .unwrap();
    assert!(exported.contains("[domains.readers.settings]"));
    let apply = |source: AppConfig| async move {
        run(
            db,
            &source.config_file,
            &source.controls,
            &source.limits,
            &source.sso,
            Action::Apply,
        )
        .await
    };
    let result = apply(config(&exported)).await.unwrap();
    assert!(!result.access.domains);
    assert_eq!(
        count(
            db,
            "SELECT id FROM site_domains WHERE source='file' AND state='active'"
        )
        .await,
        id
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM domain_settings WHERE source='file'"
        )
        .await,
        4
    );
    let invalid = exported.replace("Reading club", "Reading club\n");
    assert!(apply(config(&invalid)).await.is_err());
    assert_eq!(
        count(
            db,
            "SELECT id FROM site_domains WHERE source='file' AND state='active'"
        )
        .await,
        id
    );
    let changed = apply(config(&exported.replace("Reading club", "School library")))
        .await
        .unwrap();
    assert!(changed.access.domains);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM domain_settings WHERE key='app_name' AND value='School library'"
        )
        .await,
        1
    );
    let removed = apply(config("version=1")).await.unwrap();
    assert!(removed.access.domains);
    assert_eq!(
        count(db, "SELECT id FROM site_domains WHERE state='disabled'").await,
        id
    );
    done(state, path).await;
}
