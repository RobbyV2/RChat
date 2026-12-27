use super::*;
use crate::api::test_util::each_db;
use crate::api::{Authed, admin_users};
use crate::db::NewUser;
use serde_json::Value;

async fn session(state: &AppState, name: &str, admin: bool) -> Session {
    let hash = auth::hash_password("test-password").await.unwrap();
    NewUser::plain(name)
        .admin(admin)
        .hash(&hash)
        .add(&state.db)
        .await;
    let token = format!("session-{name}");
    let created_at = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1,$2,$3)")
        .bind(db::secret_key(&token))
        .bind(name)
        .bind(created_at)
        .execute(&state.db)
        .await
        .unwrap();
    Session {
        user: db::get_user(&state.db, name).await.unwrap().unwrap(),
        token,
        created_at,
    }
}

fn console(name: &str, grant: bool) -> Change<'_> {
    Change {
        name,
        actor: None,
        grant,
        confirm_last: false,
        minimum: 1,
        at: db::now(),
    }
}

fn proof() -> ReAuthBody {
    serde_json::from_value(json!({"password":"test-password"})).unwrap()
}

#[tokio::test]
async fn granting_admin_requires_confirmation_and_ends_existing_sessions() {
    for (state, db) in each_db("site_admin_grant").await {
        let root = session(&state, "root", true).await;
        let pat = session(&state, "pat", false).await;
        assert!(matches!(
            list(State(state.clone()), AuthedSession(pat.clone())).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        let grant_pat = |reauth| {
            grant(
                State(state.clone()),
                AuthedSession(root.clone()),
                Json(GrantSiteAdmin {
                    username: "Pat".into(),
                    reauth,
                }),
            )
        };
        let recent = serde_json::from_value(json!({"fresh_session":true})).unwrap();
        assert!(matches!(
            grant_pat(recent).await,
            Err(ApiError(StatusCode::UNAUTHORIZED, _, _))
        ));
        let _ = grant_pat(proof()).await.unwrap();
        let Json(result) = list(State(state.clone()), AuthedSession(root.clone()))
            .await
            .unwrap();
        assert_eq!(result.admins.len(), 2);
        assert_eq!(result.admins[0].uid, pat.user.uid);
        assert_eq!(result.admins[0].source, "site");
        assert_eq!(result.admins[0].added_by.as_deref(), Some("root"));
        assert!(result.admins.iter().all(|a| a.usable));
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tokens WHERE username='pat'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(sessions, 0);
        db.done(state).await;
    }
}

#[tokio::test]
async fn minimum_checks_effective_protections_and_never_counts_a_temporary_password() {
    for (state, db) in each_db("site_admin_min").await {
        let root = session(&state, "root", true).await;
        session(&state, "other", true).await;
        let revoke = || console("root", false).commit(&state.db, &state.sso.config);
        sqlx::query("INSERT INTO temp_passwords(username,issued_at) VALUES('other',1)")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(revoke().await.unwrap_err().0, StatusCode::CONFLICT);
        sqlx::query("DELETE FROM temp_passwords")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'require_totp','true',1 FROM users WHERE username='other'")
            .execute(&state.db).await.unwrap();
        assert_eq!(revoke().await.unwrap_err().0, StatusCode::CONFLICT);
        sqlx::query("DELETE FROM user_policy")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(revoke().await.unwrap());
        assert!(matches!(
            list(State(state.clone()), AuthedSession(root)).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        let mut last = console("other", false);
        last.minimum = 0;
        assert_eq!(
            last.commit(&state.db, &state.sso.config)
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let mut confirmed = console("other", false);
        confirmed.minimum = 0;
        confirmed.confirm_last = true;
        assert!(
            confirmed
                .commit(&state.db, &state.sso.config)
                .await
                .unwrap()
        );
        assert!(
            console("root", true)
                .commit(&state.db, &state.sso.config)
                .await
                .unwrap()
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn a_settings_edit_cannot_remove_every_password_sign_in_path() {
    for (state, db) in each_db("site_admin_switch").await {
        let root = session(&state, "root", true).await;
        let change = || {
            crate::api::admin::patch_settings(
                State(state.clone()),
                Authed(root.user.clone()),
                Json(serde_json::from_value(json!({"password_login": false})).unwrap()),
            )
        };
        let error = change().await.err().unwrap();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert_eq!(error.1, rchat_identity::protections::NO_ADMIN_LEFT);
        assert!(
            settings_on(&mut state.db.acquire().await.unwrap())
                .await
                .unwrap()
                .password_login
        );
        crate::api::test_util::allow_password(&state, "root").await;
        let _ = change().await.unwrap();
        assert!(
            !settings_on(&mut state.db.acquire().await.unwrap())
                .await
                .unwrap()
                .password_login
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn a_removed_sign_in_provider_does_not_keep_an_administrator_usable() {
    for (state, db) in each_db("site_admin_stale_link").await {
        session(&state, "root", true).await;
        NewUser::plain("old")
            .admin(true)
            .hash(db::NO_PASSWORD_HASH)
            .add(&state.db)
            .await;
        sqlx::query(
            "INSERT INTO sso_links(issuer,subject,provider,username,linked_at,last_login_at)
             VALUES('https://retired.example','old-id','retired','old',0,0)",
        )
        .execute(&state.db)
        .await
        .unwrap();
        let denied = console("root", false)
            .commit(&state.db, &state.sso.config)
            .await
            .unwrap_err();
        assert_eq!(denied.0, StatusCode::CONFLICT);
        assert!(
            db::get_user(&state.db, "root")
                .await
                .unwrap()
                .unwrap()
                .is_site_admin
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn file_policy_and_actor_recheck_serialize_role_changes() {
    for (state, db) in each_db("site_admin_file").await {
        let root = session(&state, "root", true).await;
        let other = session(&state, "other", true).await;
        let third = session(&state, "third", false).await;
        sqlx::query("INSERT INTO settings(key,value,source) VALUES('site_admins_exclusive','1','file') ON CONFLICT(key) DO UPDATE SET value='1',source='file'")
            .execute(&state.db).await.unwrap();
        assert_eq!(
            console("third", true)
                .commit(&state.db, &state.sso.config)
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("DELETE FROM settings WHERE key='site_admins_exclusive'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE users SET site_admin_locked=1 WHERE username='other'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            console("other", false)
                .commit(&state.db, &state.sso.config)
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("UPDATE users SET site_admin_locked=0 WHERE username='other'")
            .execute(&state.db)
            .await
            .unwrap();
        let pending = Change {
            actor: Some((&other, third.user.uid)),
            ..console("third", true)
        };
        let _ = revoke(
            State(state.clone()),
            AuthedSession(root),
            Path("Other".into()),
            Json(RevokeSiteAdmin {
                reauth: proof(),
                confirm_last: false,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            pending
                .commit(&state.db, &state.sso.config)
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        assert!(
            !db::get_user(&state.db, "third")
                .await
                .unwrap()
                .unwrap()
                .is_site_admin
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn another_administrator_is_changed_only_with_a_proof() {
    for (state, db) in each_db("site_admin_action").await {
        let root = session(&state, "root", true).await;
        session(&state, "other", true).await;
        let raw = || Authed(root.user.clone());
        let path = || Path("other".to_owned());
        let context = || State(state.clone());
        assert!(
            admin_users::sign_out(context(), raw(), path())
                .await
                .is_err()
        );
        assert!(
            admin_users::reset_password(context(), raw(), path())
                .await
                .is_err()
        );
        assert!(
            crate::api::admin::delete_user(context(), raw(), path())
                .await
                .is_err()
        );
        let ban = serde_json::from_value(json!({"username":"other"})).unwrap();
        assert!(
            crate::api::admin::ban_user(context(), raw(), Json(ban))
                .await
                .is_err()
        );
        let act = |reauth: Value| {
            actions::manage(
                context(),
                AuthedSession(root.clone()),
                path(),
                Json(
                    serde_json::from_value(json!({"action":"temp_password","reauth":reauth}))
                        .unwrap(),
                ),
            )
        };
        assert!(act(json!({"fresh_session":true})).await.is_err());
        assert!(
            db::temp_password(&state.db, "other")
                .await
                .unwrap()
                .is_none()
        );
        let Json(answer) = act(json!({"password":"test-password"})).await.unwrap();
        assert!(json!(answer)["password"]["temp_password"].is_string());
        assert!(
            db::temp_password(&state.db, "other")
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM tokens WHERE username='other'")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn host_can_list_grant_and_revoke_without_an_existing_administrator() {
    let path = db::temp_db_path("site_admin_cli");
    let cfg = crate::config::AppConfig::from_map(&[
        ("DATABASE_URL", path.to_str().unwrap()),
        ("SITE_ADMINS_MIN", "0"),
    ])
    .unwrap();
    let database = db::open_with(cfg.database_url(), &cfg.db_options())
        .await
        .unwrap();
    NewUser::plain("pat")
        .hash("fixture-hash")
        .add(&database)
        .await;
    run(
        &cfg,
        AdminCommand::Grant {
            name: "Pat".to_owned(),
        },
    )
    .await
    .unwrap();
    let output = run(&cfg, AdminCommand::List).await.unwrap();
    let admins = serde_json::from_str::<Value>(&output).unwrap();
    assert_eq!(admins["admins"][0]["source"], "console");
    assert_eq!(admins["admins"][0]["username"], "pat");
    assert_eq!(admins["admins"][0]["usable"], true);
    assert!(admins["admins"][0]["uid"].is_i64());
    run(
        &cfg,
        AdminCommand::Revoke {
            name: "Pat".to_owned(),
            confirm_last: true,
        },
    )
    .await
    .unwrap();
    assert!(
        !db::get_user(&database, "pat")
            .await
            .unwrap()
            .unwrap()
            .is_site_admin
    );
    db::close(&database).await;
}
