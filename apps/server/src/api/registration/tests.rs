use axum::http::StatusCode;
use serde_json::{Value, json};

use super::admin::{self, Issuer, RegistrationTerms};
use super::*;
use crate::api::auth::{AuthResp, register};
use crate::api::reauth::{AuthedSession, Session};
use crate::api::test_util::{done, each_db, temp_state_env};
use crate::db::{NewUser, get_user};

const CODE: &str = "spring-term-class";

async fn sign_up(state: &AppState, name: &str, code: Option<&str>) -> Result<AuthResp, ApiError> {
    let req=serde_json::from_value(json!({"username":name,"password":"application test password","avatar_kind":"identicon","code":code})).unwrap();
    register(State(state.clone()), Default::default(), Json(req))
        .await
        .map(|Json(auth)| auth)
}

async fn check(state: &AppState, raw: &str) -> Result<Value, ApiError> {
    let Json(answer) = check_registration_code(
        State(state.clone()),
        Json(CheckRegistrationCode { code: raw.into() }),
    )
    .await?;
    Ok(serde_json::to_value(answer).unwrap())
}

async fn root(state: &AppState) -> Session {
    NewUser::plain("root").admin(true).add(&state.db).await;
    let token = crate::api::auth::new_token();
    let created_at = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'root',$2)")
        .bind(crate::db::secret_key(&token))
        .bind(created_at)
        .execute(&state.db)
        .await
        .unwrap();
    Session {
        token,
        created_at,
        user: get_user(&state.db, "root").await.unwrap().unwrap(),
    }
}

fn terms(data: Value) -> RegistrationTerms {
    serde_json::from_value(data).unwrap()
}

#[tokio::test]
async fn registration_management_rechecks_the_session_and_file_ownership() {
    use axum::extract::Path;
    for (state, db) in each_db("registration_actor").await {
        let actor = root(&state).await;
        let issuer = Issuer::Site(&actor);
        let now = state.clock.unix();
        let made = admin::issue(&state.db, 10, issuer, terms(json!({"code": CODE})), now)
            .await
            .unwrap();
        let id = made.registration.id;
        let edit = || {
            admin::edit_registration_code(
                State(state.clone()),
                AuthedSession(actor.clone()),
                Path(id),
                Json(terms(json!({"label":"replaced"}))),
            )
        };
        let inspect = || {
            admin::get_registration_code(
                State(state.clone()),
                AuthedSession(actor.clone()),
                Path(id),
            )
        };
        sqlx::query("UPDATE registration_codes SET source='file',config_key='class' WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        for error in [
            edit().await.err().unwrap(),
            admin::revoke(&state.db, issuer, id, now).await.unwrap_err(),
            admin::issue(&state.db, 10, issuer, terms(json!({"code":CODE})), now)
                .await
                .err()
                .unwrap(),
        ] {
            assert_eq!(error.error(), "Set in the config file");
        }
        assert_eq!(inspect().await.unwrap().0.id, id);
        sqlx::query("UPDATE registration_codes SET source='site',config_key=NULL WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM tokens WHERE username='root'")
            .execute(&state.db)
            .await
            .unwrap();
        for error in [
            inspect().await.err().unwrap(),
            edit().await.err().unwrap(),
            admin::revoke(&state.db, issuer, id, now).await.unwrap_err(),
            admin::issue(&state.db, 10, issuer, RegistrationTerms::default(), now)
                .await
                .err()
                .unwrap(),
        ] {
            assert_eq!(error.status(), StatusCode::NOT_FOUND);
        }
        let unchanged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM registration_codes WHERE revoked_at IS NULL AND label IS NULL",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(unchanged, 1);
        db.done(state).await;
    }
}

#[tokio::test]
async fn only_failed_lookups_count_and_successful_registration_refunds_the_address() {
    let (state, path) = crate::api::test_util::temp_state("registration_wait").await;
    let state = state
        .with_clock(crate::clock::Clock::fixed(crate::db::now()))
        .with_limits(std::sync::Arc::new(crate::limits::Limits {
            code_tries_per_address_hour: 10,
            code_tries_per_network_hour: 100,
            ..Default::default()
        }));
    let root = root(&state).await;
    let made = admin::issue(
        &state.db,
        10,
        Issuer::Site(&root),
        RegistrationTerms::default(),
        state.clock.unix(),
    )
    .await
    .unwrap();
    let valid = made.code.expose();
    let malformed = check(&state, "bad").await.unwrap_err();
    for _ in 0..15 {
        assert_eq!(
            check(&state, "bad").await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
    for _ in 0..10 {
        assert_eq!(check(&state, CODE).await.unwrap_err().1, malformed.1);
    }
    assert!(check(&state, valid).await.is_ok());
    assert_eq!(check(&state, CODE).await.unwrap_err().1, malformed.1);
    let refused = check(&state, valid).await.unwrap_err();
    assert_eq!(refused.0, StatusCode::TOO_MANY_REQUESTS);
    let reason = refused.2.unwrap();
    assert_eq!(reason.kind, crate::api::ReasonKind::Limit);
    assert_eq!(reason.control.as_deref(), Some("registration_codes"));
    assert_eq!(reason.retry_after, Some(2));
    assert!(matches!(
        sign_up(&state, "alice", Some(valid)).await,
        Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _))
    ));
    assert!(
        budget::as_client([127, 0, 0, 2].into(), check(&state, valid))
            .await
            .is_ok()
    );
    state.clock.advance(2);
    sign_up(&state, "alice", Some(valid)).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            check(&state, CODE).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        check(&state, CODE).await.unwrap_err().0,
        StatusCode::TOO_MANY_REQUESTS
    );
    state.clock.advance(3600);
    assert_eq!(
        check(&state, CODE).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_code_can_enable_password_signin_when_default_disables_it() {
    let (state, path) = temp_state_env(
        "registration_profile_override",
        &[
            ("AUTH_REGISTRATION", "codes"),
            ("AUTH_PASSWORD_LOGIN", "off"),
        ],
    )
    .await;
    assert!(matches!(
        sign_up(&state, "reader", None).await,
        Err(ApiError(StatusCode::BAD_REQUEST, _, _))
    ));
    let id: i64=sqlx::query_scalar("INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('Readers','readers',1,1) RETURNING id")
        .fetch_one(&state.db).await.unwrap();
    sqlx::query(
        "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'password_login','true')",
    )
    .bind(id)
    .execute(&state.db)
    .await
    .unwrap();
    let made = admin::issue(
        &state.db,
        10,
        Issuer::Console { admin: false },
        terms(json!({"profile_id":id})),
        state.clock.unix(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE profiles SET archived_at=2 WHERE id=$1")
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
    let code = made.code.expose();
    assert!(check(&state, code).await.is_ok());
    sign_up(&state, "reader", Some(code)).await.unwrap();
    let login =
        serde_json::from_value(json!({"username":"reader","password":"application test password"}))
            .unwrap();
    let _ = crate::api::auth::login_at(&state, login, state.clock.unix())
        .await
        .unwrap();
    done(state, path).await;
}

#[tokio::test]
async fn a_one_use_code_admits_exactly_one_account_and_never_reveals_the_issuer_label() {
    for (state, db) in each_db("registration_race").await {
        let issuer = root(&state).await;
        let made = admin::issue(
            &state.db,
            1,
            Issuer::Site(&issuer),
            terms(json!({"code":"  Spring-Term-Class  ","label":"internal note"})),
            state.clock.unix(),
        )
        .await
        .unwrap();
        assert_eq!(made.code.expose(), CODE);
        let id = made.registration.id;
        let preview = check(&state, "SPRING-term-class").await.unwrap();
        assert_eq!(preview["ok"], true);
        assert_eq!(preview["label"], Value::Null);
        assert!(preview.get("uses").is_none());
        assert!(!preview.to_string().contains("internal note"));
        assert!(sign_up(&state, "root", Some(CODE)).await.is_err());
        assert!(check(&state, CODE).await.is_ok());
        let (left, right) = tokio::join!(
            sign_up(&state, "reader", Some(CODE)),
            sign_up(&state, "writer", Some(CODE))
        );
        assert_ne!(left.is_ok(), right.is_ok());
        let loser = left.err().or_else(|| right.err()).unwrap();
        let malformed = check(&state, "bad").await.unwrap_err();
        let exhausted = check(&state, CODE).await.unwrap_err();
        assert_eq!((loser.0, loser.1), (malformed.0, malformed.1.clone()));
        assert_eq!((malformed.0, malformed.1), (exhausted.0, exhausted.1));
        assert!(exhausted.2.is_none());
        let (uses,registered):(i64,i64)=sqlx::query_as("SELECT uses,(SELECT COUNT(*) FROM users WHERE registered_with=$1) FROM registration_codes WHERE id=$1")
            .bind(id).fetch_one(&state.db).await.unwrap();
        assert_eq!((uses, registered), (1, 1));
        let event: String = sqlx::query_scalar(
            "SELECT detail FROM instance_audit WHERE action='registration.code_use'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&event).unwrap()["code"], id);
        assert!(!event.contains(CODE));
        let stored: String =
            sqlx::query_scalar("SELECT lookup FROM registration_codes WHERE id=$1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(stored.len(), 64);
        assert!(!stored.contains(CODE));
        db.done(state).await;
    }
}

#[tokio::test]
async fn revoked_and_spent_codes_keep_their_id_and_use_count_on_reissue() {
    for (state, db) in each_db("registration_reissue").await {
        let root = root(&state).await;
        let issuer = Issuer::Site(&root);
        let at = state.clock.unix();
        let issue = |limit| {
            admin::issue(
                &state.db,
                1,
                issuer,
                terms(json!({"code":CODE,"max_uses":limit})),
                at,
            )
        };
        let made = issue(1).await.unwrap();
        let id = made.registration.id;
        sign_up(&state, "one", Some(CODE)).await.unwrap();
        assert!(issue(1).await.is_err());
        let revived = issue(2).await.unwrap();
        assert_eq!(revived.registration.id, id);
        assert_eq!(
            serde_json::to_value(revived.registration).unwrap()["uses"],
            1
        );
        admin::revoke(&state.db, issuer, id, at).await.unwrap();
        assert_eq!(
            check(&state, CODE).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        let revived = issue(2).await.unwrap();
        assert_eq!(revived.registration.id, id);
        assert!(
            admin::issue(&state.db, 1, issuer, RegistrationTerms::default(), at)
                .await
                .is_err()
        );
        sign_up(&state, "two", Some(CODE)).await.unwrap();
        assert!(sign_up(&state, "three", Some(CODE)).await.is_err());
        let rows = serde_json::to_value(admin::list(&state.db, None, at).await.unwrap()).unwrap();
        assert_eq!(rows["items"][0]["status"], "used_up");
        assert_eq!(rows["items"][0]["uses"], 2);
        assert_eq!(rows["items"].as_array().unwrap().len(), 1);
        assert!(!rows.to_string().contains(CODE));
        db.done(state).await;
    }
}

#[tokio::test]
async fn administrator_codes_cannot_be_issued_or_spent_when_signup_is_closed() {
    for (state, db) in each_db("registration_closed").await {
        let issue = || {
            admin::issue(
                &state.db,
                10,
                Issuer::Console { admin: true },
                RegistrationTerms::default(),
                state.clock.unix(),
            )
        };
        let made = issue().await.unwrap();
        for mode in ["sso", "closed"] {
            crate::api::test_util::site_sets(&state, json!({"registration":mode})).await;
            assert!(matches!(
                issue().await,
                Err(ApiError(StatusCode::BAD_REQUEST, _, _))
            ));
            assert_eq!(
                check(&state, made.code.expose()).await.unwrap_err().0,
                StatusCode::NOT_FOUND
            );
            assert!(matches!(
                sign_up(&state, "late", Some(made.code.expose())).await,
                Err(ApiError(StatusCode::NOT_FOUND, _, _))
            ));
        }
        let uses: i64 = sqlx::query_scalar("SELECT uses FROM registration_codes WHERE id=$1")
            .bind(made.registration.id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(uses, 0);
        assert!(get_user(&state.db, "late").await.unwrap().is_none());
        db.done(state).await;
    }
}

#[tokio::test]
async fn code_only_signup_does_not_promote_the_first_ordinary_account() {
    let (state, path) =
        temp_state_env("registration_first", &[("AUTH_REGISTRATION", "codes")]).await;
    let missing = sign_up(&state, "alice", None).await.err().unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert_eq!(missing.error(), "Sign-up needs a registration code");
    assert!(missing.reason().is_none());
    let first = admin::issue(
        &state.db,
        3,
        Issuer::Console { admin: false },
        RegistrationTerms::default(),
        state.clock.unix(),
    )
    .await
    .unwrap();
    sign_up(&state, "alice", Some(first.code.expose()))
        .await
        .unwrap();
    assert!(
        !get_user(&state.db, "alice")
            .await
            .unwrap()
            .unwrap()
            .is_site_admin
    );
    let admin = admin::issue(
        &state.db,
        3,
        Issuer::Console { admin: true },
        RegistrationTerms::default(),
        state.clock.unix(),
    )
    .await
    .unwrap();
    let metadata = serde_json::to_value(&admin.registration).unwrap();
    assert_eq!(metadata["max_uses"], 1);
    assert_eq!(
        metadata["expires_at"].as_i64().unwrap() - metadata["created_at"].as_i64().unwrap(),
        86400
    );
    sign_up(&state, "bob", Some(admin.code.expose()))
        .await
        .unwrap();
    assert!(
        get_user(&state.db, "bob")
            .await
            .unwrap()
            .unwrap()
            .is_site_admin
    );
    assert!(
        sign_up(&state, "carol", Some(admin.code.expose()))
            .await
            .is_err()
    );
    done(state, path).await;
}

#[tokio::test]
async fn spend_rechecks_changed_profile_and_rolls_back_unusable_terms() {
    for (state, db) in each_db("registration_recheck").await {
        let now = state.clock.unix();
        let made = admin::issue(
            &state.db,
            10,
            Issuer::Console { admin: false },
            RegistrationTerms::default(),
            now,
        )
        .await
        .unwrap();
        let secret = Secret::from(made.code.expose().as_str());
        let code = lookup(&state, &secret, Registration::Open).await.unwrap();
        preview(&state, &code).await.unwrap();
        let profile: i64 = sqlx::query_scalar(
            "INSERT INTO profiles(name,name_key,created_at,updated_at)
             VALUES('Later','later',1,1) RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        sqlx::query("UPDATE registration_codes SET profile_id=$1 WHERE id=$2")
            .bind(profile)
            .bind(made.registration.id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'password_login','false')",
        )
        .bind(profile)
        .execute(&state.db)
        .await
        .unwrap();
        let mut tx = crate::db::begin_write(&state.db).await.unwrap();
        current_mode(&mut tx, true).await.unwrap();
        let error = spend(&state, &mut tx, &code, &[], now).await.err().unwrap();
        assert_eq!(error.reason().unwrap().field.as_deref(), Some("code"));
        tx.rollback().await.unwrap();
        let terms: (i64, Option<i64>) =
            sqlx::query_as("SELECT uses,used_up_at FROM registration_codes WHERE id=$1")
                .bind(made.registration.id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(terms, (0, None));
        sqlx::query("DELETE FROM profile_values WHERE profile_id=$1")
            .bind(profile)
            .execute(&state.db)
            .await
            .unwrap();
        sign_up(&state, "alice", Some(made.code.expose()))
            .await
            .unwrap();
        let (assigned, admin, jobs): (i64, i64, i64) = sqlx::query_as(
            "SELECT u.profile_id,u.is_site_admin,(SELECT COUNT(*) FROM profile_jobs j
             WHERE j.uid=u.uid AND j.kind='apply' AND j.status='running')
             FROM users u WHERE u.username='alice'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!((assigned, admin, jobs), (profile, 1, 1));
        db.done(state).await;
    }
}

#[tokio::test]
async fn closed_registration_hides_a_live_code_despite_a_warm_settings_cache() {
    for (state, db) in each_db("registration_stale").await {
        let made = admin::issue(
            &state.db,
            10,
            Issuer::Console { admin: true },
            RegistrationTerms::default(),
            state.clock.unix(),
        )
        .await
        .unwrap();
        assert!(check(&state, made.code.expose()).await.is_ok());
        sqlx::query("INSERT INTO settings(key,value) VALUES('registration','closed') ON CONFLICT(key) DO UPDATE SET value='closed'")
            .execute(&state.db).await.unwrap();
        assert_eq!(
            check(&state, made.code.expose())
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(matches!(
            sign_up(&state, "nobody", Some(made.code.expose())).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        assert!(get_user(&state.db, "nobody").await.unwrap().is_none());
        db.done(state).await;
    }
}

#[tokio::test]
async fn signup_uses_current_profile_terms_and_revision_triggers() {
    for (state, db) in each_db("registration_profile").await {
        let root = root(&state).await;
        let now = state.clock.unix();
        let id:i64=sqlx::query_scalar("INSERT INTO profiles(name,name_key,label,created_at,updated_at) VALUES('Class','class','School',1,1) RETURNING id").fetch_one(&state.db).await.unwrap();
        let made = admin::issue(
            &state.db,
            10,
            Issuer::Site(&root),
            terms(json!({"profile_id":id,"servers":["rchat"]})),
            now,
        )
        .await
        .unwrap();
        let raw = made.code.expose();
        let seen = check(&state, raw).await.unwrap();
        assert_eq!(seen["label"], "School");
        assert_eq!(seen["servers"].as_array().unwrap().len(), 1);
        sqlx::query(
            "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'password_login','false')",
        )
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
        let disabled = check(&state, raw).await.unwrap_err();
        assert_eq!(
            disabled.reason().and_then(|reason| reason.field.as_deref()),
            Some("code")
        );
        assert!(
            matches!(sign_up(&state, "reader", Some(raw)).await, Err(ApiError(StatusCode::BAD_REQUEST, ref message, _)) if message == &disabled.1)
        );
        sqlx::query("DELETE FROM profile_values WHERE profile_id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let rev: i64 = sqlx::query_scalar("SELECT rev FROM profiles WHERE id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(rev, 3);
        sign_up(&state, "reader", Some(raw)).await.unwrap();
        let membership: (i64, String, i64) = sqlx::query_as(
            "SELECT profile_id,profile_source,registered_with FROM users WHERE username='reader'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(membership, (id, "code".to_string(), made.registration.id));
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'calls','false',1 FROM users WHERE username='reader'").execute(&state.db).await.unwrap();
        let policy_rev: i64 =
            sqlx::query_scalar("SELECT policy_rev FROM users WHERE username='reader'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(policy_rev, 1);
        db.done(state).await;
    }
}
