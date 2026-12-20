use std::net::IpAddr;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde_json::json;

use super::*;
use crate::api::auth::login_at;
use crate::api::error::SecondFactorAsked;
use crate::api::test_util::{PHRASE_KEY, each_db, phrase_sign, temp_state};
use crate::clock::Clock;
use crate::db::{Db, get_user};

const T: i64 = 20_000 * 86400 + 3600;
const PASSWORD: &str = "a long enough password";

/// `alice` with authenticator codes on: her session, the key and the recovery codes.
async fn alice(state: &AppState) -> (String, Vec<String>) {
    let db = &state.db;
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(crate::api::seal::COPIES)
        .bind(env!("CARGO_PKG_VERSION"))
        .execute(db)
        .await
        .expect("confirmed");
    let hash = crate::api::auth::hash_password(PASSWORD)
        .await
        .expect("hash");
    crate::db::NewUser::plain("alice").hash(&hash).add(db).await;
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'alice', 0)")
        .bind(secret_key("alice-laptop"))
        .execute(db)
        .await
        .expect("session");
    let session = crate::api::reauth::Session {
        user: get_user(db, "alice").await.expect("load").expect("alice"),
        token: "alice-laptop".to_string(),
        created_at: 0,
    };
    let reauth = serde_json::from_value(json!({ "password": PASSWORD })).expect("reauth");
    let started = super::super::begin_at(state, &session, reauth, T - 600)
        .await
        .unwrap_or_else(|e| panic!("begin: {}", e.error()));
    let codes = super::super::confirm_at(
        state,
        &session,
        super::super::TotpConfirm {
            enrolment: started.enrolment,
            code: code_at(&started.key, T - 600),
            sign_out_others: Some(false),
        },
        T - 600,
    )
    .await
    .unwrap_or_else(|e| panic!("confirm: {}", e.error()));
    (started.key, codes.recovery_codes)
}

fn code_at(key: &str, t: i64) -> String {
    let secret = totp::Secret::from_base32(&key.replace(' ', "")).expect("key");
    totp::totp(secret.bytes(), t, totp::DIGITS, totp::Algo::Sha1).expect("code")
}

async fn login(state: &AppState, code: Option<&str>, t: i64) -> Result<Json<AuthResp>, ApiError> {
    let mut body = json!({ "username": "alice", "password": PASSWORD });
    if let Some(code) = code {
        body["code"] = json!(code);
    }
    login_at(state, serde_json::from_value(body).expect("login"), t).await
}

async fn finish(
    state: &AppState,
    body: serde_json::Value,
    t: i64,
) -> Result<Json<AuthResp>, ApiError> {
    finish_at(state, serde_json::from_value(body).expect("finish"), t).await
}

fn step(answer: Result<Json<AuthResp>, ApiError>) -> (StatusCode, String, SecondFactorStep) {
    match answer {
        Ok(_) => panic!("signed in"),
        Err(e) => {
            let step = e
                .reason()
                .and_then(|r| r.second_factor.clone())
                .unwrap_or_else(|| panic!("no step: {}", e.error()));
            (e.status(), e.error().to_string(), step)
        }
    }
}

fn says(answer: Result<Json<AuthResp>, ApiError>) -> (StatusCode, String) {
    match answer {
        Ok(_) => (StatusCode::OK, String::new()),
        Err(e) => (e.status(), e.error().to_string()),
    }
}

async fn amr(db: &Db, answer: Result<Json<AuthResp>, ApiError>) -> String {
    let Json(signed) = answer.unwrap_or_else(|e| panic!("sign-in: {}", e.error()));
    sqlx::query_scalar("SELECT amr FROM tokens WHERE token = $1")
        .bind(secret_key(signed.token.expose()))
        .fetch_one(db)
        .await
        .expect("session")
}

#[tokio::test]
async fn a_right_password_asks_for_the_code_and_a_right_code_signs_in() {
    for (state, temp) in each_db("second_factor_login").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        let (key, recovery) = alice(&state).await;
        let wrong_password = login_at(
            &state,
            serde_json::from_value(json!({"username": "alice", "password": "nope"}))
                .expect("login"),
            T,
        )
        .await;
        assert_eq!(
            says(wrong_password),
            (StatusCode::UNAUTHORIZED, "Invalid credentials".to_string()),
            "a wrong password says nothing of codes"
        );
        let (status, text, asked) = step(login(&state, None, T + 3).await);
        assert_eq!(
            (status, text.as_str()),
            (StatusCode::UNAUTHORIZED, crate::api::reauth::CODE_NEEDED)
        );
        assert_eq!(asked.username.as_deref(), Some("alice"));
        assert_eq!(asked.methods, ["totp", "recovery_code"]);
        assert_eq!((asked.tries_left, asked.expires_at), (5, T + 3 + 300));
        assert!(asked.pending.starts_with("rcs_"));
        let answer = step(login(&state, Some(&code_at(&key, T + 30 * 40)), T + 6).await);
        assert_eq!(
            (answer.0, answer.1.as_str(), answer.2.tries_left),
            (StatusCode::UNAUTHORIZED, WRONG_CODE, 4)
        );
        assert_eq!(
            says(finish(&state, json!({"username": "bob", "pending": answer.2.pending, "code": code_at(&key, T + 30)}), T + 30).await),
            (StatusCode::BAD_REQUEST, "Sign-in expired. Try again".to_string())
        );
        assert_eq!(
            amr(db, finish(&state, json!({"username": "alice", "pending": answer.2.pending, "code": code_at(&key, T + 30)}), T + 30).await).await,
            "mfa,otp,pwd"
        );
        assert_eq!(
            says(finish(&state, json!({"username": "alice", "pending": answer.2.pending, "code": code_at(&key, T + 60)}), T + 60).await).1,
            "Sign-in expired. Try again",
            "a step is used once"
        );
        let used = step(login(&state, Some(&code_at(&key, T + 30)), T + 33).await);
        assert_eq!(used.1, USED_TEXT, "a code accepted moments ago");
        assert_eq!(
            amr(
                db,
                login(&state, Some(&code_at(&key, T + 60)), T + 60).await
            )
            .await,
            "mfa,otp,pwd",
            "one step with the code in the login"
        );
        assert_eq!(
            amr(db, login(&state, Some(&recovery[0]), T + 63).await).await,
            "mfa,otp,pwd"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM instance_audit WHERE action = 'recovery_code.used'"
            )
            .fetch_one(db)
            .await
            .expect("audit"),
            1
        );
        assert_eq!(
            says(login(&state, Some("12345"), T + 66).await).0,
            StatusCode::BAD_REQUEST
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn five_wrong_proofs_end_the_step() {
    let (state, path) = temp_state("second_factor_tries").await;
    let state = state.with_clock(Clock::fixed(T));
    let (key, _) = alice(&state).await;
    let (_, _, asked) = step(login(&state, None, T).await);
    let wrong = code_at(&key, T + 30 * 40);
    for left in (0..5).rev() {
        let answer = step(
            finish(
                &state,
                json!({"username": "alice", "pending": asked.pending, "code": wrong}),
                T + 1,
            )
            .await,
        );
        assert_eq!((answer.1.as_str(), answer.2.tries_left), (WRONG_CODE, left));
    }
    assert_eq!(
        says(finish(&state, json!({"username": "alice", "pending": asked.pending, "code": code_at(&key, T + 1)}), T + 1).await).1,
        "Sign-in expired. Try again"
    );
    assert_eq!(
        says(finish(&state, json!({"username": "alice", "pending": asked.pending, "code": "1", "recovery_code": "x"}), T + 1).await).1,
        ONE_PROOF
    );
    crate::api::test_util::done(state, path).await;
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("address")
}

#[tokio::test]
async fn wrong_codes_lock_one_network_then_the_account_and_the_phrase_passes_the_lock() {
    let (state, path) = temp_state("second_factor_caps").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let (key, _) = alice(&state).await;
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(db)
        .await
        .expect("phrase");
    let wrong = code_at(&key, T + 30 * 40);
    let mut t = T;
    for _ in 0..10 {
        let (_, _, asked) =
            step(budget::as_client(ip("198.51.100.7"), login(&state, None, t)).await);
        let answer = budget::as_client(
            ip("198.51.100.7"),
            finish(
                &state,
                json!({"username": "alice", "pending": asked.pending, "code": wrong}),
                t,
            ),
        )
        .await;
        assert_eq!(step(answer).1, WRONG_CODE);
        t += 3;
    }
    let (status, text, asked) =
        step(budget::as_client(ip("198.51.100.7"), login(&state, None, t)).await);
    assert_eq!((status, text.as_str()), (StatusCode::LOCKED, LOCKED));
    assert_eq!(asked.methods, ["phrase"], "only the phrase is left");
    let locked = budget::as_client(
        ip("198.51.100.7"),
        finish(
            &state,
            json!({"username": "alice", "pending": asked.pending, "code": code_at(&key, t)}),
            t,
        ),
    )
    .await;
    let Err(e) = locked else {
        panic!("a right code passed the lock")
    };
    assert_eq!(e.status(), StatusCode::LOCKED);
    assert_eq!(
        e.reason().and_then(|r| r.retry_after),
        Some((3600 - (t - T)) as u64)
    );
    let nonce = crate::api::reauth::issue_nonce(db, "alice", t)
        .await
        .expect("nonce");
    let sig = phrase_sign(
        PHRASE_PURPOSE,
        "alice",
        &nonce,
        &phrase_context(&asked.pending),
    );
    assert_eq!(
        amr(db, budget::as_client(
            ip("198.51.100.7"),
            finish(&state, json!({"username": "alice", "pending": asked.pending, "phrase": {"nonce": nonce, "sig": sig}}), t),
        )
        .await)
        .await,
        "mfa,pwd,swk",
        "the phrase is never locked"
    );
    t += 3;
    let elsewhere =
        budget::as_client(ip("203.0.113.9"), login(&state, Some(&code_at(&key, t)), t)).await;
    assert_eq!(
        amr(db, elsewhere).await,
        "mfa,otp,pwd",
        "another network is not locked"
    );
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_recovery_with_codes_on_applies_its_password_after_a_code() {
    let (state, path) = temp_state("second_factor_recovery").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let (key, recovery) = alice(&state).await;
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(db)
        .await
        .expect("phrase");
    let nonce = crate::api::reauth::issue_nonce(db, "alice", T)
        .await
        .expect("nonce");
    let sig = phrase_sign(crate::api::reauth::RECOVER, "alice", &nonce, "");
    let recovered = crate::api::recovery::recover_at(
        &state,
        serde_json::from_value(json!({"username": "alice", "nonce": nonce, "sig": sig, "new": {"password": "a brand new password"}})).expect("recover"),
        T,
    )
    .await;
    let (status, _, asked) = step(recovered);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(asked.methods, ["totp"]);
    let before = get_user(db, "alice").await.expect("load").expect("alice");
    assert!(
        crate::api::auth::verify_password(PASSWORD, &before.password_hash).await,
        "nothing changed yet"
    );
    assert_eq!(
        says(finish(&state, json!({"username": "alice", "pending": asked.pending, "recovery_code": recovery[0]}), T + 1).await),
        (StatusCode::BAD_REQUEST, SAME_KIND.to_string()),
        "a recovery code after the phrase is the same kind twice"
    );
    assert_eq!(
        amr(db, finish(&state, json!({"username": "alice", "pending": asked.pending, "code": code_at(&key, T + 1)}), T + 1).await).await,
        "mfa,otp,swk"
    );
    let after = get_user(db, "alice").await.expect("load").expect("alice");
    assert!(crate::api::auth::verify_password("a brand new password", &after.password_hash).await);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM tokens WHERE username = 'alice'")
            .fetch_one(db)
            .await
            .expect("sessions"),
        1,
        "the recovery ends every older session"
    );
    crate::api::test_util::done(state, path).await;
}

#[test]
fn the_code_step_answer_carries_the_step_and_the_mark_the_proof_of_work_score_reads() {
    let made = SecondFactorStep {
        username: None,
        pending: "rcs_x".to_string(),
        methods: vec!["totp".to_string()],
        expires_at: 9,
        tries_left: 5,
        wrong: false,
    };
    let res = ApiError::second_factor(StatusCode::UNAUTHORIZED, CODE_NEEDED, None, made.clone())
        .into_response();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(res.extensions().get::<SecondFactorAsked>().is_some());
    let guess = ApiError::second_factor(
        StatusCode::UNAUTHORIZED,
        WRONG_CODE,
        None,
        SecondFactorStep {
            wrong: true,
            ..made
        },
    )
    .into_response();
    assert!(
        guess.extensions().get::<SecondFactorAsked>().is_none(),
        "a wrong code still counts"
    );
    let wrong = crate::api::auth::invalid_credentials().into_response();
    assert!(wrong.extensions().get::<SecondFactorAsked>().is_none());
}

async fn login_with(
    state: &AppState,
    body: serde_json::Value,
    t: i64,
) -> Result<Json<AuthResp>, ApiError> {
    let mut full = json!({ "username": "alice", "password": PASSWORD });
    for (k, v) in body.as_object().expect("object") {
        full[k] = v.clone();
    }
    login_at(state, serde_json::from_value(full).expect("login"), t).await
}

async fn devices_of(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM trusted_devices")
        .fetch_one(db)
        .await
        .expect("devices")
}

#[tokio::test]
async fn a_remembered_device_skips_the_code_next_to_the_password_only() {
    for (state, temp) in each_db("remembered_devices").await {
        let state = state.with_clock(Clock::fixed(T));
        let db = &state.db;
        let (key, _) = alice(&state).await;
        let Json(signed) = login_with(
            &state,
            json!({"code": code_at(&key, T), "remember": true}),
            T,
        )
        .await
        .unwrap_or_else(|e| panic!("sign-in: {}", e.error()));
        let device = signed
            .device
            .expect("a remembered device")
            .expose()
            .to_string();
        assert!(device.starts_with("rct_"));
        let Json(quiet) = login_with(&state, json!({"code": code_at(&key, T + 30)}), T + 30)
            .await
            .unwrap_or_else(|e| panic!("sign-in: {}", e.error()));
        assert!(quiet.device.is_none(), "only when asked");
        assert_eq!(devices_of(db).await, 1);
        assert_eq!(
            amr(
                db,
                login_with(&state, json!({"device": device}), T + 33).await
            )
            .await,
            "pwd",
            "the device stands in for the code"
        );
        let skipped: Option<i64> = sqlx::query_scalar("SELECT last_used_at FROM trusted_devices")
            .fetch_one(db)
            .await
            .expect("used");
        assert_eq!(skipped, Some(T + 33));
        let wrong = login_at(
            &state,
            serde_json::from_value(
                json!({"username": "alice", "password": "nope", "device": device}),
            )
            .expect("login"),
            T + 36,
        )
        .await;
        assert_eq!(
            says(wrong),
            (StatusCode::UNAUTHORIZED, "Invalid credentials".to_string())
        );
        let foreign = step(login_with(&state, json!({"device": "rct_not-a-device"}), T + 39).await);
        assert_eq!(
            foreign.1,
            crate::api::reauth::CODE_NEEDED,
            "an unknown device is ignored"
        );
        assert_eq!(
            says(login_with(&state, json!({"device": device}), T + 30 * 86400).await).0,
            StatusCode::UNAUTHORIZED,
            "remembered for 30 days from when it was remembered"
        );
        sqlx::query("UPDATE settings SET value = '0' WHERE key = 'two_factor_remember_days'")
            .execute(db)
            .await
            .expect("off");
        sqlx::query("INSERT INTO settings(key, value) SELECT 'two_factor_remember_days', '0' WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key = 'two_factor_remember_days')")
            .execute(db)
            .await
            .expect("off");
        crate::api::Settings::forget(db);
        assert_eq!(
            step(login_with(&state, json!({"device": device}), T + 42).await).1,
            crate::api::reauth::CODE_NEEDED,
            "0 days: no device skips the code"
        );
        let Json(none) = login_with(
            &state,
            json!({"code": code_at(&key, T + 60), "remember": true}),
            T + 60,
        )
        .await
        .unwrap_or_else(|e| panic!("sign-in: {}", e.error()));
        assert!(none.device.is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn devices_are_listed_capped_and_forgotten() {
    let (state, path) = temp_state("remembered_device_list").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let (key, _) = alice(&state).await;
    let mut t = T;
    let mut first = None;
    for _ in 0..21 {
        let Json(signed) = login_with(
            &state,
            json!({"code": code_at(&key, t), "remember": true}),
            t,
        )
        .await
        .unwrap_or_else(|e| panic!("sign-in: {}", e.error()));
        first.get_or_insert(signed.device.expect("device").expose().to_string());
        t += 30;
    }
    assert_eq!(devices_of(db).await, 20, "the oldest goes past 20");
    assert_eq!(
        step(login_with(&state, json!({"device": first.expect("first")}), t).await).1,
        crate::api::reauth::CODE_NEEDED
    );
    let session = crate::api::reauth::Session {
        user: get_user(db, "alice").await.expect("load").expect("alice"),
        token: "alice-laptop".to_string(),
        created_at: 0,
    };
    let Json(listed) = super::super::devices::list(
        State(state.clone()),
        crate::api::reauth::AuthedSession(session.clone()),
    )
    .await
    .unwrap_or_else(|e| panic!("list: {}", e.error()));
    assert_eq!(listed.len(), 20);
    assert!(
        listed
            .windows(2)
            .all(|w| w[0].created_at >= w[1].created_at)
    );
    let _forgotten = super::super::devices::forget_one(
        State(state.clone()),
        crate::api::reauth::AuthedSession(session.clone()),
        axum::extract::Path(listed[0].id.clone()),
    )
    .await
    .unwrap_or_else(|e| panic!("forget: {}", e.error()));
    assert_eq!(devices_of(db).await, 19);
    assert_eq!(
        super::super::status_at(&state, &session, t)
            .await
            .unwrap_or_else(|e| panic!("status: {}", e.error()))
            .remembered_devices,
        19
    );
    let reauth =
        serde_json::from_value(json!({"password": PASSWORD, "code": code_at(&key, t + 30)}))
            .expect("reauth");
    super::super::off_at(&state, &session, reauth, t + 30)
        .await
        .unwrap_or_else(|e| panic!("off: {}", e.error()));
    assert_eq!(
        devices_of(db).await,
        0,
        "turning codes off forgets every device"
    );
    crate::api::test_util::done(state, path).await;
}

async fn security_texts(db: &Db) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT text FROM notices WHERE username = 'alice' AND kind = 'security' ORDER BY id",
    )
    .fetch_all(db)
    .await
    .expect("notices")
}

fn alerts(
    rx: &mut tokio::sync::broadcast::Receiver<crate::ws::WsEvent>,
) -> Vec<super::super::notices::Alert> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|ev| match ev {
            crate::ws::WsEvent::SecurityNotice { username, kind } if username == "alice" => {
                Some(kind)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_account_is_told_of_its_security_and_the_notices_outlast_the_cap() {
    let (state, path) = temp_state("security_notices").await;
    let state = state.with_clock(Clock::fixed(T));
    let db = &state.db;
    let (key, recovery) = alice(&state).await;
    assert_eq!(
        security_texts(db).await,
        ["Two-factor was turned on. Keep your recovery codes somewhere safe."]
    );
    let mut rx = state.hub.subscribe();
    let _ = amr(db, login(&state, Some(&recovery[0]), T).await).await;
    assert_eq!(
        alerts(&mut rx),
        [super::super::notices::Alert::RecoveryCodeSignIn]
    );
    let wrong = code_at(&key, T + 30 * 40);
    for n in 0..4 {
        let _ = login(&state, Some(&wrong), T + 3 + 3 * n).await;
    }
    let texts = security_texts(db).await;
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[1].starts_with("A recovery code was used to sign in on "),
        "{texts:?}"
    );
    assert!(texts[1].contains(" 9 left."), "{texts:?}");
    assert_eq!(
        texts[2], "Someone entered your password but not the right code. Change your password.",
        "once, at the third wrong code of the day"
    );
    for n in 0..101 {
        crate::api::notices::send(
            &state,
            &crate::api::notices::NewNotice {
                username: "alice",
                server: None,
                channel_id: None,
                kind: crate::api::notices::NoticeKind::Automation,
                text: &format!("automation {n}"),
                jump: None,
            },
        )
        .await
        .expect("notice");
    }
    assert_eq!(
        security_texts(db).await.len(),
        3,
        "security notices outlast the cap"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM notices WHERE username = 'alice' AND kind = 'automation'"
        )
        .fetch_one(db)
        .await
        .expect("count"),
        crate::api::notices::NOTICES_KEPT
    );
    let _ = alerts(&mut rx);
    let nonce = crate::api::reauth::issue_nonce(db, "alice", T + 100)
        .await
        .expect("nonce");
    sqlx::query("UPDATE users SET recovery_pub = $1 WHERE username = 'alice'")
        .bind(PHRASE_KEY)
        .execute(db)
        .await
        .expect("phrase");
    let (_, _, asked) = step(login(&state, None, T + 100).await);
    let sig = phrase_sign(
        PHRASE_PURPOSE,
        "alice",
        &nonce,
        &phrase_context(&asked.pending),
    );
    let _ = amr(db, finish(&state, json!({"username": "alice", "pending": asked.pending, "phrase": {"nonce": nonce, "sig": sig}}), T + 100).await).await;
    assert_eq!(
        alerts(&mut rx),
        [super::super::notices::Alert::PhraseSignIn]
    );
    assert!(
        security_texts(db)
            .await
            .last()
            .is_some_and(|t| t.starts_with("Someone signed in with your backup phrase on "))
    );
    crate::api::test_util::done(state, path).await;
}
