use serde_json::json;

use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{
    AT, Answer, DEVICE_A, DEVICE_B, Served, Who, general, get, post, send, serve, sign_up, store,
    token, turn_on,
};
use crate::state::AppState;

const NEWER: &str = "This instance needs a newer version of the app";

#[test]
fn only_required_proxy_addresses_can_match_network_exemptions() {
    use super::{PowSettings, exempt_network};
    use crate::server::client_ip::{Cidr, ClientIp, ProxyTrust};
    use crate::server::proxy_protocol::{Connection, ProxySource};
    use axum::extract::ConnectInfo;
    use axum::http::{Extensions, HeaderMap, HeaderValue};

    let mut settings = PowSettings::defaults(&crate::limits::Limits::default());
    settings.exempt_loopback = true;
    let key = ClientIp(ProxyTrust::ANY);
    let local = "127.0.0.1".parse().unwrap();
    let other = "192.0.2.15".parse().unwrap();
    let connection = |source| {
        let mut extensions = Extensions::new();
        extensions.insert(ConnectInfo(Connection {
            peer: (local, 443).into(),
            source,
        }));
        extensions
    };
    let mut headers = HeaderMap::new();
    let check = |settings: &PowSettings, source, headers: &HeaderMap| {
        exempt_network(settings, &key, &connection(source), headers)
    };
    assert!(check(&settings, None, &headers));
    assert!(!check(
        &settings,
        Some(ProxySource::Required(local)),
        &headers
    ));
    for name in [
        "x-forwarded-for",
        "forwarded",
        "x-real-ip",
        "cf-connecting-ip",
        "fastly-client-ip",
        "true-client-ip",
    ] {
        headers.insert(name, HeaderValue::from_static("127.0.0.1"));
        assert!(!check(&settings, None, &headers), "{name}");
        headers.clear();
    }
    settings
        .exempt_ranges
        .push(Cidr::parse("127.0.0.1").unwrap());
    headers.insert("x-forwarded-for", HeaderValue::from_static("127.0.0.1"));
    assert!(!check(
        &settings,
        Some(ProxySource::Optional(local)),
        &headers
    ));
    assert!(!check(
        &settings,
        Some(ProxySource::Optional(other)),
        &headers
    ));
    assert!(!check(
        &settings,
        Some(ProxySource::Required(other)),
        &headers
    ));
    assert!(check(
        &settings,
        Some(ProxySource::Required(local)),
        &headers
    ));
}

#[tokio::test]
async fn bulk_handlers_get_the_request_size_the_gate_charges_for() {
    use super::{BulkAsk, Class, Priced, classify};
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    let changes = json!({"scopes": vec![json!({"scope":"c:12"}); 21]}).to_string();
    for (method, path, range, body, expected, cost) in [
        (
            "GET",
            "/bulk/c:12/messages",
            "",
            "",
            BulkAsk::Page { messages: 2000 },
            20,
        ),
        (
            "GET",
            "/bulk/c:12/messages?after=9&limit=%31%30%31",
            "",
            "",
            BulkAsk::Page { messages: 101 },
            2,
        ),
        (
            "GET",
            "/bulk/c:12/messages?limit=10000",
            "",
            "",
            BulkAsk::Page { messages: 5000 },
            50,
        ),
        ("POST", "/bulk/media", "", "[]", BulkAsk::MediaBatch, 8),
        (
            "GET",
            "/bulk/media/3",
            "bytes=0-1048576",
            "",
            BulkAsk::MediaRange { bytes: 1048577 },
            2,
        ),
        (
            "GET",
            "/bulk/media/3",
            "bytes=0-1,3-4",
            "",
            BulkAsk::MediaRange { bytes: 8 << 20 },
            8,
        ),
        (
            "GET",
            "/bulk/c:12/changes",
            "",
            "",
            BulkAsk::Changes { scopes: 1 },
            1,
        ),
        (
            "POST",
            "/bulk/changes",
            "",
            changes.as_str(),
            BulkAsk::Changes { scopes: 21 },
            2,
        ),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("range", range)
            .body(Body::from(body.to_string()))
            .unwrap();
        let Class::Bulk(route) = classify(req.method(), req.uri().path()) else {
            panic!("unclassified bulk request: {method} {path}");
        };
        let (req, priced) = Priced::read(route, req).await.unwrap();
        assert_eq!(priced.ask(), expected);
        assert_eq!(priced.ask().cost(), cost);
        assert_eq!(req.extensions().get::<Priced<BulkAsk>>(), Some(&priced));
        assert_eq!(to_bytes(req.into_body(), 65536).await.unwrap(), body);
    }
}

#[tokio::test]
async fn bulk_changes_rejects_invalid_or_oversized_lists_before_pricing() {
    use super::{Body, BulkRoute, Priced, Request};
    for (body, status) in [("{}".to_owned(), 400), (" ".repeat(65537), 413)] {
        let refusal = Priced::read(BulkRoute::Changes, Request::new(Body::from(body)))
            .await
            .unwrap_err();
        assert_eq!(refusal.status(), status);
    }
}

async fn started(tag: &str) -> (AppState, std::path::PathBuf, Served) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    turn_on(&state).await;
    let served = serve(&state).await;
    (state, path, served)
}

/// The gate's refusal: the one answer of every request without an accepted token.
fn needs(answer: &Answer, kind: &str) {
    assert_eq!(answer.status, 429, "{}", answer.body);
    assert_eq!(
        answer.body,
        json!({"error": NEWER, "reason": {"kind": "trust_required", "control": kind, "retry_after": 300}})
    );
    assert_eq!(answer.header("retry-after"), Some("300"));
    assert_eq!(answer.header("x-trust-required"), Some(kind));
    assert_eq!(answer.header("x-trust-remaining"), None);
}

fn paid(answer: &Answer) -> u64 {
    assert_ne!(answer.status, 429, "{}", answer.body);
    answer
        .header("x-trust-remaining")
        .unwrap_or_else(|| panic!("no token paid: {} {}", answer.status, answer.body))
        .parse()
        .expect("units")
}

fn untouched(answer: &Answer) {
    assert_ne!(answer.status, 429, "{}", answer.body);
    for header in ["x-trust-remaining", "x-trust-renew", "x-trust-required"] {
        assert_eq!(answer.header(header), None, "{header}");
    }
}

/// An account older than a week and its session.
async fn member(state: &AppState, served: &Served, from: &'static str, name: &str) -> Who {
    let session = sign_up(served, from, name).await;
    sqlx::query("UPDATE users SET created_at = $1 WHERE username = $2")
        .bind(AT - 8 * 86_400)
        .bind(name)
        .execute(&state.db)
        .await
        .expect("an account older than a week");
    Who::account(from, &session)
}

#[tokio::test]
async fn nothing_is_asked_while_proof_of_work_is_off() {
    let (state, path) = temp_state("pow_gate_off").await;
    let served = serve(&state).await;
    let session = sign_up(&served, "192.0.2.1", "oak").await;
    let who = Who::account("192.0.2.1", &session);
    let me = get(&served, &who, "/me").await;
    assert_eq!(me.status, 200);
    untouched(&me);
    untouched(&get(&served, &who.with("t1.1.e30.AAAAAAAAAAAAAAAAAAAAAA"), "/me").await);
    done(state, path).await;
}

#[tokio::test]
async fn a_request_without_a_token_gets_the_one_refusal() {
    let (state, path, served) = started("pow_gate_refusal").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    needs(&get(&served, &guest, "/servers/lobby").await, "general");
    needs(&post(&served, &guest, "/read", json!({})).await, "general");
    needs(
        &post(
            &served,
            &guest,
            "/auth/login",
            json!({"username": "oak", "password": "x"}),
        )
        .await,
        "signin",
    );
    let unknown = Who::account("192.0.2.1", &"0".repeat(64));
    needs(&get(&served, &unknown, "/me").await, "general");
    let forged = Who::guest("192.0.2.1", DEVICE_A).with("t1.1.e30.AAAAAAAAAAAAAAAAAAAAAA");
    needs(&get(&served, &forged, "/me").await, "general");
    for open in ["/settings", "/instance", "/brand", "/auth/words/oak"] {
        let answer = get(&served, &guest, open).await;
        assert_eq!(answer.status, 200, "{open}: {}", answer.body);
        untouched(&answer);
    }
    done(state, path).await;
}

#[tokio::test]
async fn a_token_pays_each_class_its_cost() {
    let (state, path, served) = started("pow_gate_costs").await;
    let who = member(&state, &served, "192.0.2.1", "oak").await;
    let held = who.with(&general(&served, &who).await);
    assert_eq!(paid(&get(&served, &held, "/me").await), 29_999);
    assert_eq!(
        paid(&post(&served, &held, "/read", json!({})).await),
        29_997
    );
    assert_eq!(paid(&get(&served, &held, "/search?q=x").await), 29_992);
    assert_eq!(
        paid(&post(&served, &held, "/servers", json!({"name": "grove"})).await),
        29_972
    );
    assert_eq!(
        paid(&send(&served, &held, "PUT", "/me/avatar", Some(json!({}))).await),
        29_962
    );
    let media = get(&served, &held, "/media/1").await;
    untouched(&media);
    let ws = get(&served, &held, "/ws").await;
    untouched(&ws);
    assert_eq!(paid(&get(&served, &held, "/me").await), 29_961);
    done(state, path).await;
}

#[tokio::test]
async fn people_without_an_account_pay_for_reading_and_for_files() {
    let (state, path, served) = started("pow_gate_guest").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    needs(&get(&served, &guest, "/media/1").await, "general");
    let held = guest.with(&general(&served, &guest).await);
    assert_eq!(paid(&get(&served, &held, "/servers/lobby").await), 2999);
    assert_eq!(paid(&get(&served, &held, "/media/1").await), 2997);
    assert_eq!(
        paid(&get(&served, &held, "/messages/1/embeds/0/image").await),
        2995
    );
    assert_eq!(
        paid(
            &post(
                &served,
                &held,
                "/channels/1/guest-messages",
                json!({"content": "hi"})
            )
            .await
        ),
        2993,
        "a write costs people without an account what it costs an account"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_token_is_told_to_renew_past_four_fifths_of_its_budget_or_its_life() {
    let (state, path, served) = started("pow_gate_renew").await;
    store(&state, &[("pow_guest_budget", "10")]).await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let held = guest.with(&general(&served, &guest).await);
    for left in [9, 8, 7, 6, 5, 4, 3] {
        let answer = get(&served, &held, "/servers/lobby").await;
        assert_eq!(paid(&answer), left);
        assert_eq!(answer.header("x-trust-renew"), None, "{left} left");
    }
    let answer = get(&served, &held, "/servers/lobby").await;
    assert_eq!(
        (paid(&answer), answer.header("x-trust-renew")),
        (2, Some("1"))
    );
    assert_eq!(paid(&get(&served, &held, "/servers/lobby").await), 1);
    assert_eq!(paid(&get(&served, &held, "/servers/lobby").await), 0);
    needs(&get(&served, &held, "/servers/lobby").await, "general");

    let other = Who::guest("192.0.2.2", DEVICE_A);
    store(&state, &[("pow_guest_budget", "3000")]).await;
    let fresh = other.with(&general(&served, &other).await);
    state.clock.advance(2879);
    assert_eq!(
        get(&served, &fresh, "/servers/lobby")
            .await
            .header("x-trust-renew"),
        None
    );
    state.clock.advance(1);
    assert_eq!(
        get(&served, &fresh, "/servers/lobby")
            .await
            .header("x-trust-renew"),
        Some("1")
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_token_is_accepted_half_a_minute_past_its_end_and_no_longer() {
    let (state, path, served) = started("pow_gate_expiry").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let held = guest.with(&general(&served, &guest).await);
    state.clock.advance(3600 + 29);
    paid(&get(&served, &held, "/servers/lobby").await);
    state.clock.advance(1);
    needs(&get(&served, &held, "/servers/lobby").await, "general");
    done(state, path).await;
}

#[tokio::test]
async fn a_token_pays_only_for_the_caller_it_was_made_for() {
    let (state, path, served) = started("pow_gate_binding").await;
    let oak = member(&state, &served, "192.0.2.1", "oak").await;
    let elm = member(&state, &served, "192.0.2.1", "elm").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let oaks = general(&served, &oak).await;
    let guests = general(&served, &guest).await;
    paid(&get(&served, &oak.with(&oaks), "/me").await);
    let moved = Who {
        from: "198.51.100.9",
        ..oak.with(&oaks)
    };
    paid(&get(&served, &moved, "/me").await);
    needs(&get(&served, &elm.with(&oaks), "/me").await, "general");
    needs(
        &get(&served, &guest.with(&oaks), "/servers/lobby").await,
        "general",
    );
    needs(&get(&served, &oak.with(&guests), "/me").await, "general");
    paid(&get(&served, &guest.with(&guests), "/servers/lobby").await);
    for other in [
        Who::guest("192.0.2.2", DEVICE_A),
        Who::guest("192.0.2.1", DEVICE_B),
        Who::plain("192.0.2.1", "Browser"),
    ] {
        needs(
            &get(&served, &other.with(&guests), "/servers/lobby").await,
            "general",
        );
    }
    let mut tampered = guests.clone();
    let at = tampered.len() - 30;
    tampered.replace_range(
        at..at + 1,
        if &guests[at..at + 1] == "A" { "B" } else { "A" },
    );
    needs(
        &get(&served, &guest.with(&tampered), "/servers/lobby").await,
        "general",
    );
    let other_kid = guests.replacen("t1.1.", "t1.2.", 1);
    needs(
        &get(&served, &guest.with(&other_kid), "/servers/lobby").await,
        "general",
    );
    let as_challenge = guests.replacen("t1.", "c1.", 1);
    needs(
        &get(&served, &guest.with(&as_challenge), "/servers/lobby").await,
        "general",
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_sign_in_token_pays_for_sign_ins_of_its_username_and_a_general_one_never_does() {
    let (state, path, served) = started("pow_gate_signin").await;
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let login = |name: &str| json!({"username": name, "password": "wrong-password-712"});
    let for_alice = token(
        &served,
        &device,
        json!({"class": "signin", "username": "Alice"}),
    )
    .await;
    let held = device.with(&for_alice);
    assert_eq!(
        paid(&post(&served, &held, "/auth/login", login("alice")).await),
        9
    );
    state.clock.advance(4);
    assert_eq!(
        paid(&post(&served, &held, "/auth/login", login("ALICE")).await),
        8
    );
    state.clock.advance(4);
    needs(
        &post(&served, &held, "/auth/login", login("alice ")).await,
        "signin",
    );
    needs(
        &post(&served, &held, "/auth/login", login("bob")).await,
        "signin",
    );
    needs(
        &post(&served, &held, "/auth/login", json!({})).await,
        "signin",
    );
    needs(&get(&served, &held, "/servers/lobby").await, "general");
    let elsewhere = Who::guest("192.0.2.2", DEVICE_A).with(&for_alice);
    needs(
        &post(&served, &elsewhere, "/auth/login", login("alice")).await,
        "signin",
    );
    let other_device = Who::guest("192.0.2.1", DEVICE_B).with(&for_alice);
    needs(
        &post(&served, &other_device, "/auth/login", login("alice")).await,
        "signin",
    );

    let unnamed = device.with(&token(&served, &device, json!({"class": "signin"})).await);
    needs(
        &post(&served, &unnamed, "/auth/login", login("alice")).await,
        "signin",
    );
    assert_eq!(
        paid(
            &post(
                &served,
                &unnamed,
                "/servers/lobby/guest_access",
                json!({"password": "x"})
            )
            .await
        ),
        9,
        "a token that names nobody pays where the body names nobody"
    );

    let general_token = device.with(&general(&served, &device).await);
    needs(
        &post(&served, &general_token, "/auth/login", login("alice")).await,
        "signin",
    );
    done(state, path).await;
}

#[tokio::test]
async fn signing_up_spends_the_whole_sign_in_token() {
    let (state, path, served) = started("pow_gate_register").await;
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let held = device.with(
        &token(
            &served,
            &device,
            json!({"class": "signin", "username": "oak"}),
        )
        .await,
    );
    let body = json!({"username": "oak", "password": "A-local-proof-pass-712", "avatar_kind": "identicon"});
    let made = post(&served, &held, "/auth/register", body.clone()).await;
    assert_eq!((made.status, paid(&made)), (200, 0), "{}", made.body);
    needs(
        &post(&served, &held, "/auth/register", body.clone()).await,
        "signin",
    );
    needs(
        &post(
            &served,
            &held,
            "/auth/login",
            json!({"username": "oak", "password": "x"}),
        )
        .await,
        "signin",
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_sign_in_answer_carries_a_general_token_of_the_new_session() {
    let (state, path, served) = started("pow_gate_grant").await;
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let held = device.with(
        &token(
            &served,
            &device,
            json!({"class": "signin", "username": "oak"}),
        )
        .await,
    );
    let body = json!({"username": "oak", "password": "A-local-proof-pass-712", "avatar_kind": "identicon"});
    let made = post(&served, &held, "/auth/register", body).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let grant = &made.body["trust"];
    assert_eq!(
        (
            &grant["budget"],
            &grant["expires_at"],
            &grant["renew_at"],
            &grant["level"]
        ),
        (
            &json!(30_000),
            &json!(AT + 43_200),
            &json!(AT + 34_560),
            &json!(2048)
        )
    );
    let session = made.body["token"].as_str().expect("session");
    let account = Who::account("192.0.2.1", session).with(grant["token"].as_str().expect("token"));
    let me = get(&served, &account, "/me").await;
    assert_eq!((me.status, paid(&me)), (200, 29_999));
    needs(
        &get(
            &served,
            &device.with(grant["token"].as_str().expect("token")),
            "/servers/lobby",
        )
        .await,
        "general",
    );

    let again = device.with(
        &token(
            &served,
            &device,
            json!({"class": "signin", "username": "oak"}),
        )
        .await,
    );
    let signed = post(
        &served,
        &again,
        "/auth/login",
        json!({"username": "oak", "password": "A-local-proof-pass-712"}),
    )
    .await;
    assert_eq!(signed.status, 200, "{}", signed.body);
    let second = Who::account("192.0.2.1", signed.body["token"].as_str().expect("session"))
        .with(signed.body["trust"]["token"].as_str().expect("token"));
    assert_eq!(paid(&get(&served, &second, "/me").await), 29_999);
    needs(
        &get(
            &served,
            &account.with(signed.body["trust"]["token"].as_str().expect("token")),
            "/me",
        )
        .await,
        "general",
    );

    state.clock.advance(4);
    store(&state, &[("pow_signin", "0")]).await;
    let plain = post(
        &served,
        &device,
        "/auth/login",
        json!({"username": "oak", "password": "A-local-proof-pass-712"}),
    )
    .await;
    assert_eq!(plain.status, 200);
    assert_eq!(
        plain.body.get("trust"),
        None,
        "no sign-in token paid, so none is handed out"
    );
    done(state, path).await;
}

#[tokio::test]
async fn who_solves_follows_the_settings() {
    let (state, path, served) = started("pow_gate_who").await;
    let account = member(&state, &served, "192.0.2.1", "oak").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let login = json!({"username": "oak", "password": "x"});
    for (who, signin, guest_pays, account_pays, signin_pays) in [
        ("both", "1", true, true, true),
        ("guests", "1", true, false, true),
        ("accounts", "0", false, true, false),
        ("none", "1", false, false, true),
        ("none", "0", false, false, false),
    ] {
        store(&state, &[("pow_who", who), ("pow_signin", signin)]).await;
        let read = get(&served, &guest, "/servers/lobby").await;
        assert_eq!(read.status == 429, guest_pays, "{who}: a guest read");
        let me = get(&served, &account, "/me").await;
        assert_eq!(me.status == 429, account_pays, "{who}: an account read");
        let attempt = post(&served, &guest, "/auth/login", login.clone()).await;
        assert_eq!(
            attempt.header("x-trust-required").is_some(),
            signin_pays,
            "{who}, sign-in check {signin}"
        );
        if !account_pays {
            untouched(&me);
        }
    }
    store(
        &state,
        &[
            ("pow_who", "both"),
            (
                "pow_classes",
                r#"{"read":{"accounts":false},"search":{"cost":9}}"#,
            ),
        ],
    )
    .await;
    untouched(&get(&served, &account, "/me").await);
    let held = account.with(&general(&served, &account).await);
    assert_eq!(paid(&get(&served, &held, "/search?q=x").await), 29_991);
    done(state, path).await;
}

#[tokio::test]
async fn trusted_networks_this_computer_and_exempt_accounts_need_no_token() {
    let (state, path, served) = started("pow_gate_exempt").await;
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    store(
        &state,
        &[("pow_exempt_ranges", "192.0.2.0/24,2001:db8::/32")],
    )
    .await;
    untouched(&get(&served, &guest, "/servers/lobby").await);
    untouched(
        &get(
            &served,
            &Who::guest("2001:db8:1::7", DEVICE_A),
            "/servers/lobby",
        )
        .await,
    );
    needs(
        &get(
            &served,
            &Who::guest("198.51.100.1", DEVICE_A),
            "/servers/lobby",
        )
        .await,
        "general",
    );
    store(&state, &[("pow_exempt_ranges", "127.0.0.0/8")]).await;
    needs(&get(&served, &guest, "/servers/lobby").await, "general");
    untouched(&get(&served, &Who::guest("", DEVICE_A), "/servers/lobby").await);
    store(&state, &[("pow_exempt_ranges", "")]).await;
    needs(
        &get(&served, &Who::guest("", DEVICE_A), "/servers/lobby").await,
        "general",
    );

    let young = Who::account("192.0.2.1", &sign_up(&served, "192.0.2.1", "sapling").await);
    let old = member(&state, &served, "192.0.2.1", "oak").await;
    store(&state, &[("pow_exempt_account_days", "7")]).await;
    untouched(&get(&served, &old, "/me").await);
    needs(&get(&served, &young, "/me").await, "general");
    store(
        &state,
        &[("pow_exempt_account_days", "0"), ("pow_exempt_sso", "1")],
    )
    .await;
    needs(&get(&served, &old, "/me").await, "general");
    sqlx::query("INSERT INTO sso_links(issuer, subject, provider, username, linked_at, last_login_at) VALUES('https://id.example', 's1', 'authentik', 'oak', 1, 1)")
        .execute(&state.db)
        .await
        .expect("a provider link");
    untouched(&get(&served, &old, "/me").await);
    needs(&get(&served, &young, "/me").await, "general");
    done(state, path).await;
}

#[tokio::test]
async fn this_computer_is_exempt_only_without_a_forwarded_header() {
    let (state, path) = temp_state("pow_gate_loopback").await;
    let limits = std::sync::Arc::new(crate::limits::Limits {
        pow_exempt_loopback: true,
        ..crate::limits::Limits::default()
    });
    let state = state
        .with_limits(limits)
        .with_clock(crate::clock::Clock::fixed(AT));
    turn_on(&state).await;
    let served = serve(&state).await;
    untouched(&get(&served, &Who::guest("", DEVICE_A), "/servers/lobby").await);
    needs(
        &get(
            &served,
            &Who::guest("192.0.2.1", DEVICE_A),
            "/servers/lobby",
        )
        .await,
        "general",
    );
    needs(
        &get(
            &served,
            &Who::guest("127.0.0.1", DEVICE_A),
            "/servers/lobby",
        )
        .await,
        "general",
    );
    done(state, path).await;
}

#[tokio::test]
async fn identity_headers_of_a_proxy_change_nothing() {
    let (state, path, served) = started("pow_gate_headers").await;
    let client = reqwest::Client::new();
    let ask = |token: Option<String>| {
        let mut req = client
            .get(format!("http://{}/me", served.addr))
            .header("x-forwarded-for", "192.0.2.1")
            .header("x-trust-client", DEVICE_A)
            .header("remote-user", "root")
            .header("remote-groups", "admins")
            .header("x-forwarded-user", "root")
            .header("x-authentik-username", "root")
            .header("x-pomerium-jwt-assertion", "eyJhbGciOiJub25lIn0.e30.")
            .header("cf-access-authenticated-user-email", "root@example.com");
        if let Some(token) = token {
            req = req.header("x-trust-token", token);
        }
        req.send()
    };
    let refused = ask(None).await.expect("answered");
    assert_eq!(refused.status().as_u16(), 429);
    let guest = Who::guest("192.0.2.1", DEVICE_A);
    let held = general(&served, &guest).await;
    let answer = ask(Some(held)).await.expect("answered");
    assert_eq!(answer.status().as_u16(), 401, "a guest stays a guest");
    assert_eq!(
        answer
            .headers()
            .get("x-trust-remaining")
            .map(|v| v.as_bytes()),
        Some(&b"2999"[..])
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_gate_never_signs_anyone_out_and_a_failed_session_lookup_stays_a_503() {
    let (state, path, served) = started("pow_gate_statuses").await;
    let account = member(&state, &served, "192.0.2.1", "oak").await;
    let ended = Who::account("192.0.2.1", &"f".repeat(64));
    for answer in [
        get(&served, &ended, "/me").await,
        post(&served, &ended, "/read", json!({})).await,
        get(&served, &Who::guest("192.0.2.1", DEVICE_A), "/me").await,
    ] {
        assert_eq!(answer.status, 429, "never 401 or 403 from the gate");
    }
    let held = account.with(&general(&served, &account).await);
    assert_eq!(get(&served, &held, "/me").await.status, 200);
    crate::db::close(&state.db).await;
    let down = get(&served, &held, "/me").await;
    assert_eq!(
        (down.status, down.error()),
        (503, crate::api::AUTH_UNAVAILABLE),
        "{}",
        down.body
    );
    assert_eq!(down.header("x-trust-required"), None);
    drop(path);
}

#[tokio::test]
async fn the_session_is_read_once_for_the_gate_and_the_handler() {
    let (state, path, served) = started("pow_gate_once").await;
    let account = member(&state, &served, "192.0.2.1", "oak").await;
    let held = account.with(&general(&served, &account).await);
    let before = crate::api::test_util::session_lookups(&state);
    assert_eq!(get(&served, &held, "/me").await.status, 200);
    assert_eq!(crate::api::test_util::session_lookups(&state) - before, 1);
    store(&state, &[("pow", "0")]).await;
    let before = crate::api::test_util::session_lookups(&state);
    assert_eq!(get(&served, &held, "/me").await.status, 200);
    assert_eq!(crate::api::test_util::session_lookups(&state) - before, 1);
    done(state, path).await;
}

#[tokio::test]
async fn a_sign_in_body_over_sixteen_kib_is_refused_before_it_is_read() {
    let (state, path, served) = started("pow_gate_body").await;
    let device = Who::guest("192.0.2.1", DEVICE_A);
    let held = device.with(
        &token(
            &served,
            &device,
            json!({"class": "signin", "username": "oak"}),
        )
        .await,
    );
    let big = json!({"username": "oak", "password": "x".repeat(17_000)});
    let answer = post(&served, &held, "/auth/login", big).await;
    assert_eq!(answer.status, 413, "{}", answer.body);
    let fits = json!({"username": "oak", "password": "x".repeat(15_000)});
    assert_ne!(post(&served, &held, "/auth/login", fits).await.status, 413);
    done(state, path).await;
}

#[tokio::test]
async fn a_handler_can_ask_for_a_level() {
    use axum::http::Extensions;

    use super::{TrustInfo, require_level};
    let with = |info: Option<TrustInfo>| {
        let mut extensions = Extensions::new();
        if let Some(info) = info {
            extensions.insert(info);
        }
        require_level(&extensions, 4096).map(|level| level.get())
    };
    assert_eq!(
        with(Some(TrustInfo::General { lvl: 4096 })).ok(),
        Some(4096)
    );
    assert_eq!(
        with(Some(TrustInfo::General { lvl: 9000 })).ok(),
        Some(9000)
    );
    assert_eq!(with(Some(TrustInfo::Exempt)).ok(), Some(4096));
    let low = with(Some(TrustInfo::General { lvl: 4095 })).expect_err("too low");
    assert_eq!(low.status().as_u16(), 429);
    let res = axum::response::IntoResponse::into_response(low);
    assert_eq!(
        res.headers().get("x-trust-required").map(|v| v.as_bytes()),
        Some(&b"general; level=4096"[..])
    );
    for none in [
        None,
        Some(TrustInfo::NotNeeded),
        Some(TrustInfo::Signin { lvl: 9000 }),
    ] {
        let plain = with(none).expect_err("no general token");
        assert_eq!(
            (plain.status().as_u16(), plain.error()),
            (400, "This needs a newer version of the app")
        );
    }
}
