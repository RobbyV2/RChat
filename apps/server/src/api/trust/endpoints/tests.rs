use axum::http::HeaderMap;
use serde_json::{Value, json};

use super::redeem;
use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{
    AT, DEVICE_A, DEVICE_B, Served, Who, general, get, post, serve, sign_up, solve, solved, store,
    token, turn_on,
};
use crate::state::AppState;

const INVALID: &str = "Invalid or expired challenge";

async fn started(tag: &str) -> (AppState, std::path::PathBuf, Served) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    turn_on(&state).await;
    let served = serve(&state).await;
    (state, path, served)
}

fn refused(answer: &crate::api::trust::testing::Answer) {
    assert_eq!(
        (answer.status, answer.error()),
        (400, INVALID),
        "{}",
        answer.body
    );
    assert_eq!(answer.body["reason"]["kind"], "invalid");
}

#[tokio::test]
async fn nothing_answers_while_proof_of_work_is_off() {
    let (state, path) = temp_state("pow_endpoints_off").await;
    let served = serve(&state).await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    for answer in [
        post(&served, &who, "/pow/challenge", json!({})).await,
        post(
            &served,
            &who,
            "/pow/token",
            json!({"challenge": "c1.1.e30.AAAA", "nonces": ""}),
        )
        .await,
        get(&served, &who, "/pow/status").await,
    ] {
        assert_eq!(answer.status, 404, "{}", answer.body);
        assert_eq!(
            answer.body["reason"],
            json!({"kind": "off_site", "control": "pow"})
        );
    }
    let off = redeem(&state, &HeaderMap::new(), "c1.1.e30.AAAA", "", 0)
        .await
        .expect_err("off");
    assert_eq!(off.status().as_u16(), 404);
    assert!(
        sqlx::query("SELECT 1 FROM settings WHERE key LIKE 'trust%'")
            .fetch_optional(&state.db)
            .await
            .expect("rows")
            .is_none(),
        "no key is made while it is off"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_device_without_an_account_solves_for_an_hour_of_reading() {
    let (state, path, served) = started("pow_endpoints_guest").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let challenge = post(&served, &who, "/pow/challenge", json!({})).await;
    assert_eq!(challenge.status, 200, "{}", challenge.body);
    let c = &challenge.body;
    let sealed = c["challenge"].as_str().expect("challenge");
    assert!(sealed.starts_with("c1.1."));
    assert_eq!(
        (&c["alg"], &c["k"], &c["work"]),
        (&json!("s256"), &json!(4), &json!(2048))
    );
    assert_eq!(
        c["target"],
        json!(rchat_pow::target_for(4, 2048).to_string())
    );
    assert_eq!(
        c["expires_at"],
        json!(AT as u64 + rchat_pow::life_secs(2048, 500_000))
    );
    assert_eq!(
        c["estimate"],
        json!({"laptop_ms": 1, "phone_ms": 1, "slow_phone_ms": 2})
    );
    let body = json!({"challenge": sealed, "nonces": solve(c), "elapsed_ms": 12});
    let issued = post(&served, &who, "/pow/token", body.clone()).await;
    assert_eq!(issued.status, 200, "{}", issued.body);
    let t = &issued.body;
    assert!(t["token"].as_str().expect("token").starts_with("t1.1."));
    assert_eq!(
        (&t["kind"], &t["budget"], &t["level"]),
        (&json!("general"), &json!(3000), &json!(2048))
    );
    assert_eq!(
        (&t["expires_at"], &t["renew_at"]),
        (&json!(AT + 3600), &json!(AT + 2880))
    );
    refused(&post(&served, &who, "/pow/token", body).await);
    done(state, path).await;
}

#[tokio::test]
async fn an_account_solves_for_its_session_and_a_device_for_itself() {
    let (state, path, served) = started("pow_endpoints_account").await;
    let session = sign_up(&served, "192.0.2.1", "oak").await;
    sqlx::query("UPDATE users SET created_at = $1 WHERE username = 'oak'")
        .bind(AT - 8 * 86_400)
        .execute(&state.db)
        .await
        .expect("an account older than a week");
    let account = Who::account("192.0.2.1", &session);
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let challenge = post(&served, &account, "/pow/challenge", json!({})).await;
    assert_eq!(challenge.body["work"], json!(1024), "{}", challenge.body);
    let solution = json!({
        "challenge": challenge.body["challenge"],
        "nonces": solve(&challenge.body),
    });
    refused(&post(&served, &device, "/pow/token", solution.clone()).await);
    let moved = Who::account("198.51.100.7", &session);
    let issued = post(&served, &moved, "/pow/token", solution).await;
    assert_eq!(
        issued.status, 200,
        "a session keeps its challenge on another network"
    );
    assert_eq!(
        (
            &issued.body["kind"],
            &issued.body["budget"],
            &issued.body["expires_at"]
        ),
        (&json!("general"), &json!(30_000), &json!(AT + 43_200))
    );
    let for_device = solved(&served, &device, json!({})).await;
    refused(&post(&served, &account, "/pow/token", for_device.clone()).await);
    assert_eq!(
        post(&served, &device, "/pow/token", for_device)
            .await
            .status,
        200
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_guest_challenge_is_for_one_device_at_one_address() {
    let (state, path, served) = started("pow_endpoints_binding").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    for other in [
        Who::guest("192.0.2.2", DEVICE_A),
        Who::guest("192.0.2.1", DEVICE_B),
        Who::plain("192.0.2.1", "Browser"),
    ] {
        let solution = solved(&served, &who, json!({})).await;
        refused(&post(&served, &other, "/pow/token", solution.clone()).await);
        assert_eq!(
            post(&served, &who, "/pow/token", solution).await.status,
            200,
            "a refusal spends nothing"
        );
    }
    let v6 = Who::guest("2001:db8:1:2::7", DEVICE_A);
    let solution = solved(&served, &v6, json!({})).await;
    let neighbour = Who::guest("2001:db8:1:2:ffff::9", DEVICE_A);
    assert_eq!(
        post(&served, &neighbour, "/pow/token", solution)
            .await
            .status,
        200,
        "an IPv6 /64 is one address group"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_sign_in_challenge_is_for_the_device_and_the_username_whatever_the_session() {
    let (state, path, served) = started("pow_endpoints_signin").await;
    let session = sign_up(&served, "192.0.2.1", "oak").await;
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let signed_in = Who::account("192.0.2.1", &session);
    let ask = json!({"class": "signin", "username": "Alice"});
    let challenge = post(&served, &signed_in, "/pow/challenge", ask.clone()).await;
    assert_eq!(challenge.body["work"], json!(2048), "{}", challenge.body);
    let solution = json!({
        "challenge": challenge.body["challenge"],
        "nonces": solve(&challenge.body),
    });
    let issued = post(&served, &device, "/pow/token", solution).await;
    assert_eq!(issued.status, 200, "{}", issued.body);
    assert_eq!(
        (
            &issued.body["kind"],
            &issued.body["budget"],
            &issued.body["expires_at"],
            &issued.body["renew_at"]
        ),
        (
            &json!("signin"),
            &json!(10),
            &json!(AT + 900),
            &json!(AT + 720)
        )
    );
    let elsewhere = Who::guest("192.0.2.9", DEVICE_A);
    let solution = solved(&served, &device, ask.clone()).await;
    refused(&post(&served, &elsewhere, "/pow/token", solution).await);
    let named = post(&served, &device, "/pow/challenge", ask).await;
    let unnamed = post(
        &served,
        &device,
        "/pow/challenge",
        json!({"class": "signin"}),
    )
    .await;
    let other = post(
        &served,
        &device,
        "/pow/challenge",
        json!({"class": "signin", "username": "nobody-by-this-name"}),
    )
    .await;
    for answer in [&named, &unnamed, &other] {
        assert_eq!(answer.status, 200);
        assert_eq!(
            answer.body["work"], named.body["work"],
            "the same for any username"
        );
    }
    let general = post(
        &served,
        &device,
        "/pow/challenge",
        json!({"username": "alice"}),
    )
    .await;
    assert_eq!(
        general.status, 200,
        "a username on a general challenge is left out"
    );
    done(state, path).await;
}

#[tokio::test]
async fn every_refusal_of_a_solution_reads_the_same() {
    let (state, path, served) = started("pow_endpoints_refusals").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let good = solved(&served, &who, json!({})).await;
    let sealed = good["challenge"].as_str().expect("challenge").to_string();
    let nonces = good["nonces"].as_str().expect("nonces").to_string();
    let mut tampered = sealed.clone();
    tampered.replace_range(8..9, if &sealed[8..9] == "A" { "B" } else { "A" });
    let other_key = rchat_pow::seal(&[9; 32], "c1", "1", b"{}");
    let unknown_key = sealed.replacen("c1.1.", "c1.7.", 1);
    let as_token = sealed.replacen("c1.", "t1.", 1);
    for (challenge, nonces) in [
        (sealed.as_str(), ""),
        (sealed.as_str(), &nonces[16..]),
        (sealed.as_str(), "zz"),
        (sealed.as_str(), &"0".repeat(64)),
        (sealed.as_str(), &format!("g{}", &nonces[1..])),
        (tampered.as_str(), nonces.as_str()),
        (other_key.as_str(), nonces.as_str()),
        (unknown_key.as_str(), nonces.as_str()),
        (as_token.as_str(), nonces.as_str()),
        ("", nonces.as_str()),
        (&"c".repeat(5000), nonces.as_str()),
    ] {
        let answer = post(
            &served,
            &who,
            "/pow/token",
            json!({"challenge": challenge, "nonces": nonces}),
        )
        .await;
        refused(&answer);
    }
    assert_eq!(
        post(&served, &who, "/pow/token", good.clone()).await.status,
        200,
        "none of them spent the solution"
    );
    let late = solved(&served, &who, json!({})).await;
    state
        .clock
        .advance(rchat_pow::life_secs(2048, 500_000) as i64 + 30);
    refused(&post(&served, &who, "/pow/token", late).await);
    done(state, path).await;
}

#[tokio::test]
async fn the_ask_chooses_the_class_the_algorithm_and_the_least_work() {
    let (state, path, served) = started("pow_endpoints_ask").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    for (ask, error, field) in [
        (json!({"class": "bulk"}), "Unknown class", "class"),
        (
            json!({"algs": ["argon2"]}),
            "No supported algorithm",
            "algs",
        ),
        (json!({"algs": []}), "No supported algorithm", "algs"),
    ] {
        let answer = post(&served, &who, "/pow/challenge", ask).await;
        assert_eq!((answer.status, answer.error()), (400, error));
        assert_eq!(answer.body["reason"]["field"], json!(field));
    }
    let page = post(&served, &who, "/pow/challenge", json!({"class": "page"})).await;
    assert_eq!(
        (page.status, page.error()),
        (404, "Not found"),
        "a page challenge while the page check is off"
    );
    let listed = post(
        &served,
        &who,
        "/pow/challenge",
        json!({"algs": ["equihash", "s256"], "class": "general"}),
    )
    .await;
    assert_eq!((listed.status, &listed.body["alg"]), (200, &json!("s256")));
    let raised = post(&served, &who, "/pow/challenge", json!({"min_work": 6000})).await;
    assert_eq!(raised.body["work"], json!(6000), "{}", raised.body);
    assert_eq!(
        raised.body["expires_at"],
        json!(AT as u64 + rchat_pow::life_secs(6000, 500_000))
    );
    let below = post(&served, &who, "/pow/challenge", json!({"min_work": 5})).await;
    assert_eq!(below.body["work"], json!(2048));
    let issued = token(&served, &who, json!({"min_work": 6000})).await;
    let status = get(&served, &who.with(&issued), "/pow/status").await;
    assert_eq!(status.body["token"]["level"], json!(6000));
    done(state, path).await;
}

#[tokio::test]
async fn work_past_the_cap_is_a_wait_that_doubles_for_that_requester_only() {
    let (state, path, served) = started("pow_endpoints_wait").await;
    store(
        &state,
        &[
            ("pow_work_general", "2048"),
            ("pow_work_max", "4096"),
            ("pow_suspect_ranges", "192.0.2.0/24"),
        ],
    )
    .await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let ask = || post(&served, &who, "/pow/challenge", json!({}));
    let waits = |answer: &crate::api::trust::testing::Answer| {
        assert_eq!(answer.status, 429, "{}", answer.body);
        assert_eq!(answer.error(), "Too many requests. Try again later");
        assert_eq!(answer.body["reason"]["kind"], "rate");
        let wait = answer.body["reason"]["retry_after"].as_u64().expect("wait");
        assert_eq!(
            answer.header("retry-after"),
            Some(wait.to_string().as_str())
        );
        wait
    };
    assert_eq!(waits(&ask().await), 60);
    state.clock.advance(30);
    assert_eq!(waits(&ask().await), 30, "the same wait until it ends");
    state.clock.advance(30);
    assert_eq!(waits(&ask().await), 120);
    state.clock.advance(120);
    assert_eq!(waits(&ask().await), 240);
    let neighbour = Who::guest("192.0.2.1", DEVICE_B);
    assert_eq!(
        waits(&post(&served, &neighbour, "/pow/challenge", json!({})).await),
        60,
        "another device at the address starts its own wait"
    );
    let unsuspected = Who::guest("198.51.100.1", DEVICE_A);
    assert_eq!(
        post(&served, &unsuspected, "/pow/challenge", json!({}))
            .await
            .status,
        200
    );
    let over = post(
        &served,
        &unsuspected,
        "/pow/challenge",
        json!({"min_work": 4097}),
    )
    .await;
    assert_eq!(over.status, 429, "the least work asked for is capped too");
    done(state, path).await;
}

#[tokio::test]
async fn each_requester_has_its_own_cap() {
    let (state, path, served) = started("pow_endpoints_caps").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    for n in 0..30 {
        let answer = post(&served, &who, "/pow/challenge", json!({})).await;
        assert_eq!(answer.status, 200, "challenge {n}");
    }
    let capped = post(&served, &who, "/pow/challenge", json!({})).await;
    assert_eq!(
        (capped.status, capped.header("retry-after")),
        (429, Some("60"))
    );
    let other_device = Who::guest("192.0.2.1", DEVICE_B);
    assert_eq!(
        post(&served, &other_device, "/pow/challenge", json!({}))
            .await
            .status,
        200,
        "a device with its own id is not its neighbour"
    );
    let old_app = Who::plain("192.0.2.1", "Old app");
    for n in 0..30 {
        let answer = post(&served, &old_app, "/pow/challenge", json!({})).await;
        assert_eq!(answer.status, 200, "challenge {n} without an id");
    }
    assert_eq!(
        post(&served, &old_app, "/pow/challenge", json!({}))
            .await
            .status,
        429,
        "callers without an id share their address and user agent"
    );
    assert_eq!(
        post(
            &served,
            &Who::plain("192.0.2.1", "Other app"),
            "/pow/challenge",
            json!({})
        )
        .await
        .status,
        200
    );
    state.clock.advance(60);
    assert_eq!(
        post(&served, &who, "/pow/challenge", json!({}))
            .await
            .status,
        200,
        "a minute later"
    );
    for n in 0..30 {
        assert_eq!(get(&served, &who, "/pow/status").await.status, 200, "{n}");
    }
    assert_eq!(get(&served, &who, "/pow/status").await.status, 429);
    done(state, path).await;
}

#[tokio::test]
async fn the_status_reads_the_token_a_request_sent() {
    let (state, path, served) = started("pow_endpoints_status").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let none = get(&served, &who, "/pow/status").await;
    assert_eq!(
        none.body,
        json!({"enabled": true, "token": null, "needs": {"general": true, "signin": true}})
    );
    let held = general(&served, &who).await;
    let read = get(&served, &who.with(&held), "/pow/status").await;
    assert_eq!(
        read.body["token"],
        json!({"valid": true, "kind": "general", "expires_at": AT + 3600, "remaining": 3000, "level": 2048})
    );
    let elsewhere = Who::guest("192.0.2.2", DEVICE_A);
    assert_eq!(
        get(&served, &elsewhere.with(&held), "/pow/status")
            .await
            .body["token"],
        json!({"valid": false})
    );
    assert_eq!(
        get(
            &served,
            &who.with("t1.1.e30.AAAAAAAAAAAAAAAAAAAAAA"),
            "/pow/status"
        )
        .await
        .body["token"],
        json!({"valid": false})
    );
    let signin = token(&served, &who, json!({"class": "signin"})).await;
    let read = get(&served, &who.with(&signin), "/pow/status").await;
    assert_eq!(
        (
            &read.body["token"]["kind"],
            &read.body["token"]["remaining"]
        ),
        (&json!("signin"), &json!(10))
    );
    store(&state, &[("pow_who", "accounts"), ("pow_signin", "0")]).await;
    assert_eq!(
        get(&served, &who, "/pow/status").await.body["needs"],
        json!({"general": false, "signin": false})
    );
    let session = sign_up(&served, "192.0.2.1", "oak").await;
    assert_eq!(
        get(&served, &Who::account("192.0.2.1", &session), "/pow/status")
            .await
            .body["needs"],
        json!({"general": true, "signin": false})
    );
    done(state, path).await;
}

fn headers_of(who: &Who) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("user-agent", who.agent.parse().expect("agent"));
    if let Some(id) = who.client {
        headers.insert("x-trust-client", id.parse().expect("id"));
    }
    if let Some(session) = &who.bearer {
        headers.insert(
            "authorization",
            format!("Bearer {session}").parse().expect("bearer"),
        );
    }
    headers
}

/// `redeem` as a handler of a request from `who` would call it.
async fn redeemed(
    state: &AppState,
    who: &Who,
    solution: &Value,
) -> Result<rchat_pow::service::Solved, (u16, String)> {
    let ip: std::net::IpAddr = who.from.parse().expect("address");
    crate::api::budget::as_client(
        crate::api::budget::group(ip),
        redeem(
            state,
            &headers_of(who),
            solution["challenge"].as_str().expect("challenge"),
            solution["nonces"].as_str().expect("nonces"),
            0,
        ),
    )
    .await
    .map_err(|e| (e.status().as_u16(), e.error().to_string()))
}

#[tokio::test]
async fn a_solution_counts_once_for_a_token_or_for_a_handler_that_redeems_it() {
    let (state, path, served) = started("pow_endpoints_redeem").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let invalid = Err((400, INVALID.to_string()));
    let first = solved(&served, &who, json!({"min_work": 3000})).await;
    let got = redeemed(&state, &who, &first).await.expect("redeemed");
    assert_eq!(got.level(), 3000);
    assert_eq!(got.nonce().len(), 22);
    assert_eq!(
        got.expires_at(),
        AT as u64 + rchat_pow::life_secs(3000, 500_000)
    );
    refused(&post(&served, &who, "/pow/token", first.clone()).await);
    assert_eq!(redeemed(&state, &who, &first).await.map(|_| ()), invalid);

    let second = solved(&served, &who, json!({})).await;
    assert_eq!(
        post(&served, &who, "/pow/token", second.clone())
            .await
            .status,
        200
    );
    assert_eq!(redeemed(&state, &who, &second).await.map(|_| ()), invalid);

    let signin = solved(&served, &who, json!({"class": "signin"})).await;
    assert_eq!(redeemed(&state, &who, &signin).await.map(|_| ()), invalid);
    assert_eq!(
        post(&served, &who, "/pow/token", signin).await.status,
        200,
        "the refusal spent nothing"
    );

    let third = solved(&served, &who, json!({})).await;
    let elsewhere = Who::guest("192.0.2.2", DEVICE_A);
    assert_eq!(
        redeemed(&state, &elsewhere, &third).await.map(|_| ()),
        invalid
    );
    let mut wrong = third.clone();
    wrong["nonces"] = json!("0".repeat(64));
    assert_eq!(redeemed(&state, &who, &wrong).await.map(|_| ()), invalid);
    assert!(redeemed(&state, &who, &third).await.is_ok());

    let session = sign_up(&served, "192.0.2.1", "oak").await;
    let account = Who::account("192.0.2.1", &session);
    let own = solved(&served, &account, json!({})).await;
    assert_eq!(redeemed(&state, &who, &own).await.map(|_| ()), invalid);
    assert!(redeemed(&state, &account, &own).await.is_ok());

    let late = solved(&served, &who, json!({})).await;
    state.clock.advance(400);
    assert_eq!(redeemed(&state, &who, &late).await.map(|_| ()), invalid);
    done(state, path).await;
}

#[tokio::test]
async fn the_instance_document_names_the_trust_header_and_the_solver() {
    let (state, path, served) = started("pow_endpoints_discovery").await;
    let who = Who::guest("192.0.2.1", DEVICE_A);
    let instance = get(&served, &who, "/instance").await;
    assert_eq!(
        instance.body["trust"],
        json!({
            "version": 1,
            "algs": ["s256"],
            "header": "X-Trust-Token",
            "wasm": "/pow/rchat_pow.wasm",
            "page_gate": true,
            "forward_auth": false
        })
    );
    done(state, path).await;
}

#[test]
fn the_api_document_says_how_to_get_a_token() {
    use utoipa::OpenApi;
    let doc = crate::api::openapi::ApiDoc::openapi();
    let text = doc.info.description.unwrap_or_default();
    let about = text
        .split("\n\n")
        .find(|paragraph| paragraph.starts_with("**Proof of work.**"))
        .expect("the paragraph");
    for word in [
        "POST /api/v1/pow/challenge",
        "POST /api/v1/pow/token",
        "GET /api/v1/pow/status",
        "X-Trust-Token",
        "X-Trust-Client",
        "X-Trust-Required",
        "X-Trust-Remaining",
        "rchat-pow-seed1\\0",
        "rchat-pow1",
        "little endian",
        "big endian",
        "crates/pow",
        "scripts/pow/solve.mjs",
        "scripts/pow/solve.py",
    ] {
        assert!(about.contains(word), "{word}");
    }
    assert!(about.is_ascii() && about.len() < 2000);
    assert!(
        doc.tags
            .unwrap_or_default()
            .iter()
            .any(|tag| tag.name == "Trust")
    );
}
