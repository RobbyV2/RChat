use super::*;
use crate::api::controls::ControlSeeds;
use crate::api::reauth::Session;
use crate::api::test_util::{done, each_db, temp_state_env};
use axum::http::StatusCode;
use serde_json::Value;

#[test]
fn seeds_canonicalize_json_but_preserve_group_spelling_and_priority() {
    let seeds = ControlSeeds::of(&[
        ("SSO_GROUP_PROFILES", r#"[ {"profile": " Teachers ", "group":" Team "}, {"group":"team","profile":"default"} ]"#),
        ("SSO_UNMATCHED", " Support Staff "),
        ("SETTINGS_PINNED", "SSO_GROUP_PROFILES,SSO_UNMATCHED"),
    ]).unwrap();
    assert_eq!(
        seeds.value(GROUPS),
        Some(r#"[{"group":" Team ","profile":"Teachers"},{"group":"team","profile":"default"}]"#)
    );
    assert_eq!(seeds.value(UNMATCHED), Some("Support Staff"));
    assert!(seeds.pins(GROUPS) && seeds.pins(UNMATCHED));
    for value in [
        "null",
        "{}",
        "[{}]",
        r#"[{"group":" ","profile":"default"}]"#,
        r#"[{"group":"a\nb","profile":"default"}]"#,
        r#"[{"group":"staff","profile":""}]"#,
        r#"[{"group":"staff","profile":"default","admin":true}]"#,
    ] {
        assert!(
            ControlSeeds::of(&[("SSO_GROUP_PROFILES", value)]).is_err(),
            "{value}"
        );
    }
}

async fn session(state: &AppState, name: &str, admin: bool) -> Session {
    db::NewUser::plain(name).admin(admin).add(&state.db).await;
    let token = format!("sign-on-rules-{name}");
    let created_at = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,$2,$3)")
        .bind(db::secret_key(&token))
        .bind(name)
        .bind(created_at)
        .execute(&state.db)
        .await
        .unwrap();
    Session {
        token,
        created_at,
        user: db::get_user(&state.db, name).await.unwrap().unwrap(),
    }
}

async fn update(state: &AppState, actor: &Session, body: Value) -> Result<SsoRules, ApiError> {
    admin_sso_rules_update(
        State(state.clone()),
        AuthedSession(actor.clone()),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(rules)| rules)
}

#[tokio::test]
async fn sign_on_rules_are_admin_only_atomic_and_ordered() {
    for (state, temp) in each_db("sso_rule_edits").await {
        let root = session(&state, "root", true).await;
        let member = session(&state, "member", false).await;
        let view = |actor| admin_sso_rules(State(state.clone()), AuthedSession(actor));
        assert_eq!(
            view(member.clone()).await.err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            update(&state, &member, json!({"unmatched":"default"}))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let Json(start) = view(root.clone()).await.unwrap();
        assert!(!start.enabled);
        assert_eq!(start.unmatched, "refuse");
        assert!(start.group_profiles.is_empty());

        let id: i64 = sqlx::query_scalar("INSERT INTO profiles(name,name_key,config_key,created_at,updated_at) VALUES('Support Staff','support staff','support',1,1) RETURNING id")
            .fetch_one(&state.db).await.unwrap();
        let rules = json!([{"group":"Staff", "profile":"support"}, {"group":"Everyone", "profile":"Default"}]);
        let saved = update(
            &state,
            &root,
            json!({"group_profiles": rules, "unmatched":"support staff"}),
        )
        .await
        .unwrap();
        assert_eq!(json!(saved.group_profiles), rules);
        assert_eq!(saved.unmatched, "support staff");
        for body in [
            json!({"group_profiles": [], "unmatched":"gone"}),
            json!({"group_profiles": [{"group":"bad","profile":"gone"}]}),
            json!({"group_profiles": [{"group":"","profile":"Default"}]}),
        ] {
            assert_eq!(
                update(&state, &root, body).await.err().unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
        for offset in [0, 10] {
            instance_audit::record_system(
                &mut state.db.acquire().await.unwrap(),
                "sso.groups_missing",
                Some("member"),
                json!({"provider":"work","profile_id":id}),
                state.clock.unix() - offset,
            )
            .await
            .unwrap();
        }
        let Json(after) = view(root.clone()).await.unwrap();
        assert_eq!(json!(after.group_profiles), rules);
        assert_eq!(after.unmatched, "support staff");
        assert_eq!(
            json!(after.warnings),
            json!([{"username":"member","provider":"work","profile":"Support Staff"}])
        );
        instance_audit::forget_user(&mut state.db.acquire().await.unwrap(), "member")
            .await
            .unwrap();
        let Json(forgotten) = view(root.clone()).await.unwrap();
        assert!(forgotten.warnings.is_empty());
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM instance_audit WHERE actor='root' AND action='settings.change'").fetch_one(&state.db).await.unwrap(), 2);
        sqlx::query("UPDATE profiles SET archived_at=1 WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(
            update(&state, &root, json!({"unmatched":"support"}))
                .await
                .is_err()
        );
        let cleared = update(
            &state,
            &root,
            json!({"group_profiles": [], "unmatched":"refuse"}),
        )
        .await
        .unwrap();
        assert!(cleared.group_profiles.is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn sign_on_edits_respect_each_control_lock_separately() {
    let (state, path) = temp_state_env(
        "sso_rule_pins",
        &[
            ("SSO_GROUP_PROFILES", "[]"),
            ("SETTINGS_PINNED", "SSO_GROUP_PROFILES"),
        ],
    )
    .await;
    let root = session(&state, "root", true).await;
    let result = update(&state, &root, json!({"unmatched":"Default"}))
        .await
        .unwrap();
    assert_eq!(result.unmatched, "Default");
    let error = update(
        &state,
        &root,
        json!({"group_profiles":[],"unmatched":"refuse"}),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(
        error.error(),
        "Set in the server config: SSO_GROUP_PROFILES"
    );
    sqlx::query("UPDATE settings SET source='file' WHERE key='sso_unmatched'")
        .execute(&state.db)
        .await
        .unwrap();
    let error = update(&state, &root, json!({"unmatched":"refuse"}))
        .await
        .err()
        .unwrap();
    assert_eq!(error.error(), "Set in the config file");
    assert_eq!(
        db::instance::setting(&state.db, UNMATCHED)
            .await
            .unwrap()
            .as_deref(),
        Some("Default")
    );
    done(state, path).await;
}

#[tokio::test]
async fn pinned_directory_requests_follow_the_live_pin_and_exclude_matching_defaults() {
    use crate::sso::{
        Sso,
        config::{ScimConfig, ScimDelete, SsoConfig},
    };
    use axum::extract::Path;
    use std::sync::Arc;
    for (state, temp) in each_db("sso_directory_pins").await {
        let state = state.with_sso(Arc::new(
            Sso::new(SsoConfig {
                scim: Some(ScimConfig {
                    token_sha256: [1; 32],
                    provider: None,
                    delete: ScimDelete::Deactivate,
                }),
                ..Default::default()
            })
            .unwrap(),
        ));
        let root = session(&state, "root", true).await;
        for name in ["alice", "bob", "carol"] {
            db::NewUser::plain(name).add(&state.db).await;
        }
        for sql in [
            "INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('Staff','staff',1,1)",
            "UPDATE users SET profile_source='site' WHERE username IN ('alice','carol')",
            "UPDATE users SET policy_locked=1,profile_source='file',profile_id=(SELECT id FROM profiles WHERE name_key='staff') WHERE username='bob'",
            "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at,profile_id)
             SELECT username,username,username,1,1,(SELECT id FROM profiles WHERE name_key=CASE WHEN username='alice' THEN 'staff' ELSE 'default' END)
             FROM users WHERE username IN ('alice','bob','carol')",
        ] {
            sqlx::query(sql).execute(&state.db).await.unwrap();
        }
        let view = || admin_sso_rules(State(state.clone()), AuthedSession(root.clone()));
        let Json(rules) = view().await.unwrap();
        assert_eq!(
            json!(rules.pinned_profiles),
            json!([
                {"username":"alice","requested":"Staff","kept":"Default","file":false},
                {"username":"bob","requested":"Default","kept":"Staff","file":true},
            ])
        );
        let release = |name: &str| {
            crate::api::access_profiles::admin_user_profile(
                State(state.clone()),
                AuthedSession(root.clone()),
                Path(name.to_owned()),
                Json(serde_json::from_value(json!({"sign_on":true})).unwrap()),
            )
        };
        assert_eq!(
            release("bob").await.err().unwrap().error(),
            "Set in the config file"
        );
        let Json(applied) = release("alice").await.unwrap();
        assert_eq!(json!(applied)["source"], "scim_attr");
        sqlx::query("UPDATE scim_users SET deleted_at=2 WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(view().await.unwrap().0.pinned_profiles.is_empty());
        sqlx::query("DELETE FROM tokens WHERE username='root'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(view().await.err().unwrap().status(), StatusCode::NOT_FOUND);
        temp.done(state).await;
    }
}
