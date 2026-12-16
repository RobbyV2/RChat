use std::net::SocketAddr;

use axum::Router;
use serde_json::{Value, json};

use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{AT, sign_up, store, turn_on};
use crate::server::client_ip::ProxyTrust;
use crate::server::route_builder::{Frontend, register_routes};
use crate::state::AppState;

const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0";

/// The whole site: the API and, outside it, a stand-in for the app's pages.
async fn site(state: &AppState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let mut config = crate::config::AppConfig::without_frontend();
    config.proxy_trust = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let pages = Router::new().fallback(|| async {
        (
            [("content-type", "text/html")],
            "<!doctype html><p>the app</p>",
        )
    });
    let app = register_routes(Some(Frontend::Service(pages)), None, &config, state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    (addr, task)
}

/// A form body of `pairs`.
fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

async fn open(addr: SocketAddr, path: &str, agent: &str, pass: Option<&str>) -> reqwest::Response {
    let mut req = client()
        .get(format!("http://{addr}{path}"))
        .header("accept", "text/html,application/xhtml+xml")
        .header("user-agent", agent)
        .header("x-forwarded-for", "192.0.2.1");
    if let Some(pass) = pass {
        req = req.header("cookie", format!("other=1; rchat_pass={pass}"));
    }
    req.send().await.expect("answered")
}

async fn started(tag: &str) -> (AppState, std::path::PathBuf, SocketAddr) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    let (addr, _task) = site(&state).await;
    (state, path, addr)
}

/// Solves a page challenge from `agent` and posts the form; the pass endpoint's answer.
async fn solve_page(addr: SocketAddr, agent: &str, to: &str) -> reqwest::Response {
    let asked: Value = client()
        .post(format!("http://{addr}/api/v1/pow/challenge"))
        .header("user-agent", agent)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/json")
        .body(json!({"class": "page"}).to_string())
        .send()
        .await
        .expect("challenge")
        .bytes()
        .await
        .map(|b| serde_json::from_slice(&b).expect("json"))
        .expect("body");
    let nonces = crate::api::trust::testing::solve(&asked);
    client()
        .post(format!("http://{addr}/api/v1/pow/pass"))
        .header("user-agent", agent)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&[
            ("challenge", asked["challenge"].as_str().expect("challenge")),
            ("nonces", nonces.as_str()),
            ("to", to),
        ]))
        .send()
        .await
        .expect("pass")
}

fn pass_of(res: &reqwest::Response) -> String {
    let cookie = res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .expect("a cookie");
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax") && cookie.contains("Path=/")
    );
    cookie
        .split(';')
        .next()
        .and_then(|c| c.strip_prefix("rchat_pass="))
        .expect("the pass")
        .to_string()
}

#[tokio::test]
async fn browsers_meet_the_check_only_while_it_is_on() {
    let (state, path, addr) = started("pow_pages_on").await;
    sign_up(
        &crate::api::trust::testing::serve(&state).await,
        "192.0.2.1",
        "root",
    )
    .await;
    let page = open(addr, "/s/lobby", BROWSER, None).await;
    assert_eq!(
        page.text().await.expect("body"),
        "<!doctype html><p>the app</p>",
        "off"
    );
    turn_on(&state).await;
    let page = open(addr, "/s/lobby", BROWSER, None).await;
    assert!(page.headers().get("x-trust-gate").is_none(), "pages off");
    store(&state, &[("pow_pages", "1")]).await;
    let checked = open(addr, "/s/lobby?x=1", BROWSER, None).await;
    assert_eq!(checked.status(), 200);
    let headers = checked.headers().clone();
    assert_eq!(headers.get("x-trust-gate").unwrap(), "1");
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    let csp = headers
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .expect("csp")
        .to_string();
    let nonce = csp
        .split("'nonce-")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())
        .expect("nonce")
        .to_string();
    let body = checked.text().await.expect("body");
    assert!(body.contains(&format!("<script nonce=\"{nonce}\">")));
    assert!(body.contains("value=\"/s/lobby?x=1\""));
    assert!(body.contains("/pow/rchat_pow.wasm"));
    let script = open(addr, "/s/lobby", "curl/8.0", None).await;
    assert!(
        script.headers().get("x-trust-gate").is_none(),
        "only browsers by default"
    );
    for passed in [
        "/pow/rchat_pow.wasm",
        "/sw.js",
        "/_next/static/x.js",
        "/widget/1",
    ] {
        let res = open(addr, passed, BROWSER, None).await;
        assert!(res.headers().get("x-trust-gate").is_none(), "{passed}");
    }
    let api = open(addr, "/api/v1/settings", BROWSER, None).await;
    assert!(api.headers().get("x-trust-gate").is_none());
    done(state, path).await;
}

#[tokio::test]
async fn a_solved_check_sets_a_pass_for_that_browser_and_sends_it_on() {
    let (state, path, addr) = started("pow_pages_pass").await;
    turn_on(&state).await;
    store(&state, &[("pow_pages", "1")]).await;
    let passed = solve_page(addr, BROWSER, "/s/lobby?x=1").await;
    assert_eq!(passed.status(), 303);
    assert_eq!(passed.headers().get("location").unwrap(), "/s/lobby?x=1");
    let pass = pass_of(&passed);
    assert!(pass.starts_with("g1."));
    let page = open(addr, "/s/lobby", BROWSER, Some(&pass)).await;
    assert!(
        page.headers().get("x-trust-gate").is_none(),
        "the pass opens the pages"
    );
    let other = open(addr, "/s/lobby", "Mozilla/5.0 (Other)", Some(&pass)).await;
    assert!(
        other.headers().get("x-trust-gate").is_some(),
        "bound to the user agent"
    );
    for (to, went) in [
        ("//evil.com", "/"),
        ("/\t/evil.com", "/"),
        ("https://evil.com/", "/"),
        ("/\\evil.com", "/"),
        ("/s/ok", "/s/ok"),
    ] {
        let res = solve_page(addr, BROWSER, to).await;
        assert_eq!(res.headers().get("location").unwrap(), went, "{to:?}");
    }
    state.clock.advance(7 * 86_400 + 60);
    let late = open(addr, "/s/lobby", BROWSER, Some(&pass)).await;
    assert!(
        late.headers().get("x-trust-gate").is_some(),
        "the pass lasts POW_PAGE_DAYS"
    );
    let unused = {
        let asked: Value = client()
            .post(format!("http://{addr}/api/v1/pow/challenge"))
            .header("user-agent", BROWSER)
            .header("x-forwarded-for", "192.0.2.1")
            .header("content-type", "application/json")
            .body(json!({"class": "page"}).to_string())
            .send()
            .await
            .expect("challenge")
            .bytes()
            .await
            .map(|b| serde_json::from_slice::<Value>(&b).expect("json"))
            .expect("body");
        let nonces = crate::api::trust::testing::solve(&asked);
        (
            asked["challenge"].as_str().expect("challenge").to_string(),
            nonces,
        )
    };
    store(&state, &[("pow_pages", "0")]).await;
    let off = client()
        .post(format!("http://{addr}/api/v1/pow/pass"))
        .header("user-agent", BROWSER)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&[("challenge", &unused.0), ("nonces", &unused.1)]))
        .send()
        .await
        .expect("pass");
    assert_eq!(off.status(), 404, "no pass while the page check is off");
    done(state, path).await;
}

#[tokio::test]
async fn a_used_or_wrong_solution_and_a_general_challenge_buy_no_pass() {
    let (state, path, addr) = started("pow_pages_refused").await;
    turn_on(&state).await;
    store(&state, &[("pow_pages", "1")]).await;
    let bad = client()
        .post(format!("http://{addr}/api/v1/pow/pass"))
        .header("user-agent", BROWSER)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&[("challenge", "c1.1.e30.AAAA"), ("nonces", "00")]))
        .send()
        .await
        .expect("pass");
    assert_eq!(bad.status(), 400);
    let general: Value = client()
        .post(format!("http://{addr}/api/v1/pow/challenge"))
        .header("user-agent", BROWSER)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("challenge")
        .bytes()
        .await
        .map(|b| serde_json::from_slice(&b).expect("json"))
        .expect("body");
    let nonces = crate::api::trust::testing::solve(&general);
    let refused = client()
        .post(format!("http://{addr}/api/v1/pow/pass"))
        .header("user-agent", BROWSER)
        .header("x-forwarded-for", "192.0.2.1")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&[
            ("challenge", general["challenge"].as_str().unwrap()),
            ("nonces", nonces.as_str()),
        ]))
        .send()
        .await
        .expect("pass");
    assert_eq!(refused.status(), 400, "a general challenge buys no pass");
    done(state, path).await;
}

#[tokio::test]
async fn page_rules_of_the_policy_deny_or_let_through() {
    let (state, path, addr) = started("pow_pages_policy").await;
    turn_on(&state).await;
    store(&state, &[("pow_pages", "1")]).await;
    let text = "bots:\n  - name: crawlers\n    user_agent_regex: GPTBot\n    action: DENY\n  - name: office\n    remote_addresses: [\"192.0.2.0/24\"]\n    user_agent_regex: Office\n    action: ALLOW\n  - name: browsers\n    user_agent_regex: Mozilla\n    action: CHALLENGE\n";
    let file = std::env::temp_dir().join(format!("rchat_pages_policy_{}.yaml", std::process::id()));
    std::fs::write(&file, text).expect("file");
    let loaded = crate::api::trust::policy::Loaded::from_env(Some(file.display().to_string()))
        .expect("parses")
        .expect("set");
    let _ = std::fs::remove_file(&file);
    state.trust.set_policy(std::sync::Arc::new(loaded));
    assert_eq!(open(addr, "/", "GPTBot/1.0", None).await.status(), 403);
    let office = open(addr, "/", "Mozilla/5.0 Office", None).await;
    assert!(office.headers().get("x-trust-gate").is_none());
    assert!(
        open(addr, "/", BROWSER, None)
            .await
            .headers()
            .get("x-trust-gate")
            .is_some()
    );
    done(state, path).await;
}
