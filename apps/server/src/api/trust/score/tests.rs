use serde_json::{Value, json};

use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{
    AT, DEVICE_A, DEVICE_B, Served, Who, get, post, serve, solved, token, turn_on,
};
use crate::state::AppState;

async fn started(tag: &str) -> (AppState, std::path::PathBuf, Served) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    turn_on(&state).await;
    let served = serve(&state).await;
    (state, path, served)
}

async fn work(served: &Served, who: &Who, ask: Value) -> u64 {
    let answer = post(served, who, "/pow/challenge", ask).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    answer.body["work"].as_u64().expect("work")
}

fn signin(name: &str) -> Value {
    json!({"class": "signin", "username": name})
}

/// A wrong password for `name`, paid with a sign-in token.
async fn fail(state: &AppState, served: &Served, who: &Who, name: &str) {
    let paid = who.with(&token(served, who, signin(name)).await);
    let answer = post(
        served,
        &paid,
        "/auth/login",
        json!({"username": name, "password": "not-the-password-712"}),
    )
    .await;
    assert_eq!(answer.status, 401, "{}", answer.body);
    state.clock.advance(4);
}

#[tokio::test]
async fn failed_sign_ins_raise_the_work_for_that_username_from_that_network_only() {
    let (state, path, served) = started("pow_score_signin").await;
    let here = Who::guest("192.0.2.1", DEVICE_A);
    let base = work(&served, &here, signin("alice")).await;
    for _ in 0..4 {
        fail(&state, &served, &here, "alice").await;
    }
    let raised = work(&served, &here, signin("ALICE")).await;
    assert!(raised > base * 2 && raised < base * 4, "{base} -> {raised}");
    assert_eq!(
        work(&served, &here, signin("bob")).await,
        base,
        "another username"
    );
    let neighbour = Who::guest("192.0.2.77", DEVICE_B);
    let wide = work(&served, &neighbour, signin("alice")).await;
    assert!(wide > base && wide < raised, "{base} < {wide} < {raised}");
    let elsewhere = Who::guest("198.51.100.1", DEVICE_A);
    assert_eq!(work(&served, &elsewhere, signin("alice")).await, base);
    assert_eq!(
        work(&served, &here, json!({})).await,
        work(&served, &elsewhere, json!({})).await,
        "sign-in failures don't raise the general work"
    );
    state.clock.advance(600);
    assert_eq!(
        work(&served, &here, signin("alice")).await,
        base,
        "after 10 minutes"
    );
    done(state, path).await;
}

#[tokio::test]
async fn refusals_of_the_gate_never_count_as_failures() {
    let (state, path, served) = started("pow_score_refusals").await;
    let here = Who::guest("192.0.2.1", DEVICE_A);
    let base = work(&served, &here, signin("alice")).await;
    for _ in 0..10 {
        let refused = post(
            &served,
            &here,
            "/auth/login",
            json!({"username": "alice", "password": "x"}),
        )
        .await;
        assert_eq!(refused.status, 429);
        assert_eq!(get(&served, &here, "/servers/lobby").await.status, 429);
    }
    assert_eq!(work(&served, &here, signin("alice")).await, base);
    assert_eq!(
        work(&served, &here, json!({})).await,
        work(&served, &Who::guest("198.51.100.1", DEVICE_A), json!({})).await
    );
    done(state, path).await;
}

#[tokio::test]
async fn refused_solutions_and_runs_of_not_found_answers_raise_the_work_of_the_address() {
    let (state, path, served) = started("pow_score_other").await;
    let here = Who::guest("192.0.2.1", DEVICE_A);
    let base = work(&served, &here, json!({})).await;
    for _ in 0..4 {
        let mut bad = solved(&served, &here, json!({})).await;
        bad["nonces"] = json!("0".repeat(64));
        assert_eq!(post(&served, &here, "/pow/token", bad).await.status, 400);
    }
    let raised = work(&served, &here, json!({})).await;
    assert!(raised >= base * 2, "{base} -> {raised}");
    let neighbour = Who::guest("192.0.2.2", DEVICE_A);
    assert_eq!(work(&served, &neighbour, json!({})).await, base);

    let held = neighbour.with(&token(&served, &neighbour, json!({})).await);
    for _ in 0..19 {
        assert_eq!(get(&served, &held, "/servers/nowhere").await.status, 404);
    }
    assert_eq!(
        work(&served, &neighbour, json!({})).await,
        base,
        "19 is no run yet"
    );
    assert_eq!(get(&served, &held, "/servers/nowhere").await.status, 404);
    assert!(
        work(&served, &neighbour, json!({})).await > base,
        "the 20th is"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_busy_copy_asks_for_more_work_but_never_past_the_cap_by_itself() {
    let (state, path) = temp_state("pow_score_load").await;
    let limits = std::sync::Arc::new(crate::limits::Limits {
        pow_load_high: 16,
        ..crate::limits::Limits::default()
    });
    let state = state
        .with_limits(limits)
        .with_clock(crate::clock::Clock::fixed(AT));
    turn_on(&state).await;
    let served = serve(&state).await;
    let here = Who::guest("192.0.2.1", DEVICE_A);
    let base = work(&served, &here, json!({})).await;
    let busy: Vec<_> = (0..12).map(|_| state.trust.score.fly()).collect();
    let loaded = work(&served, &here, json!({})).await;
    assert!(loaded > base && loaded <= base * 2, "{base} -> {loaded}");
    crate::api::trust::testing::store(&state, &[("pow_work_max", "4096")]).await;
    let capped = post(&served, &here, "/pow/challenge", json!({"min_work": 4096})).await;
    assert_eq!(
        capped.status, 200,
        "load alone never makes a wait: {}",
        capped.body
    );
    drop(busy);
    assert_eq!(work(&served, &here, json!({})).await, base);
    done(state, path).await;
}

#[tokio::test]
async fn a_right_password_answered_with_the_code_step_is_no_failed_sign_in() {
    let (state, path, served) = started("pow_score_code_step").await;
    let hash = crate::api::auth::hash_password("the-password-712")
        .await
        .expect("hash");
    crate::db::NewUser::plain("alice")
        .hash(&hash)
        .add(&state.db)
        .await;
    sqlx::query("UPDATE users SET totp_at = 1 WHERE username = 'alice'")
        .execute(&state.db)
        .await
        .expect("codes on");
    let here = Who::guest("192.0.2.1", DEVICE_A);
    let base = work(&served, &here, signin("alice")).await;
    for _ in 0..4 {
        let paid = here.with(&token(&served, &here, signin("alice")).await);
        let answer = post(
            &served,
            &paid,
            "/auth/login",
            json!({"username": "alice", "password": "the-password-712"}),
        )
        .await;
        assert_eq!(answer.status, 401, "{}", answer.body);
        assert!(
            answer.body["second_factor"]["pending"].is_string(),
            "{}",
            answer.body
        );
        state.clock.advance(4);
    }
    assert_eq!(work(&served, &here, signin("alice")).await, base);
    let paid = here.with(&token(&served, &here, signin("alice")).await);
    let guess = post(
        &served,
        &paid,
        "/auth/login",
        json!({"username": "alice", "password": "the-password-712", "code": "000000"}),
    )
    .await;
    assert_eq!(guess.status, 401, "{}", guess.body);
    assert!(
        work(&served, &here, signin("alice")).await > base,
        "a wrong code still counts"
    );
    state.clock.advance(4);
    fail(&state, &served, &here, "alice").await;
    assert!(
        work(&served, &here, signin("alice")).await > base,
        "a wrong password still counts"
    );
    done(state, path).await;
}
