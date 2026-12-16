use std::time::Duration;

use serde_json::json;

use crate::api::trust::testing::{AT, DEVICE_A, Who, general, get, post, serve, solved, turn_on};
use crate::state::AppState;

/// A copy of the instance on the database of `first` (or a new one), sharing the Redis at
/// `url`.
async fn copy(url: &str, prefix: &str, first: Option<&AppState>) -> AppState {
    use std::sync::Arc;
    let (db, instance) = match first {
        Some(first) => (first.db.clone(), first.instance.clone()),
        None => {
            let (state, _path) = crate::api::test_util::temp_state("trust_meter").await;
            (state.db.clone(), state.instance.clone())
        }
    };
    let (hub, bus) = crate::bus::connect(
        url,
        prefix,
        crate::bus::DEFAULT_HUB_MAXLEN,
        crate::config::Roles::ALL,
        Arc::new(crate::crypt::frames::Frames::plain()),
    )
    .await
    .expect("redis");
    let state = AppState::new(db, hub, None, Some(bus), instance)
        .with_clock(crate::clock::Clock::fixed(AT));
    if first.is_none() {
        turn_on(&state).await;
    }
    state
}

/// Every count and used solution is shared across four copies of one instance through one
/// Redis, and a copy that loses Redis counts alone. Needs a Redis-protocol server at
/// `REDIS_URL`.
#[tokio::test]
#[ignore = "needs a Redis-protocol server at REDIS_URL"]
async fn four_copies_share_their_counts_and_their_used_solutions() {
    let Some(url) = crate::config::test_env("REDIS_URL") else {
        return;
    };
    let prefix = format!("rchat-trust-{:08x}", rand::random::<u32>());
    let first = copy(&url, &prefix, None).await;
    let mut copies = vec![first.clone()];
    for _ in 1..4 {
        copies.push(copy(&url, &prefix, Some(&first)).await);
    }
    crate::api::trust::testing::store(&first, &[("pow_guest_budget", "40")]).await;
    let tasks: Vec<_> = copies.iter().filter_map(super::spawn).collect();
    let served: Vec<_> = futures_util::future::join_all(copies.iter().map(serve)).await;
    let who = Who::guest("192.0.2.1", DEVICE_A);

    let solution = solved(&served[0], &who, json!({})).await;
    assert_eq!(
        post(&served[1], &who, "/pow/token", solution.clone())
            .await
            .status,
        200
    );
    for other in &served[2..] {
        assert_eq!(
            post(other, &who, "/pow/token", solution.clone())
                .await
                .status,
            400,
            "another copy refuses a solution one copy took"
        );
    }

    let held = who.with(&general(&served[0], &who).await);
    let mut paid = 0;
    for round in 0..30 {
        for copy in &served {
            if get(copy, &held, "/servers/lobby").await.status != 429 {
                paid += 1;
            }
        }
        if round % 3 == 2 {
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
    }
    assert!(paid >= 40, "{paid}");
    assert!(
        paid <= 40 + 4 * 3,
        "at most one flush of every copy over the budget: {paid}"
    );
    for task in tasks {
        task.abort();
    }
}
