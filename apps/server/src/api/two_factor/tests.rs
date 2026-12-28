use axum::http::StatusCode;
use serde_json::json;

use super::*;
use crate::api::test_util::{each_db, temp_state};
use crate::clock::Clock;
use crate::db::{Db, get_user};
use crate::hub::{Envelope, Hub, Op};

const T: i64 = 20_000 * 86400 + 3600;
const PASSWORD: &str = "a long enough password";

/// Every copy runs this build, as an admin confirms where copies share Postgres without a bus.
async fn every_copy_ready(db: &Db) {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(crate::api::seal::COPIES)
        .bind(env!("CARGO_PKG_VERSION"))
        .execute(db)
        .await
        .expect("confirmed");
}

async fn account(db: &Db, name: &str) -> Session {
    let hash = crate::api::auth::hash_password(PASSWORD)
        .await
        .expect("hash");
    crate::db::NewUser::plain(name).hash(&hash).add(db).await;
    session(db, name, &format!("{name}-laptop")).await
}

async fn session(db: &Db, name: &str, token: &str) -> Session {
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, 0)")
        .bind(secret_key(token))
        .bind(name)
        .execute(db)
        .await
        .expect("session");
    Session {
        user: get_user(db, name).await.expect("load").expect(name),
        token: token.to_string(),
        created_at: 0,
    }
}

async fn reload(db: &Db, s: &Session) -> Session {
    Session {
        user: get_user(db, &s.user.username)
            .await
            .expect("load")
            .expect("account"),
        token: s.token.clone(),
        created_at: s.created_at,
    }
}

fn password(text: &str) -> ReAuthBody {
    serde_json::from_value(json!({ "password": text })).expect("reauth")
}

fn says(answer: Result<impl Sized, ApiError>) -> (StatusCode, String) {
    match answer {
        Ok(_) => (StatusCode::OK, String::new()),
        Err(e) => (e.status(), e.error().to_string()),
    }
}

fn code_at(key: &str, t: i64) -> String {
    let secret = totp::Secret::from_base32(&key.replace(' ', "")).expect("key");
    totp::totp(secret.bytes(), t, totp::DIGITS, totp::Algo::Sha1).expect("code")
}

async fn count(db: &Db, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(db)
        .await
        .expect(sql)
}

fn confirm_req(enrolment: &str, code: &str, sign_out_others: Option<bool>) -> TotpConfirm {
    TotpConfirm {
        enrolment: enrolment.to_string(),
        code: code.to_string(),
        sign_out_others,
    }
}

#[tokio::test]
async fn codes_go_on_with_a_confirmed_key_and_its_first_code() {
    for (state, temp) in each_db("totp_on").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        every_copy_ready(db).await;
        let alice = account(db, "alice").await;
        let _phone = session(db, "alice", "alice-phone").await;
        assert_eq!(
            says(begin_at(&state, &alice, password("wrong"), T).await).0,
            StatusCode::UNAUTHORIZED
        );
        let started = begin_at(&state, &alice, password(PASSWORD), T + 3)
            .await
            .unwrap_or_else(|e| panic!("begin: {}", e.error()));
        assert!(started.enrolment.starts_with("rcs_"));
        assert_eq!(started.expires_at, T + 3 + 600);
        assert!(
            started
                .uri
                .starts_with("otpauth://totp/RChat:alice?secret=")
        );
        assert_eq!(started.key.split(' ').count(), 8);
        let stored: Vec<u8> = sqlx::query_scalar("SELECT data_sealed FROM auth_pending")
            .fetch_one(db)
            .await
            .expect("pending");
        assert!(!String::from_utf8_lossy(&stored).contains(&started.key.replace(' ', "")));
        let wrong = code_at(&started.key, T + 3 + 30 * 40);
        assert_eq!(
            says(
                confirm_at(
                    &state,
                    &alice,
                    confirm_req(&started.enrolment, &wrong, None),
                    T + 3
                )
                .await
            ),
            (StatusCode::BAD_REQUEST, NO_MATCH.to_string())
        );
        let near = code_at(&started.key, T + 3 + 30 * 5);
        assert_eq!(
            says(
                confirm_at(
                    &state,
                    &alice,
                    confirm_req(&started.enrolment, &near, None),
                    T + 3
                )
                .await
            ),
            (StatusCode::BAD_REQUEST, CHECK_CLOCK.to_string())
        );
        assert_eq!(
            says(
                confirm_at(
                    &state,
                    &alice,
                    confirm_req(&started.enrolment, "12ab56", None),
                    T + 3
                )
                .await
            ),
            (StatusCode::BAD_REQUEST, NOT_A_CODE.to_string())
        );
        assert_eq!(
            count(db, "SELECT tries FROM auth_pending").await,
            2,
            "a wrong code and a nearby one used a try each; text that is no code used none"
        );
        let RecoveryCodes {
            recovery_codes,
            two_factor,
        } = confirm_at(
            &state,
            &alice,
            confirm_req(&started.enrolment, &code_at(&started.key, T + 3), None),
            T + 3,
        )
        .await
        .unwrap_or_else(|e| panic!("confirm: {}", e.error()));
        assert_eq!(recovery_codes.len(), 10);
        assert!(
            recovery_codes
                .iter()
                .all(|c| c.len() == 11 && c.as_bytes()[5] == b'-')
        );
        assert_eq!(
            two_factor,
            TwoFactorStatus {
                two_factor_by: None,
                on: true,
                since: Some(T + 3),
                recovery_codes_left: 10,
                remembered_devices: 0,
            }
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM tokens WHERE username = 'alice'").await,
            1,
            "other sessions sign out"
        );
        assert_eq!(count(db, "SELECT COUNT(*) FROM auth_pending").await, 0);
        let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM account_factors")
            .fetch_one(db)
            .await
            .expect("factor");
        assert!(!String::from_utf8_lossy(&sealed).contains(&started.key.replace(' ', "")));
        let stored_codes: Vec<String> = sqlx::query_scalar("SELECT key FROM recovery_codes")
            .fetch_all(db)
            .await
            .expect("codes");
        assert!(stored_codes.iter().all(
            |k| k.starts_with("r1:") && !recovery_codes.iter().any(|c| k.contains(c.as_str()))
        ));
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM instance_audit WHERE action = 'two_factor.on' AND actor = 'alice'").await,
            1
        );
        let alice = reload(db, &alice).await;
        assert_eq!(alice.user.totp_at, Some(T + 3));
        assert_eq!(
            says(begin_at(&state, &alice, password(PASSWORD), T + 6).await),
            (StatusCode::BAD_REQUEST, ALREADY_ON.to_string())
        );
        let RecoveryCodes {
            recovery_codes: fresh,
            two_factor,
        } = new_codes_at(
            &state,
            &alice,
            proofs(json!({"password": PASSWORD, "code": code_at(&started.key, T + 33)})),
            T + 33,
        )
        .await
        .unwrap_or_else(|e| panic!("new codes: {}", e.error()));
        assert_eq!(two_factor.recovery_codes_left, 10);
        assert!(fresh.iter().all(|c| !recovery_codes.contains(c)));
        let off = off_at(
            &state,
            &alice,
            proofs(json!({"password": PASSWORD, "code": code_at(&started.key, T + 63)})),
            T + 63,
        )
        .await
        .unwrap_or_else(|e| panic!("off: {}", e.error()));
        assert_eq!(
            off,
            TwoFactorStatus {
                two_factor_by: None,
                on: false,
                since: None,
                recovery_codes_left: 0,
                remembered_devices: 0,
            }
        );
        for table in ["account_factors", "recovery_codes"] {
            assert_eq!(
                count(db, &format!("SELECT COUNT(*) FROM {table}")).await,
                0,
                "{table}"
            );
        }
        let alice = reload(db, &alice).await;
        assert_eq!(alice.user.totp_at, None);
        assert_eq!(
            says(off_at(&state, &alice, password(PASSWORD), T + 66).await),
            (StatusCode::BAD_REQUEST, ALREADY_OFF.to_string())
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_set_up_is_confirmed_only_on_its_own_session_and_ends_after_five_wrong_codes() {
    let (state, path) = temp_state("totp_own_session").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let alice = account(db, "alice").await;
    let phone = session(db, "alice", "alice-phone").await;
    let started = begin_at(&state, &alice, password(PASSWORD), T)
        .await
        .unwrap_or_else(|e| panic!("begin: {}", e.error()));
    let right = code_at(&started.key, T);
    assert_eq!(
        says(
            confirm_at(
                &state,
                &phone,
                confirm_req(&started.enrolment, &right, Some(false)),
                T
            )
            .await
        ),
        (
            StatusCode::BAD_REQUEST,
            "Sign-in expired. Try again".to_string()
        )
    );
    let started = begin_at(&state, &alice, password(PASSWORD), T + 3)
        .await
        .unwrap_or_else(|e| panic!("begin: {}", e.error()));
    let wrong = code_at(&started.key, T + 30 * 40);
    for _ in 0..5 {
        assert_eq!(
            says(
                confirm_at(
                    &state,
                    &alice,
                    confirm_req(&started.enrolment, &wrong, None),
                    T + 3
                )
                .await
            )
            .1,
            NO_MATCH
        );
    }
    assert_eq!(
        says(
            confirm_at(
                &state,
                &alice,
                confirm_req(&started.enrolment, &code_at(&started.key, T + 3), None),
                T + 3
            )
            .await
        )
        .1,
        "Sign-in expired. Try again"
    );
    let started = begin_at(&state, &alice, password(PASSWORD), T + 6)
        .await
        .unwrap_or_else(|e| panic!("begin: {}", e.error()));
    confirm_at(
        &state,
        &alice,
        confirm_req(
            &started.enrolment,
            &code_at(&started.key, T + 6),
            Some(false),
        ),
        T + 6,
    )
    .await
    .unwrap_or_else(|e| panic!("confirm: {}", e.error()));
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM tokens WHERE username = 'alice'").await,
        2,
        "sign_out_others false keeps the other session"
    );
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn set_ups_wait_for_the_switch_and_for_every_copy() {
    for (state, temp) in each_db("totp_ready").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        let alice = account(db, "alice").await;
        sqlx::query("INSERT INTO settings(key, value) VALUES('two_factor', '0') ON CONFLICT(key) DO UPDATE SET value = '0'")
            .execute(db)
            .await
            .expect("off");
        crate::api::Settings::forget(db);
        assert_eq!(
            says(begin_at(&state, &alice, password(PASSWORD), T).await).0,
            StatusCode::NOT_FOUND
        );
        sqlx::query("UPDATE settings SET value = '1' WHERE key = 'two_factor'")
            .execute(db)
            .await
            .expect("on");
        crate::api::Settings::forget(db);
        let ready = ready::open(&state).await.expect("ready");
        match crate::db::is_sqlite(db) {
            true => assert!(ready, "one SQLite process is every copy"),
            false => {
                assert!(
                    !ready,
                    "copies sharing Postgres without a bus need the admin's word"
                );
                assert_eq!(
                    says(begin_at(&state, &alice, password(PASSWORD), T + 3).await),
                    (StatusCode::SERVICE_UNAVAILABLE, ready::UPDATING.to_string())
                );
                sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2)")
                    .bind(crate::api::seal::COPIES)
                    .bind(env!("CARGO_PKG_VERSION"))
                    .execute(db)
                    .await
                    .expect("confirmed");
                assert!(ready::open(&state).await.expect("ready"));
                sqlx::query("DELETE FROM settings WHERE key = $1")
                    .bind(crate::api::seal::COPIES)
                    .execute(db)
                    .await
                    .expect("unconfirmed");
                assert!(ready::open(&state).await.expect("ready"), "it stays open");
            }
        }
        assert_eq!(
            count(
                db,
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'identity_ready'"
            )
            .await,
            IDENTITY_LEVEL
        );
        temp.done(state).await;
    }
}

fn copy(origin: u32, seq: u64, identity: i64) -> Envelope {
    Envelope {
        origin,
        seq,
        op: Op::Copy {
            build: "0".to_string(),
            seal: true,
            bus: true,
            protobuf: false,
            keks: Vec::new(),
            identity,
            placement: 0,
        },
    }
}

#[tokio::test]
async fn copies_on_a_bus_open_set_ups_once_each_one_enforces_codes() {
    let Some((local, temp)) = crate::api::test_util::pg_state("totp_ready_bus").await else {
        return;
    };
    let (hub, _out) = Hub::replicated();
    let clock = Clock::fixed(T);
    let state = AppState::new(
        local.db.clone(),
        hub.clone(),
        None,
        None,
        local.instance.clone(),
    )
    .with_clock(clock.clone());
    let older = hub.instance().wrapping_add(1);
    hub.ingest("1-0", copy(older, 1, 0), true);
    assert!(!ready::open(&state).await.expect("ready"), "too soon");
    clock.advance(ready::LISTEN_SECS);
    hub.ingest("1-1", copy(older, 2, 0), true);
    assert!(
        !ready::open(&state).await.expect("ready"),
        "a copy below the level keeps set-ups closed"
    );
    hub.ingest("1-2", copy(older, 3, IDENTITY_LEVEL), true);
    assert!(ready::open(&state).await.expect("ready"));
    hub.ingest("1-3", copy(older, 4, 0), true);
    assert!(
        ready::open(&state).await.expect("ready"),
        "once open, an older copy never closes it again"
    );
    crate::api::test_util::pg_done(state, temp).await;
}

#[tokio::test]
async fn a_database_a_newer_release_made_ready_refuses_this_build() {
    let path = crate::db::temp_db_path("identity_newer");
    let db = crate::db::open_started(path.to_str()).await.expect("open");
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2)")
        .bind(READY_SETTING)
        .bind((IDENTITY_LEVEL + 1).to_string())
        .execute(&db)
        .await
        .expect("latch");
    crate::db::close(&db).await;
    let Err(refused) = crate::db::open_started(path.to_str()).await else {
        panic!("a newer release's database opened");
    };
    assert!(refused.to_string().contains("two-factor"), "{refused}");
}

/// Codes on for `s` at `t`: the key and the recovery codes.
async fn codes_on(state: &AppState, s: &Session, t: i64) -> (String, Vec<String>) {
    let started = begin_at(state, s, password(PASSWORD), t)
        .await
        .unwrap_or_else(|e| panic!("begin: {}", e.error()));
    let RecoveryCodes { recovery_codes, .. } = confirm_at(
        state,
        s,
        confirm_req(&started.enrolment, &code_at(&started.key, t), Some(false)),
        t,
    )
    .await
    .unwrap_or_else(|e| panic!("confirm: {}", e.error()));
    (started.key, recovery_codes)
}

fn proofs(value: serde_json::Value) -> ReAuthBody {
    serde_json::from_value(value).expect("reauth")
}

#[tokio::test]
async fn with_codes_on_every_change_takes_two_kinds_of_proof() {
    for (state, temp) in each_db("totp_step_up").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        every_copy_ready(db).await;
        let alice = account(db, "alice").await;
        assert_eq!(
            says(
                new_codes_at(
                    &state,
                    &alice,
                    proofs(json!({"password": PASSWORD, "code": "123456"})),
                    T
                )
                .await
            ),
            (StatusCode::BAD_REQUEST, ALREADY_OFF.to_string())
        );
        let (key, recovery) = codes_on(&state, &alice, T).await;
        let alice = reload(db, &alice).await;
        let mut t = T + 30;
        let one = says(off_at(&state, &alice, password(PASSWORD), t).await);
        assert_eq!(
            one,
            (
                StatusCode::UNAUTHORIZED,
                crate::api::reauth::CODE_NEEDED.to_string()
            )
        );
        t += 30;
        assert_eq!(
            says(
                off_at(
                    &state,
                    &alice,
                    proofs(
                        json!({"recovery_code": recovery[0], "phrase": {"nonce": "n", "sig": "s"}})
                    ),
                    t
                )
                .await
            ),
            (
                StatusCode::BAD_REQUEST,
                crate::api::reauth::SAME_KIND.to_string()
            ),
            "the phrase and a recovery code are one kind twice"
        );
        assert_eq!(
            says(
                off_at(
                    &state,
                    &alice,
                    proofs(json!({"password": PASSWORD, "words": ["a"]})),
                    t
                )
                .await
            )
            .0,
            StatusCode::BAD_REQUEST
        );
        let wrong = code_at(&key, t + 30 * 40);
        assert_eq!(
            says(
                off_at(
                    &state,
                    &alice,
                    proofs(json!({"password": PASSWORD, "code": wrong})),
                    t
                )
                .await
            ),
            (
                StatusCode::UNAUTHORIZED,
                crate::api::reauth::WRONG_CODE.to_string()
            )
        );
        assert_eq!(
            count(db, "SELECT failures FROM change_attempts").await,
            1,
            "a wrong code counts toward the session's wrong tries"
        );
        t += 30;
        assert_eq!(
            says(
                off_at(
                    &state,
                    &alice,
                    proofs(json!({"password": "not it", "code": code_at(&key, t)})),
                    t
                )
                .await
            )
            .0,
            StatusCode::UNAUTHORIZED,
            "a wrong password with a right code"
        );
        t += 30;
        let RecoveryCodes {
            recovery_codes: fresh,
            two_factor,
        } = new_codes_at(
            &state,
            &alice,
            proofs(json!({"password": PASSWORD, "code": code_at(&key, t)})),
            t,
        )
        .await
        .unwrap_or_else(|e| panic!("new codes: {}", e.error()));
        assert_eq!(two_factor.recovery_codes_left, 10);
        let (amr, auth_time): (String, i64) =
            sqlx::query_as("SELECT amr, auth_time FROM tokens WHERE token = $1")
                .bind(secret_key(&alice.token))
                .fetch_one(db)
                .await
                .expect("session");
        assert_eq!((amr.as_str(), auth_time), ("mfa,otp,pwd", t));
        t += 3;
        assert_eq!(
            says(
                new_codes_at(
                    &state,
                    &alice,
                    proofs(json!({"password": PASSWORD, "code": code_at(&key, t)})),
                    t
                )
                .await
            ),
            (
                StatusCode::UNAUTHORIZED,
                rchat_identity::signin::USED_TEXT.to_string()
            ),
            "a code works once"
        );
        t += 30;
        assert_eq!(
            says(
                off_at(
                    &state,
                    &alice,
                    proofs(json!({"recovery_code": recovery[1], "code": code_at(&key, t)})),
                    t
                )
                .await
            )
            .0,
            StatusCode::UNAUTHORIZED,
            "the old set no longer works"
        );
        assert_eq!(
            says(
                crate::api::reauth::check_at(
                    &state,
                    &alice,
                    crate::api::reauth::ReAuth::try_from(proofs(
                        json!({"recovery_code": fresh[2], "code": "123456"})
                    ))
                    .unwrap_or_else(|e| panic!("{}", e.error())),
                    crate::api::reauth::Purpose::SetPassword,
                    t,
                )
                .await
            ),
            (
                StatusCode::BAD_REQUEST,
                crate::api::reauth::SAME_KIND.to_string()
            ),
            "a first password needs the provider or the phrase among the two"
        );
        t += 30;
        off_at(
            &state,
            &alice,
            proofs(json!({"recovery_code": fresh[1].to_uppercase().replace('-', " "), "code": code_at(&key, t)})),
            t,
        )
        .await
        .unwrap_or_else(|e| panic!("off: {}", e.error()));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_password_change_with_codes_on_takes_a_code_after_the_password() {
    let (state, path) = temp_state("totp_password_change").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let alice = account(db, "alice").await;
    let (key, recovery) = codes_on(&state, &alice, T).await;
    let alice = reload(db, &alice).await;
    let change = |reauth: serde_json::Value| {
        let mut body = json!({"current": {"password": PASSWORD}, "new": {"password": "another long password"}});
        if !reauth.is_null() {
            body["reauth"] = reauth;
        }
        axum::Json(serde_json::from_value(body).expect("change"))
    };
    state.clock.set(T + 30);
    let answer = crate::api::auth::change_password(
        State(state.clone()),
        crate::api::reauth::SetupSession(alice.clone()),
        change(serde_json::Value::Null),
    )
    .await;
    assert_eq!(
        says(answer),
        (
            StatusCode::UNAUTHORIZED,
            crate::api::reauth::CODE_NEEDED.to_string()
        )
    );
    state.clock.set(T + 60);
    let answer = crate::api::auth::change_password(
        State(state.clone()),
        crate::api::reauth::SetupSession(alice.clone()),
        change(json!({"password": PASSWORD})),
    )
    .await;
    assert_eq!(says(answer).0, StatusCode::BAD_REQUEST);
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(crate::api::test_util::PHRASE_KEY)
        .execute(db)
        .await
        .expect("phrase");
    let alice = reload(db, &alice).await;
    state.clock.set(T + 90);
    let nonce = crate::api::reauth::issue_nonce(db, "alice", T + 90)
        .await
        .expect("nonce");
    let sig = crate::api::test_util::phrase_sign("password_change", "alice", &nonce, "");
    let _changed = crate::api::auth::change_password(
        State(state.clone()),
        crate::api::reauth::SetupSession(alice.clone()),
        change(json!({"phrase": {"nonce": nonce, "sig": sig}})),
    )
    .await
    .unwrap_or_else(|e| panic!("change with the phrase after the password: {}", e.error()));
    let alice = reload(db, &alice).await;
    let change = |reauth: serde_json::Value| {
        let body = json!({"current": {"password": "another long password"}, "new": {"password": PASSWORD}, "reauth": reauth});
        axum::Json(serde_json::from_value(body).expect("change"))
    };
    state.clock.set(T + 120);
    let _changed = crate::api::auth::change_password(
        State(state.clone()),
        crate::api::reauth::SetupSession(alice.clone()),
        change(json!({"recovery_code": recovery[0]})),
    )
    .await
    .unwrap_or_else(|e| panic!("change: {}", e.error()));
    let _ = key;
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn password_and_phrase_allow_recovery_after_losing_an_authenticator_and_codes() {
    let (state, path) = temp_state("lost_authenticator").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    every_copy_ready(db).await;
    let alice = account(db, "alice").await;
    codes_on(&state, &alice, T).await;
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(crate::api::test_util::PHRASE_KEY)
        .execute(db)
        .await
        .unwrap();
    let alice = reload(db, &alice).await;
    let nonce = crate::api::reauth::issue_nonce(db, "alice", T + 30)
        .await
        .unwrap();
    let sig = crate::api::test_util::phrase_sign("totp_off", "alice", &nonce, "");
    off_at(
        &state,
        &alice,
        proofs(json!({"password": PASSWORD, "phrase": {"nonce": nonce, "sig": sig}})),
        T + 30,
    )
    .await
    .unwrap();
    assert!(reload(db, &alice).await.user.totp_at.is_none());
    crate::api::test_util::done(state, path).await;
}
