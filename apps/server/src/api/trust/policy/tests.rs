use std::sync::Arc;

use serde_json::json;

use super::{Loaded, Said, judge};
use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{AT, DEVICE_A, Who, get, post, serve, sign_up, turn_on};

const EXAMPLE: &str = include_str!("../../../../../../deploy/pow-policy.example.yaml");

/// A file holding `text`, removed when the guard drops.
struct File(std::path::PathBuf);

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn file(text: &str) -> (File, String) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("rchat_pow_policy_{}_{n}.yaml", std::process::id()));
    std::fs::write(&path, text).expect("write");
    let shown = path.to_str().expect("path").to_string();
    (File(path), shown)
}

#[test]
fn the_example_parses_with_the_servers_reader_and_a_bad_file_stops_the_start() {
    let (_f, path) = file(EXAMPLE);
    let loaded = Loaded::from_env(Some(path)).expect("parses").expect("set");
    assert!(loaded.names().contains(&"office-network".to_string()));
    assert!(Loaded::from_env(None).expect("unset").is_none());
    assert!(
        Loaded::from_env(Some("  ".into()))
            .expect("blank")
            .is_none()
    );
    let (_bad, bad) = file("bots:\n  - name: x\n    remote_addresses: []\n    action: DENY\n");
    let error = Loaded::from_env(Some(bad.clone()))
        .err()
        .expect("refused")
        .to_string();
    assert!(
        error.starts_with(&format!("POW_POLICY_FILE ({bad}): ")),
        "{error}"
    );
    let missing = Loaded::from_env(Some("/nowhere/pow.yaml".into()))
        .err()
        .expect("missing");
    assert!(
        missing
            .to_string()
            .starts_with("POW_POLICY_FILE (/nowhere/pow.yaml): ")
    );
    let config = crate::config::AppConfig::from_map(&[("POW_POLICY_FILE", bad.as_str())]);
    assert!(config.is_err(), "the server doesn't start");
}

#[test]
fn page_rules_never_touch_api_requests_and_api_rules_do() {
    let headers = axum::http::HeaderMap::new();
    let builtin = Loaded::builtin();
    let ip = [192, 0, 2, 1].into();
    let mut browser = headers.clone();
    browser.insert("user-agent", "Mozilla/5.0".parse().unwrap());
    let get = axum::http::Method::GET;
    assert_eq!(
        judge(&builtin, &get, "/me", &browser, ip, false),
        Said::Weigh(0)
    );
    let (_f, path) = file(EXAMPLE);
    let example = Loaded::from_env(Some(path)).unwrap().unwrap();
    let office = [203, 0, 113, 9].into();
    assert_eq!(
        judge(&example, &get, "/me", &headers, office, false),
        Said::Allow
    );
    let mut crawler = headers.clone();
    crawler.insert("user-agent", "GPTBot/1.0".parse().unwrap());
    assert_eq!(
        judge(&example, &get, "/me", &crawler, ip, false),
        Said::Weigh(8),
        "a pages DENY doesn't touch the API; the WEIGH rule for no Accept-Language does"
    );
    let mut long = headers.clone();
    long.insert("accept-language", "x".repeat(9000).parse().unwrap());
    assert_eq!(
        judge(&example, &get, "/me", &long, ip, false),
        Said::Deny { cut: true },
        "8 KiB cut"
    );
}

#[tokio::test]
async fn the_gate_lets_through_denies_and_weighs_by_the_policy() {
    let (state, path) = temp_state("pow_policy_gate").await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    let served = serve(&state).await;
    sign_up(&served, "192.0.2.1", "root").await;
    let text = "bots:\n  - name: lab\n    scope: api\n    remote_addresses: [\"198.51.100.0/24\"]\n    action: ALLOW\n  - name: scrapers\n    scope: api\n    user_agent_regex: ^scraper\n    action: DENY\n  - name: suspicious\n    scope: both\n    user_agent_regex: ^odd\n    action: WEIGH\n    weight:\n      adjust: 16\n";
    let (_f, file_path) = file(text);
    state.trust.set_policy(Arc::new(
        Loaded::from_env(Some(file_path)).unwrap().unwrap(),
    ));
    turn_on(&state).await;
    let lab = Who::guest("198.51.100.4", DEVICE_A);
    assert_ne!(
        get(&served, &lab, "/servers/lobby").await.status,
        429,
        "allowed through"
    );
    let scraper = Who::plain("192.0.2.9", "scraper/2");
    let denied = get(&served, &scraper, "/servers/lobby").await;
    assert_eq!((denied.status, denied.error()), (404, "Not found"));
    let plain = Who::guest("192.0.2.9", DEVICE_A);
    let odd = Who {
        agent: "odd/1",
        ..Who::guest("192.0.2.10", DEVICE_A)
    };
    let base = post(&served, &plain, "/pow/challenge", json!({}))
        .await
        .body["work"]
        .as_u64()
        .unwrap();
    let weighed = post(&served, &odd, "/pow/challenge", json!({})).await.body["work"]
        .as_u64()
        .unwrap();
    assert_eq!(weighed, base * 4, "16 points double the work twice");
    done(state, path).await;
}

#[tokio::test]
async fn a_challenge_rule_asks_a_token_of_callers_the_settings_leave_free() {
    let (state, path) = temp_state("pow_policy_challenge").await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    let served = serve(&state).await;
    sign_up(&served, "192.0.2.1", "root").await;
    let text = "bots:\n  - name: watched\n    scope: api\n    remote_addresses: [\"203.0.113.0/24\"]\n    action: CHALLENGE\n";
    let (_f, file_path) = file(text);
    state.trust.set_policy(Arc::new(
        Loaded::from_env(Some(file_path)).unwrap().unwrap(),
    ));
    turn_on(&state).await;
    crate::api::trust::testing::store(&state, &[("pow_who", "accounts")]).await;
    let free = Who::guest("192.0.2.9", DEVICE_A);
    assert_ne!(get(&served, &free, "/servers/lobby").await.status, 429);
    let watched = Who::guest("203.0.113.9", DEVICE_A);
    assert_eq!(get(&served, &watched, "/servers/lobby").await.status, 429);
    let held = watched.with(&crate::api::trust::testing::general(&served, &watched).await);
    let paid = get(&served, &held, "/servers/lobby").await;
    assert_ne!(paid.status, 429);
    assert!(paid.header("x-trust-remaining").is_some());
    done(state, path).await;
}

#[test]
fn a_challenge_keeps_the_weight_of_the_rules_before_it() {
    let text = "bots:\n  - name: odd\n    scope: api\n    user_agent_regex: ^odd\n    action: WEIGH\n    weight:\n      adjust: 8\n  - name: watched\n    scope: api\n    user_agent_regex: ^odd\n    action: CHALLENGE\n";
    let (_f, path) = file(text);
    let loaded = Loaded::from_env(Some(path)).unwrap().unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("user-agent", "odd/1".parse().unwrap());
    let said = judge(
        &loaded,
        &axum::http::Method::POST,
        "/pow/challenge",
        &headers,
        [192, 0, 2, 1].into(),
        false,
    );
    assert_eq!(said, Said::Challenge(8));
}
