use super::*;
use crate::{
    api::test_util::each_db,
    config::AppConfig,
    sso::{
        Sso,
        accounts::{Identity, oidc_key, sign_in},
    },
};
use std::sync::Arc;

fn configure(state: &mut AppState) -> Identity {
    let cfg = AppConfig::from_map(&[
        ("OIDC_PROVIDERS", "one"),
        ("OIDC_ONE_ISSUER", "https://one.example"),
        ("OIDC_ONE_CLIENT_ID", "client"),
        ("PUBLIC_URL", "https://chat.example"),
        (
            "SSO_GROUP_MAP",
            r##"{"eng":[{"server":"eng","role":"dev"}],"all":[{"server":"rchat","role":"Ops"}]}"##,
        ),
    ])
    .unwrap();
    state.sso = Arc::new(Sso::new(cfg.sso).unwrap());
    Identity {
        provider: "one".into(),
        issuer: "https://one.example".into(),
        subject: oidc_key("subject"),
        username_claim: Some("alice".into()),
        display: None,
        groups_missing: false,
        groups: vec![],
        sid: None,
    }
}

async fn seed(state: &AppState) {
    for sql in [
        "INSERT INTO servers(name,display_name,password_hash,created_at) VALUES('eng','Eng','protected',1)",
        "INSERT INTO roles(server,name,color) VALUES('eng','Dev','blue'),('rchat','Ops','red')",
    ] {
        sqlx::query(sql).execute(&state.db).await.unwrap();
    }
}

async fn count(state: &AppState, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&state.db).await.unwrap()
}

#[tokio::test]
async fn sign_in_adds_and_removes_only_managed_grants() {
    for (mut state, temp) in each_db("sso_group_login").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        sign_in(&state, &id, None).await.unwrap();
        sqlx::query("INSERT INTO user_roles(server,username,role_id) SELECT server,'alice',id FROM roles WHERE name='Ops'").execute(&state.db).await.unwrap();
        sqlx::query("UPDATE servers SET joins_paused_at=1 WHERE name='eng'")
            .execute(&state.db)
            .await
            .expect("paused personal joins");
        let mut events = state.hub.subscribe();
        id.groups = vec!["eng".into(), "all".into(), "secret-project".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            effective_groups(&state.db, "alice").await.unwrap(),
            BTreeSet::from(["eng".into(), "all".into()])
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM user_roles WHERE username='alice'"
            )
            .await,
            2
        );
        let mut joined = false;
        while let Ok(e) = events.try_recv() {
            joined |= matches!(e,WsEvent::MemberJoined{server,..} if server=="eng");
        }
        assert!(joined);
        assert_eq!(
            reconcile(&state, "alice").await.unwrap(),
            Reconciled::default()
        );
        id.groups.clear();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 0);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE username='alice' AND server='eng'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE username='alice' AND server='rchat'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM user_roles WHERE username='alice' AND server='rchat'"
            )
            .await,
            1
        );
        assert_eq!(count(&state,"SELECT COUNT(DISTINCT action) FROM instance_audit WHERE actor IS NULL AND target='alice' AND detail LIKE '%\"via\":\"sso\"%' AND action IN ('sso.group_join','sso.group_leave','sso.role_grant','sso.role_revoke')").await,4);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM instance_audit WHERE detail LIKE '%secret-project%'"
            )
            .await,
            0
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn scim_reconciles_concurrently_and_preserves_suspension_and_ban() {
    for (mut state, temp) in each_db("sso_group_scim").await {
        let id = configure(&mut state);
        seed(&state).await;
        sign_in(&state, &id, None).await.unwrap();
        for sql in [
            "INSERT INTO scim_groups(id,display_name,external_id,created_at,updated_at) VALUES('1','Team','eng',1,1)",
            "INSERT INTO scim_group_members VALUES('1','alice')",
        ] {
            sqlx::query(sql).execute(&state.db).await.unwrap();
        }
        assert_eq!(
            effective_groups(&state.db, "alice").await.unwrap(),
            BTreeSet::from(["Team".into(), "eng".into()])
        );
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let state = state.clone();
            tasks.spawn(async move { reconcile(&state, "alice").await.unwrap() });
        }
        let mut total = 0;
        while let Some(r) = tasks.join_next().await {
            total += r.unwrap().joined.len();
        }
        assert_eq!(total, 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        sqlx::query("UPDATE users SET suspended_at=1 WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM scim_group_members")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        sqlx::query("UPDATE users SET suspended_at=NULL WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        for sql in [
            "INSERT INTO scim_group_members VALUES('1','alice')",
            "INSERT INTO server_bans(server,username,created_at) VALUES('eng','alice',1)",
        ] {
            sqlx::query(sql).execute(&state.db).await.unwrap();
        }
        assert_eq!(
            reconcile(&state, "alice").await.unwrap(),
            Reconciled::default()
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn map_changes_skip_unknown_and_ambiguous_targets_and_keep_manual_roles() {
    use crate::sso::config::GroupGrant;
    for (mut state, temp) in each_db("sso_group_map").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        let grants = Arc::get_mut(&mut state.sso)
            .unwrap()
            .config
            .group_map
            .0
            .get_mut("eng")
            .unwrap();
        grants.push(GroupGrant {
            server: "missing".into(),
            role: None,
        });
        grants.push(GroupGrant {
            server: "rchat".into(),
            role: Some("Missing".into()),
        });
        id.groups.push("eng".into());
        sqlx::query("INSERT INTO roles(server,name,color) VALUES('eng','DEV','blue')")
            .execute(&state.db)
            .await
            .unwrap();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 0);
        sqlx::query("DELETE FROM roles WHERE name='DEV'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        sqlx::query("INSERT INTO roles(server,name,color) VALUES('eng','Support','red')")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_roles(server,username,role_id) SELECT server,'alice',id FROM roles WHERE name='Support'").execute(&state.db).await.unwrap();
        Arc::get_mut(&mut state.sso)
            .unwrap()
            .config
            .group_map
            .0
            .clear();
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 0);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE server='eng' AND username='alice'"
            )
            .await,
            1
        );
        assert_eq!(count(&state,"SELECT COUNT(*) FROM user_roles u JOIN roles r ON u.role_id=r.id WHERE r.name='Support' AND u.username='alice'").await,1);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_bulk_failure_reconciles_the_later_accounts() {
    for (mut state, temp) in each_db("sso_group_bulk").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        sign_in(&state, &id, None).await.unwrap();
        id.username_claim = Some("zoe".into());
        id.subject = oidc_key("other");
        sign_in(&state, &id, None).await.unwrap();
        // Alice needs a second membership. Zoe's mapped role uses her existing membership.
        Arc::make_mut(&mut state.limits).servers_per_account = 1;
        sqlx::query("INSERT INTO sso_user_groups(username,source,grp) VALUES('alice','one','eng'),('zoe','one','all')")
            .execute(&state.db).await.unwrap();
        let error = reconcile_all(&state).await.unwrap_err();
        assert_eq!(
            error.2.unwrap().control.as_deref(),
            Some("servers_per_account")
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM sso_grants WHERE username='zoe'"
            )
            .await,
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn post_commit_notification_error_preserves_login_and_role_event() {
    for (mut state, temp) in each_db("sso_group_notify").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        sign_in(&state, &id, None).await.unwrap();
        id.groups.push("eng".into());
        sqlx::query("ALTER TABLE member_timeouts RENAME TO unavailable_timeouts")
            .execute(&state.db)
            .await
            .unwrap();
        let mut events = state.hub.subscribe();
        let crate::sso::accounts::SignIn::Session { token, .. } =
            sign_in(&state, &id, None).await.unwrap()
        else {
            panic!("linked account must receive a session");
        };
        assert!(
            sqlx::query("SELECT 1 FROM tokens WHERE username='alice' AND token=$1")
                .bind(db::secret_key(&token))
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        let mut changed = false;
        while let Ok(event) = events.try_recv() {
            changed |= matches!(event, WsEvent::MemberRolesChanged{server, username, ..} if server=="eng" && username=="alice");
        }
        assert!(changed);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn concurrent_unban_keeps_the_desired_grants() {
    for (mut state, temp) in each_db("sso_group_unban").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        id.groups.push("eng".into());
        sign_in(&state, &id, None).await.unwrap();
        sqlx::query("INSERT INTO server_bans(server,username,created_at) VALUES('eng','alice',1)")
            .execute(&state.db)
            .await
            .unwrap();

        // Pause after observing the ban, then run the production moderation handler.
        // The handler must wait for an existing server writer, and the subsequent
        // reconciliation must retry the earlier denial after the unban commits.
        let unban = async {
            let mut writer = crate::db::begin_write(&state.db).await.unwrap();
            db::lock_server(&mut writer, "eng").await.unwrap();
            let mut handler = Box::pin(servers::unban_member(
                axum::extract::State(state.clone()),
                crate::api::Authed(crate::api::test_util::mem_user("root", true)),
                axum::extract::Path(("eng".into(), "alice".into())),
            ));
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(200), &mut handler)
                    .await
                    .is_err()
            );
            writer.commit().await.unwrap();
            let _ = handler.await.unwrap();
        };
        assert_eq!(
            reconcile_after_lookup(&state, "alice", GrantChanges::Apply, unban)
                .await
                .unwrap(),
            Reconciled::default()
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn membership_limit_commits_withdrawals_and_announces_them() {
    for (mut state, temp) in each_db("sso_group_cap_withdrawal").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        Arc::get_mut(&mut state.sso)
            .unwrap()
            .config
            .group_map
            .0
            .insert(
                "other".into(),
                vec![crate::sso::config::GroupGrant {
                    server: "other".into(),
                    role: None,
                }],
            );
        sqlx::query("INSERT INTO servers(name,display_name,password_hash,created_at) VALUES('other','Other','protected',1)").execute(&state.db).await.unwrap();
        id.groups = vec!["eng".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            count(&state, "SELECT COUNT(*) FROM sso_grants WHERE server='eng'").await,
            2
        );
        Arc::make_mut(&mut state.limits).servers_per_account = 1;
        id.groups = vec!["other".into()];
        let mut events = state.hub.subscribe();
        let Err(error) = sign_in(&state, &id, None).await else {
            panic!("expected account limit")
        };
        assert!(is_membership_limit(&error));
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE server IN ('eng','other') AND username='alice'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM user_roles WHERE server='eng' AND username='alice'"
            )
            .await,
            0
        );
        assert_eq!(count(&state,"SELECT COUNT(*) FROM instance_audit WHERE target='alice' AND action IN ('sso.group_leave','sso.role_revoke')").await,2);
        let (mut left, mut roles) = (false, false);
        while let Ok(event) = events.try_recv() {
            match event {
                WsEvent::MemberLeft { server, username }
                    if server == "eng" && username == "alice" =>
                {
                    left = true
                }
                WsEvent::MemberRolesChanged { server, .. } if server == "eng" => roles = true,
                _ => {}
            }
        }
        assert!(left && !roles, "the member left: no role event about them");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn ordered_profile_rules_distinguish_missing_empty_and_pinned_claims() {
    for (mut state, temp) in each_db("sso_profiles").await {
        let mut id = configure(&mut state);
        crate::api::test_util::site_sets(&state, json!({"registration":"sso"})).await;
        let profile = profile_rules(&state).await;
        let assignment = || async {
            sqlx::query_as::<_, (Option<i64>, Option<String>)>(
                "SELECT profile_id,profile_source FROM users WHERE username='alice'",
            )
            .fetch_one(&state.db)
            .await
            .unwrap()
        };
        id.groups_missing = true;
        id.groups.push("staff".into());
        assert!(
            matches!(sign_in(&state,&id,None).await,Err(e) if e.status()==axum::http::StatusCode::FORBIDDEN)
        );
        assert_eq!(
            count(&state, "SELECT COUNT(*) FROM users WHERE username='alice'").await,
            0
        );
        id.groups_missing = false;
        id.groups = vec!["eng".into(), "staff".into(), "other".into()];
        let mut events = state.hub.subscribe();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(assignment().await, (Some(profile), Some("sso_rule".into())));
        let user = db::get_user(&state.db, "alice").await.unwrap().unwrap();
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(event,
                WsEvent::PolicyChanged { uid: Some(uid), username: Some(name), .. }
                    if uid == user.uid && name == "alice"
            ))
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM sso_user_groups WHERE grp='other'"
            )
            .await,
            0
        );
        id.groups.clear();
        id.groups_missing = true;
        for _ in 0..2 {
            sign_in(&state, &id, None).await.unwrap();
        }
        assert_eq!(assignment().await.0, Some(profile));
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM instance_audit WHERE action='sso.groups_missing'"
            )
            .await,
            1
        );
        id.groups_missing = false;
        let tokens = count(&state, "SELECT COUNT(*) FROM tokens").await;
        id.display = Some("Changed".into());
        let mut failed_events = state.hub.subscribe();
        let error = sign_in(&state, &id, None).await.err().unwrap();
        assert_eq!(error.status(), axum::http::StatusCode::FORBIDDEN);
        assert_eq!(
            error.error(),
            "Your account isn't set up for this instance yet. Ask the people who run it."
        );
        assert!(error.reason().is_none());
        assert_eq!(assignment().await.0, Some(profile));
        assert_eq!(
            db::get_user(&state.db, "alice")
                .await
                .unwrap()
                .unwrap()
                .display_name,
            user.display_name
        );
        assert_eq!(
            effective_groups(&state.db, "alice").await.unwrap(),
            BTreeSet::from(["staff".into(), "eng".into()])
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM profile_jobs WHERE kind='apply'"
            )
            .await,
            1
        );
        assert!(failed_events.try_recv().is_err());
        assert_eq!(count(&state, "SELECT COUNT(*) FROM tokens").await, tokens);
        sqlx::query("INSERT INTO settings(key,value) VALUES('sso_unmatched','Default') ON CONFLICT(key) DO UPDATE SET value='Default'").execute(&state.db).await.unwrap();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(assignment().await, (None, Some("sso_rule".into())));
        for source in ["file", "site"] {
            sqlx::query("UPDATE users SET profile_source=$1 WHERE username='alice'")
                .bind(source)
                .execute(&state.db)
                .await
                .unwrap();
            id.groups = vec!["staff".into()];
            sign_in(&state, &id, None).await.unwrap();
            assert_eq!(assignment().await, (None, Some(source.into())));
        }
        let mut conn = state.db.acquire().await.unwrap();
        assert_eq!(
            release_profile_pin(&mut conn, "alice").await.unwrap(),
            (Some(profile), Some("sso_rule"))
        );
        drop(conn);
        temp.done(state).await;
    }
}

async fn profile_rules(state: &AppState) -> i64 {
    let profile = sqlx::query_scalar(
        "INSERT INTO profiles(name,name_key,config_key,created_at,updated_at)
         VALUES('Writers','writers','staff-key',1,1) RETURNING id",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    let rules =
        json!([{"group":"staff","profile":"staff-key"},{"group":"eng","profile":"Default"}]);
    sqlx::query("INSERT INTO settings(key,value) VALUES('sso_group_profiles',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(rules.to_string()).execute(&state.db).await.unwrap();
    profile
}

#[tokio::test]
async fn archived_key_stays_with_existing_members_and_cannot_redirect_new_ones() {
    for (mut state, temp) in each_db("sso_archived_key").await {
        let mut id = configure(&mut state);
        let profile = profile_rules(&state).await;
        id.groups = vec!["staff".into()];
        sign_in(&state, &id, None).await.unwrap();
        sqlx::query("UPDATE profiles SET archived_at=1 WHERE id=$1")
            .bind(profile)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('staff-key','staff-key',1,1)")
            .execute(&state.db).await.unwrap();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT profile_id FROM users WHERE username='alice'"
            )
            .await,
            profile
        );
        id.subject = oidc_key("other");
        id.username_claim = Some("bob".into());
        let denied = sign_in(&state, &id, None).await.err().unwrap();
        assert_eq!(denied.status(), axum::http::StatusCode::FORBIDDEN);
        assert!(db::get_user(&state.db, "bob").await.unwrap().is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn failed_assignment_withdraws_expired_roles_without_admitting_new_ones() {
    for (mut state, temp) in each_db("sso_profile_failure").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        id.groups = vec!["eng".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 2);
        let rules = json!([{"group":"all","profile":"removed"}]);
        sqlx::query("INSERT INTO settings(key,value) VALUES('sso_group_profiles',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(rules.to_string()).execute(&state.db).await.unwrap();
        sqlx::query("UPDATE sso_user_groups SET grp='all',alias_key=NULL WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        let err = reconcile(&state, "alice").await.unwrap_err();
        assert_eq!(err.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM sso_grants").await, 0);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM user_roles WHERE username='alice'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE username='alice' AND server='rchat'"
            )
            .await,
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn no_match_refuses_by_default_without_consuming_the_first_admin() {
    for (mut state, temp) in each_db("sso_no_match").await {
        let mut id = configure(&mut state);
        profile_rules(&state).await;
        id.groups = vec!["Staff".into()]; // Group matching is case-sensitive.
        let denial = sign_in(&state, &id, None).await.err().unwrap();
        assert_eq!(denial.status(), axum::http::StatusCode::FORBIDDEN);
        for sql in [
            "SELECT COUNT(*) FROM users",
            "SELECT COUNT(*) FROM sso_links",
            "SELECT COUNT(*) FROM tokens",
            "SELECT COUNT(*) FROM profile_jobs",
            "SELECT COUNT(*) FROM instance_audit WHERE action='profile.assign'",
        ] {
            assert_eq!(count(&state, sql).await, 0, "{sql}");
        }
        id.groups = vec!["staff".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT is_site_admin FROM users WHERE username='alice'"
            )
            .await,
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_directory_account_records_the_source_of_the_first_matching_group() {
    for (mut state, temp) in each_db("sso_rule_source").await {
        let mut id = configure(&mut state);
        sign_in(&state, &id, None).await.unwrap();
        let profile = profile_rules(&state).await;
        for sql in [
            "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at) VALUES('user','alice','alice',1,1)",
            "INSERT INTO scim_groups(id,display_name,external_id,created_at,updated_at) VALUES('group','Engineering','eng',1,1)",
            "INSERT INTO scim_group_members(group_id,username) VALUES('group','alice')",
        ] {
            sqlx::query(sql).execute(&state.db).await.unwrap();
        }
        let assignment = || async {
            sqlx::query_as::<_, (Option<i64>, String)>(
                "SELECT profile_id,profile_source FROM users WHERE username='alice'",
            )
            .fetch_one(&state.db)
            .await
            .unwrap()
        };
        id.groups = vec!["staff".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(assignment().await, (Some(profile), "sso_rule".into()));
        id.groups.clear();
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(assignment().await, (None, "scim_rule".into()));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn overage_keeps_the_profile() {
    use crate::sso::{config::SsoConfig, fake_idp::FakeIdp, flow, jwt::Alg};
    let idp = FakeIdp::start(Alg::EdDsa).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for (state, temp) in each_db("sso_overage").await {
        let state = state
            .with_instance(crate::instance::Instance::ephemeral_at(
                "http://localhost:3000",
            ))
            .with_sso(Arc::new(
                Sso::new(SsoConfig {
                    providers: vec![idp.provider_config("one")],
                    ..Default::default()
                })
                .unwrap(),
            ));
        let provider = state.sso.provider("one").unwrap();
        let profile = profile_rules(&state).await;
        for (claims, missing) in [
            (json!({"groups":["staff"]}), false),
            (json!({"_claim_names":{"groups":"src1"}}), true),
            (json!({"groups":["eng"],"hasgroups":true}), true),
        ] {
            idp.set_claims(claims);
            let start = flow::begin(
                &state,
                &provider,
                flow::NewFlow {
                    confirm: false,
                    kind: flow::FlowKind::Login,
                    ret: flow::Return::Web,
                    challenge: rchat_identity::pkce::challenge_of(&crate::api::auth::new_token()),
                    user: None,
                    session_key: None,
                },
            )
            .await
            .unwrap();
            let response = client.get(start).send().await.unwrap();
            let callback = url::Url::parse(
                response.headers()[reqwest::header::LOCATION]
                    .to_str()
                    .unwrap(),
            )
            .unwrap();
            let params = callback.query_pairs().collect::<BTreeMap<_, _>>();
            let (_, code) = flow::finish(&state, &provider, &params["state"], &params["code"])
                .await
                .map_err(|(_, e)| e)
                .unwrap();
            let app = flow::take_code(&state.db, &code, state.clock.unix())
                .await
                .unwrap();
            assert_eq!(app.identity.groups_missing, missing);
            sign_in(&state, &app.identity, None).await.unwrap();
            assert_eq!(
                effective_groups(&state.db, "river").await.unwrap(),
                BTreeSet::from(["staff".into()])
            );
        }
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        assert_eq!(
            count(
                &state,
                "SELECT profile_id FROM users WHERE username='river'"
            )
            .await,
            profile
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM instance_audit WHERE action='sso.groups_missing' AND target='river' AND actor IS NULL").await, 1);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn no_match_profile_setting_precedes_auto_joins_and_covers_empty_snapshots_at_startup() {
    for (mut state, temp) in each_db("sso_fallback").await {
        let mut id = configure(&mut state);
        seed(&state).await;
        let profile = profile_rules(&state).await;
        sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,'servers_scope','\"listed\"'),($1,'password_login','false')")
            .bind(profile).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO profile_servers(profile_id,server,listed,auto_join) VALUES($1,'rchat',1,1)")
            .bind(profile).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('sso_unmatched','staff-key') ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .execute(&state.db).await.unwrap();
        id.groups_missing = true;
        id.groups = vec!["eng".into()];
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT profile_id FROM users WHERE username='alice'"
            )
            .await,
            profile
        );
        assert!(
            effective_groups(&state.db, "alice")
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query("UPDATE settings SET value='Default' WHERE key='sso_unmatched'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(reconcile_all(&state).await.unwrap(), 1);
        assert_eq!(count(&state, "SELECT COUNT(*) FROM users WHERE username='alice' AND profile_id IS NULL AND profile_source='sso_rule'").await, 1);
        id.groups_missing = false;
        id.groups.push("staff".into());
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE username='alice' AND server='eng'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM members WHERE username='alice' AND server='rchat'"
            )
            .await,
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn startup_cannot_treat_an_omitted_claim_on_a_link_as_an_empty_list() {
    for (mut state, temp) in each_db("sso_missing_restart").await {
        let mut id = configure(&mut state);
        sign_in(&state, &id, None).await.unwrap();
        let profile = profile_rules(&state).await;
        sqlx::query("UPDATE users SET profile_id=$1,profile_source='code' WHERE username='alice'")
            .bind(profile)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('sso_unmatched','Default') ON CONFLICT(key) DO UPDATE SET value='Default'")
            .execute(&state.db).await.unwrap();
        id.groups_missing = true;
        sign_in(&state, &id, None).await.unwrap();
        reconcile_all(&state).await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT profile_id FROM users WHERE username='alice' AND profile_source='code'"
            )
            .await,
            profile
        );
        id.groups_missing = false;
        sign_in(&state, &id, None).await.unwrap();
        assert_eq!(count(&state,"SELECT COUNT(*) FROM users WHERE username='alice' AND profile_id IS NULL AND profile_source='sso_rule'").await,1);
        temp.done(state).await;
    }
}
