use std::time::Duration;

use serde_json::json;

use crate::api::trust::testing::{DEVICE_A, Who, general, get, post, serve, solved, turn_on};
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
    // Redis expires keys against its own wall clock. Anchor every copy to the same
    // instant of this run so a fixed historical date never makes keys expire on arrival.
    let clock = first.map_or_else(
        || crate::clock::Clock::fixed(crate::clock::Clock::system().unix()),
        |state| state.clock.clone(),
    );
    let state = AppState::new(db, hub, None, Some(bus), instance).with_clock(clock);
    state.trust.share(true);
    if first.is_none() {
        turn_on(&state).await;
    }
    state
}

async fn flush(state: &AppState) {
    let shared = state.bus.as_ref().expect("redis").shared();
    super::flush(state, &shared).await;
    assert!(state.trust.link.up(), "Redis must have answered");
}

/// Every count and used solution is shared across four copies of one instance through one
/// Redis. Drive each flush explicitly so the overshoot has a known bound.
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
            for state in &copies {
                flush(state).await;
            }
        }
    }
    assert!(paid >= 40, "{paid}");
    assert!(
        paid <= 40 + 4 * 3,
        "at most one flush of every copy over the budget: {paid}"
    );
}

/// `GET /pow/status` on a copy that never charged a token answers with what every copy spent,
/// read from the shared count. Needs a Redis-protocol server at `REDIS_URL`.
#[tokio::test]
#[ignore = "needs a Redis-protocol server at REDIS_URL"]
async fn a_copy_that_charged_nothing_reports_what_every_copy_spent() {
    let Some(url) = crate::config::test_env("REDIS_URL") else {
        return;
    };
    let prefix = format!("rchat-trust-{:08x}", rand::random::<u32>());
    let busy = copy(&url, &prefix, None).await;
    let idle = copy(&url, &prefix, Some(&busy)).await;
    let (served_busy, served_idle) = (serve(&busy).await, serve(&idle).await);
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let held = who.with(&general(&served_busy, &who).await);
    let budget = get(&served_busy, &held, "/pow/status").await.body["token"]["remaining"]
        .as_u64()
        .expect("remaining");
    for _ in 0..5 {
        assert_ne!(get(&served_busy, &held, "/servers/lobby").await.status, 429);
    }
    flush(&busy).await;
    let read = get(&served_idle, &held, "/pow/status").await;
    assert_eq!(read.status, 200);
    assert_eq!(read.body["token"]["remaining"].as_u64(), Some(budget - 5));
}

#[tokio::test]
async fn a_silent_redis_keeps_the_meter_local_for_thirty_seconds() {
    let (state, path) = crate::api::test_util::temp_state("trust_meter_outage").await;
    turn_on(&state).await;
    state.trust.share(true);
    let served = serve(&state).await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let held = who.with(&general(&served, &who).await);
    let read = || get(&served, &held, "/servers/lobby");
    let first = read().await;
    let left: u32 = first
        .header("x-trust-remaining")
        .expect("charged")
        .parse()
        .unwrap();

    // The TCP listener accepts connections into its backlog but never sends a reply.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = silent.local_addr().expect("bound");
    let conn = redis::Client::open(format!("redis://{addr}"))
        .expect("url")
        .get_connection_manager_lazy(redis::aio::ConnectionManagerConfig::new())
        .expect("manager");
    let down = super::Shared::new(conn, "rchat-test");
    tokio::time::pause();
    super::flush(&state, &down).await;
    assert!(!state.trust.link.up());
    tokio::time::advance(Duration::from_secs(29)).await;
    assert!(!state.trust.link.up());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(state.trust.link.up());
    tokio::time::resume();

    super::flush(&state, &down).await;
    assert!(!state.trust.link.up());
    let local = read().await;
    assert_eq!(
        local
            .header("x-trust-remaining")
            .unwrap()
            .parse::<u32>()
            .unwrap(),
        left - 1
    );
    let pending = state.trust.with(|trust| trust.meter_drain());
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].units, 2,
        "the failed flush and the local charge both count"
    );

    crate::api::test_util::done(state, path).await;
}
