use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::json;

use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::{each_db, temp_state};
use crate::clock::Clock;
use crate::db::{Db, get_user, secret_key};

const T: i64 = 20_000 * 86400 + 3600;

async fn account(db: &Db, name: &str, admin: bool) -> Session {
    let hash = crate::api::auth::hash_password("a long enough password")
        .await
        .expect("hash");
    crate::db::NewUser::plain(name).hash(&hash).add(db).await;
    if admin {
        sqlx::query("UPDATE users SET is_site_admin = 1 WHERE username = $1")
            .bind(name)
            .execute(db)
            .await
            .expect("admin");
    }
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, 0)")
        .bind(secret_key(&format!("{name}-laptop")))
        .bind(name)
        .execute(db)
        .await
        .expect("session");
    Session {
        user: get_user(db, name).await.expect("load").expect(name),
        token: format!("{name}-laptop"),
        created_at: 0,
    }
}

async fn set(db: &Db, key: &str, value: &str) {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(db)
        .await
        .expect("setting");
    Settings::forget(db);
}

async fn status_of(state: &AppState, s: &Session) -> ProtectionStatus {
    let Json(status) = status(
        State(state.clone()),
        crate::api::reauth::SetupSession(s.clone()),
    )
    .await
    .unwrap_or_else(|e| panic!("status: {}", e.error()));
    status
}

#[tokio::test]
async fn a_required_key_has_its_grace_from_first_need_then_limits_the_account() {
    for (state, temp) in each_db("protections_grace").await {
        let clock = Clock::fixed(T);
        let state = state.with_clock(clock.clone());
        let db = &state.db;
        let alice = account(db, "alice", false).await;
        assert_eq!(
            status_of(&state, &alice).await,
            ProtectionStatus {
                required: Vec::new(),
                restricted: false,
                next: None,
            }
        );
        set(db, "protection_totp", "everyone").await;
        set(db, "protection_totp_grace_hours", "2").await;
        let first = status_of(&state, &alice).await;
        assert_eq!(first.required.len(), 1);
        assert_eq!(
            (
                first.required[0].key.as_str(),
                first.required[0].state.as_str(),
                first.required[0].deadline
            ),
            ("totp", "grace", Some(T + 7200))
        );
        assert_eq!(first.next.as_deref(), Some("totp"));
        clock.advance(3600);
        assert_eq!(
            status_of(&state, &alice).await.required[0].deadline,
            Some(T + 7200),
            "the grace counts from the first time it was required"
        );
        clock.advance(3600);
        let late = status_of(&state, &alice).await;
        assert_eq!(late.required[0].state, "overdue");
        assert!(late.restricted);
        let me = crate::api::auth::me_payload(db, &alice.user, T + 7200)
            .await
            .unwrap_or_else(|e| panic!("me: {}", e.error()));
        assert_eq!(
            me.protections,
            ProtectionSummary {
                unmet: vec![UnmetProtection {
                    key: "totp".to_string(),
                    deadline: None,
                }],
                restricted: true,
            }
        );
        sqlx::query("UPDATE users SET totp_at = 1 WHERE username = 'alice'")
            .execute(db)
            .await
            .expect("codes on");
        let alice = Session {
            user: get_user(db, "alice").await.expect("load").expect("alice"),
            ..alice
        };
        let met = status_of(&state, &alice).await;
        assert_eq!(met.required[0].state, "met");
        assert!(!met.restricted);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM protection_grace")
                .fetch_one(db)
                .await
                .expect("rows"),
            0,
            "a met key drops its row"
        );
        assert_eq!(
            super::super::off_at(
                &state,
                &alice,
                serde_json::from_value(json!({"password": "x", "code": "123456"})).expect("reauth"),
                T + 7300
            )
            .await
            .err()
            .map(|e| (e.status(), e.error().to_string())),
            Some((
                StatusCode::FORBIDDEN,
                "Two-factor is required here".to_string()
            ))
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn admins_scope_counts_only_site_admins_and_the_phrase_can_not_be_removed_while_required() {
    let (state, path) = temp_state("protections_scope").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let carol = account(db, "carol", true).await;
    let bob = account(db, "bob", false).await;
    set(db, "protection_backup_phrase", "admins").await;
    assert_eq!(status_of(&state, &bob).await.required.len(), 0);
    assert_eq!(
        status_of(&state, &carol).await.required[0].key,
        "backup_phrase"
    );
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'carol'")
        .bind(crate::api::test_util::PHRASE_KEY)
        .execute(db)
        .await
        .expect("phrase");
    let carol = Session {
        user: get_user(db, "carol").await.expect("load").expect("carol"),
        ..carol
    };
    let change = crate::api::auth::change_password(
        State(state.clone()),
        SetupSession(carol.clone()),
        Json(
            serde_json::from_value(json!({
                "current": {"password": "a long enough password"},
                "new": {"password": "a different long password"},
                "keep_recovery": false
            }))
            .expect("password change"),
        ),
    )
    .await;
    assert_eq!(
        change.err().map(|e| e.status()),
        Some(StatusCode::FORBIDDEN)
    );
    let refused = crate::api::recovery::remove_phrase_at(
        &state,
        carol,
        serde_json::from_value(json!({"reauth": {"password": "a long enough password"}}))
            .expect("remove"),
        T,
    )
    .await;
    assert_eq!(
        refused.err().map(|e| (e.status(), e.error().to_string())),
        Some((
            StatusCode::FORBIDDEN,
            "A backup phrase is required here".to_string()
        ))
    );
    crate::api::test_util::done(state, path).await;
}

async fn patch(state: &AppState, admin: &Session, body: serde_json::Value) -> Result<(), ApiError> {
    crate::api::admin::patch_settings(
        State(state.clone()),
        crate::api::Authed(admin.user.clone()),
        Json(serde_json::from_value(body).expect("patch")),
    )
    .await
    .map(|_| ())
}

#[tokio::test]
async fn a_requirement_needs_its_feature_and_never_leaves_no_usable_site_admin() {
    for (state, temp) in each_db("protections_minimum").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        let carol = account(db, "carol", true).await;
        let says = |r: Result<(), ApiError>| r.err().map(|e| (e.status(), e.error().to_string()));
        assert_eq!(
            says(
                patch(
                    &state,
                    &carol,
                    json!({"two_factor": false, "protection_totp": "admins"})
                )
                .await
            ),
            Some((
                StatusCode::BAD_REQUEST,
                "Turn off the requirement first".to_string()
            ))
        );
        set(db, "two_factor", "0").await;
        assert_eq!(
            says(patch(&state, &carol, json!({"protection_totp": "admins"})).await),
            Some((
                StatusCode::BAD_REQUEST,
                "Turn on authenticator codes first".to_string()
            ))
        );
        set(db, "two_factor", "1").await;
        assert_eq!(
            says(patch(&state, &carol, json!({"protection_totp": "admins"})).await),
            Some((
                StatusCode::BAD_REQUEST,
                rchat_identity::protections::NO_ADMIN_LEFT.to_string()
            )),
            "the only admin hasn't set up codes"
        );
        assert_eq!(
            says(patch(&state, &carol, json!({"protection_totp": "everyone"})).await),
            Some((
                StatusCode::BAD_REQUEST,
                rchat_identity::protections::NO_ADMIN_LEFT.to_string()
            ))
        );
        sqlx::query("UPDATE users SET totp_at = 1 WHERE username = 'carol'")
            .execute(db)
            .await
            .expect("codes on");
        patch(
            &state,
            &carol,
            json!({"protection_totp": "admins", "protection_totp_grace_hours": 0}),
        )
        .await
        .unwrap_or_else(|e| panic!("patch: {}", e.error()));
        assert_eq!(
            Settings::cached(db).await.protection_totp,
            ProtectionScope::Admins
        );
        assert_eq!(
            says(patch(&state, &carol, json!({"two_factor": false})).await),
            Some((
                StatusCode::BAD_REQUEST,
                "Turn off the requirement first".to_string()
            ))
        );
        assert_eq!(
            says(patch(&state, &carol, json!({"protection_totp_grace_hours": 721})).await)
                .map(|(s, _)| s),
            Some(StatusCode::BAD_REQUEST)
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn removing_a_requirement_ends_grace_for_absent_accounts() {
    for (state, temp) in each_db("grace_dropped").await {
        let clock = Clock::fixed(T);
        let state = state.with_clock(clock.clone());
        let db = &state.db;
        let admin = account(db, "carol", true).await;
        let alice = account(db, "alice", false).await;
        set(db, "protection_totp", "everyone").await;
        set(db, "protection_totp_grace_hours", "1").await;
        assert_eq!(
            status_of(&state, &alice).await.required[0].deadline,
            Some(T + 3600)
        );
        clock.advance(7200);
        patch(&state, &admin, json!({"protection_totp":"off"}))
            .await
            .unwrap_or_else(|e| panic!("{}", e.error()));
        set(db, "protection_totp", "everyone").await;
        assert_eq!(
            status_of(&state, &alice).await.required[0].deadline,
            Some(T + 10800)
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_provider_proof_only_covers_its_own_session_and_preserves_local_grace() {
    let (state, path) = temp_state("session_only_proof").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let local = account(db, "alice", false).await;
    set(db, "protection_totp", "everyone").await;
    set(db, "protection_totp_grace_hours", "1").await;
    assert_eq!(
        status_of(&state, &local).await.required[0].deadline,
        Some(T + 3600)
    );
    state.clock.advance(3600);
    for mode in ["provider", "amr"] {
        sqlx::query("INSERT INTO tokens(token,username,created_at,sso_provider,sso_two_factor) VALUES($1,'alice',$2,'idp',$3)")
            .bind(secret_key(mode)).bind(T).bind(mode).execute(db).await.expect("session");
        let (user, created_at) = crate::api::session_for_token(&state, mode)
            .await
            .unwrap_or_else(|e| panic!("{}", e.error()))
            .expect("provider user");
        let provider = Session {
            user,
            token: mode.to_string(),
            created_at,
        };
        assert!(!status_of(&state, &provider).await.restricted);
        assert!(status_of(&state, &local).await.restricted);
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn policy_events_invalidate_warm_session_decisions_on_every_copy() {
    use crate::api::access_profiles::events;
    let (state, path) = temp_state("policy_events_cache").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let alice = account(db, "alice", false).await;
    set(db, "protection_totp", "everyone").await;
    set(db, "protection_totp_grace_hours", "1").await;
    let cache = state.hub.protections();
    let token = secret_key(&alice.token);
    let read = || cache.lookup(&state, &alice.user, &token);
    let deadline = |e: Evaluation| ProtectionSummary::of(&e).unmet[0].deadline;
    let mut last = T + 3600;
    assert_eq!(deadline(read().await.unwrap()), Some(last));
    for event in [
        events::account(alice.user.uid, "alice"),
        events::admin(alice.user.uid, "alice", true),
        events::profile(8, false),
        events::all(),
    ] {
        sqlx::query("UPDATE protection_grace SET grace_until=$1 WHERE uid=$2")
            .bind(last - 10)
            .bind(alice.user.uid)
            .execute(db)
            .await
            .unwrap();
        state.hub.broadcast(events::account(999, "bob"));
        assert_eq!(deadline(read().await.unwrap()), Some(last));
        let bus = crate::ws::to_bus_json(&event).unwrap();
        state.hub.broadcast(serde_json::from_str(&bus).unwrap());
        last -= 10;
        assert_eq!(deadline(read().await.unwrap()), Some(last));
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn grace_cache_follows_session_events_and_never_outlives_a_deadline() {
    let (state, path) = temp_state("grace_session_cache").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let alice = account(db, "alice", false).await;
    let key = secret_key(&alice.token);
    set(db, "protection_totp", "everyone").await;
    set(db, "protection_totp_grace_hours", "1").await;
    let cache = state.hub.protections();
    let read = |key| cache.lookup(&state, &alice.user, key);
    assert!(!read(&key).await.unwrap().restricted);
    sqlx::query("UPDATE protection_grace SET grace_until = $1 WHERE uid = $2")
        .bind(T + 35)
        .bind(alice.user.uid)
        .execute(db)
        .await
        .unwrap();
    let deadline = |evaluation: Evaluation| ProtectionSummary::of(&evaluation).unmet[0].deadline;
    state.clock.advance(29);
    assert_eq!(deadline(read(&key).await.unwrap()), Some(T + 3600));
    assert_eq!(deadline(read("other").await.unwrap()), Some(T + 35));
    state.clock.advance(1);
    assert_eq!(deadline(read(&key).await.unwrap()), Some(T + 35));
    state.clock.advance(5);
    assert!(read(&key).await.unwrap().restricted);
    sqlx::query("UPDATE protection_grace SET grace_until = $1 WHERE uid = $2")
        .bind(T + 100)
        .bind(alice.user.uid)
        .execute(db)
        .await
        .unwrap();
    state.hub.broadcast(WsEvent::ProtectionsChanged {
        username: "alice".to_owned(),
        restricted: false,
        next: Some("totp".to_owned()),
    });
    assert_eq!(deadline(read(&key).await.unwrap()), Some(T + 100));
    set(db, "protection_backup_phrase", "everyone").await;
    set(db, "protection_backup_phrase_grace_hours", "0").await;
    assert!(read(&key).await.unwrap().restricted);
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn restricted_profiles_hide_joined_rooms_and_session_revocation_uses_the_primary() {
    let (state, path) = temp_state("restricted_profile").await;
    let (replica, replica_path) = temp_state("restricted_profile_replica").await;
    let state = state
        .with_clock(Clock::fixed(T))
        .with_reader(replica.db.clone());
    let db = &state.db;
    let alice = account(db, "alice", false).await;
    account(&replica.db, "alice", false).await;
    sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)")
        .execute(db).await.unwrap();
    sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('club', 'alice', 1)")
        .execute(db)
        .await
        .unwrap();
    let before = crate::api::auth::me_payload(db, &alice.user, T)
        .await
        .unwrap();
    assert_eq!(before.servers.len(), 1);
    set(db, "protection_totp", "everyone").await;
    set(db, "protection_totp_grace_hours", "0").await;
    let me = crate::api::auth::me_payload(db, &alice.user, T)
        .await
        .unwrap();
    assert!(me.protections.restricted);
    assert!(me.servers.is_empty() && me.dms.is_empty() && !me.can_create_servers);
    sqlx::query("DELETE FROM tokens WHERE username = 'alice'")
        .execute(db)
        .await
        .unwrap();
    assert!(
        crate::api::user_for_token(&state, &alice.token)
            .await
            .unwrap()
            .is_none()
    );
    crate::api::test_util::done(state, path).await;
    crate::api::test_util::done(replica, replica_path).await;
}

#[tokio::test]
async fn sso_with_a_phrase_needs_a_code_even_when_another_session_has_one() {
    for (state, temp) in each_db("sso_local_otp").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        let mut local = account(db, "alice", false).await;
        set(db, "protection_totp", "everyone").await;
        set(db, "protection_totp_grace_hours", "1").await;
        sqlx::query("UPDATE users SET totp_at=$1 WHERE username='alice'")
            .bind(T)
            .execute(db)
            .await
            .unwrap();
        local.user.totp_at = Some(T);
        sqlx::query("INSERT INTO tokens(token,username,created_at,sso_provider,sign_in_method,amr) VALUES($1,'alice',$2,'idp','sso','mfa,swk')")
            .bind(secret_key("browser")).bind(T).execute(db).await.unwrap();
        let user = crate::api::user_for_token(&state, "browser")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.sso_local_otp, Some(false));
        assert!(user.sso_two_factor.is_none());
        state.clock.advance(3600);
        assert!(!status_of(&state, &local).await.restricted);
        let error = crate::api::user_for_token(&state, "browser")
            .await
            .err()
            .unwrap();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
        sqlx::query("UPDATE tokens SET amr='mfa,otp' WHERE token=$1")
            .bind(secret_key("browser"))
            .execute(db)
            .await
            .unwrap();
        let proved = crate::api::user_for_token(&state, "browser")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(proved.sso_local_otp, Some(true));
        temp.done(state).await;
    }
}
