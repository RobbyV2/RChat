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
                on: true,
                since: Some(T + 3),
                recovery_codes_left: 10,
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
        } = new_codes_at(&state, &alice, password(PASSWORD), T + 9)
            .await
            .unwrap_or_else(|e| panic!("new codes: {}", e.error()));
        assert_eq!(two_factor.recovery_codes_left, 10);
        assert!(fresh.iter().all(|c| !recovery_codes.contains(c)));
        let off = off_at(&state, &alice, password(PASSWORD), T + 12)
            .await
            .unwrap_or_else(|e| panic!("off: {}", e.error()));
        assert_eq!(
            off,
            TwoFactorStatus {
                on: false,
                since: None,
                recovery_codes_left: 0,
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
            says(off_at(&state, &alice, password(PASSWORD), T + 15).await),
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
            keks: Vec::new(),
            identity,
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
