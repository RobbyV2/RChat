use super::*;
use crate::{
    api::test_util::{
        each_db,
        identity::{call, enable_codes, ok_body},
    },
    clock::Clock,
    config::AppConfig,
    server::route_builder::register_routes,
    sso::{Sso, config::SsoConfig, fake_idp::FakeIdp, jwt::Alg},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{self, HeaderMap},
};
use rchat_identity::pkce::challenge_of;
use serde_json::{Value, json};
use std::{collections::HashMap, net::SocketAddr, sync::Arc};
use tower_service::Service;

const PEER: &str = "203.0.113.51:8080";
const SECRET: &str = "fixture-proxy-header";
const VERIFIER: &str = "test-verifier-for-the-local-browser-that-began-the-request";
const EXCHANGE: &str = "/auth/forward/exchange";

fn config(preset: &str, overrides: &[(&str, &str)]) -> anyhow::Result<SsoConfig> {
    let mut env: HashMap<String, String> = [
        ("FORWARD_AUTH", "on"),
        ("FORWARD_AUTH_PEERS", "203.0.113.51, 2001:db8::/48"),
        ("FORWARD_AUTH_SECRET", SECRET),
        ("FORWARD_AUTH_PRESET", preset),
        ("SSO_GROUP_MAP", r#"{"team":[], "staff":[]}"#),
    ]
    .into_iter()
    .chain(overrides.iter().copied())
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    if preset == "pomerium" {
        env.remove("FORWARD_AUTH_SECRET");
    }
    SsoConfig::from_env(&env, None)
}

#[test]
fn admission_requires_explicit_peers_and_dedicated_identity_headers() {
    assert!(config("custom", &[]).is_err());
    assert!(config("pomerium", &[]).is_err());
    for pair in [
        ("FORWARD_AUTH_PEERS", ""),
        ("FORWARD_AUTH_PEERS", "::/0"),
        ("FORWARD_AUTH_PEERS", "127.0.0.1,0.0.0.0/0"),
        ("FORWARD_AUTH_PEERS", "invalid"),
        ("FORWARD_AUTH_SECRET", "  "),
        ("TRUST_PROXY", "true"),
        ("FORWARD_AUTH_SECRET_HEADER", "remote-user"),
        ("FORWARD_AUTH_NAME", "bad/name"),
        ("FORWARD_AUTH_SUBJECT_HEADER", "cookie"),
        ("FORWARD_AUTH_USER_HEADER", "X_Invalid"),
        ("FORWARD_AUTH_LOGOUT_URL", "http://public.example/logout"),
        (
            "FORWARD_AUTH_LOGOUT_URL",
            "https://user@public.example/logout",
        ),
    ] {
        assert!(config("authelia", &[pair]).is_err(), "{}", pair.0);
    }
    let off = config("custom", &[("FORWARD_AUTH", "off")]).unwrap();
    assert!(off.forward.is_none());
}

#[tokio::test]
async fn headers_are_read_only_on_the_authenticated_connection() {
    let peer = PEER.parse::<SocketAddr>().unwrap().ip();
    for (preset, subject, user, group, names) in [
        (
            "authelia",
            "remote-user",
            "remote-user",
            "remote-groups",
            "team, staff",
        ),
        (
            "oauth2-proxy",
            "x-auth-request-user",
            "x-auth-request-preferred-username",
            "x-auth-request-groups",
            "staff,team",
        ),
        (
            "authentik",
            "x-authentik-uid",
            "x-authentik-username",
            "x-authentik-groups",
            "team|staff",
        ),
        ("custom", "x-id", "x-login", "x-teams", "team;staff"),
    ] {
        let custom = [
            ("FORWARD_AUTH_SUBJECT_HEADER", subject),
            ("FORWARD_AUTH_USER_HEADER", user),
            ("FORWARD_AUTH_GROUPS_HEADER", group),
            ("FORWARD_AUTH_GROUPS_SEPARATOR", ";"),
        ];
        let cfg = config(preset, if preset == "custom" { &custom } else { &[] }).unwrap();
        let sso = Sso::new(cfg).unwrap();
        let proxy = sso.config.forward.as_ref().unwrap();
        let mut h = HeaderMap::new();
        h.insert(subject, "birch".parse().unwrap());
        h.insert(group, names.parse().unwrap());
        h.insert("remote-email", "private@example.test".parse().unwrap());
        h.insert("x-forwarded-for", "203.0.113.51".parse().unwrap());
        assert!(
            proxy
                .identity(&sso, &Default::default(), peer, &h, 0)
                .await
                .is_none()
        );
        h.insert("x-rchat-proxy-secret", "wrong".parse().unwrap());
        assert!(
            proxy
                .identity(&sso, &Default::default(), peer, &h, 0)
                .await
                .is_none()
        );
        h.insert("x-rchat-proxy-secret", SECRET.parse().unwrap());
        if preset == "oauth2-proxy" {
            assert_eq!(
                proxy
                    .identity(&sso, &Default::default(), peer, &h, 0)
                    .await
                    .unwrap()
                    .0
                    .username_claim
                    .as_deref(),
                Some("birch")
            );
        }
        h.insert(user, "maple".parse().unwrap());
        assert!(
            proxy
                .identity(
                    &sso,
                    &Default::default(),
                    "192.0.2.1".parse().unwrap(),
                    &h,
                    0
                )
                .await
                .is_none()
        );
        let (mut id, amr) = proxy
            .identity(&sso, &Default::default(), peer, &h, 0)
            .await
            .unwrap();
        assert_eq!(id.issuer, "forward:proxy");
        assert_eq!(id.username_claim.as_deref(), Some("maple"));
        id.groups.sort();
        assert_eq!(id.groups, ["staff", "team"]);
        assert!(amr.is_empty());
        h.insert(user, "   ".parse().unwrap());
        assert!(
            proxy
                .identity(&sso, &Default::default(), peer, &h, 0)
                .await
                .is_none()
        );
        h.insert(user, "maple".parse().unwrap());
        h.append(subject, "other".parse().unwrap());
        assert!(
            proxy
                .identity(&sso, &Default::default(), peer, &h, 0)
                .await
                .is_none()
        );
        h.insert(subject, "".parse().unwrap());
        assert!(
            proxy
                .identity(&sso, &Default::default(), peer, &h, 0)
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn pomerium_assertions_carry_only_signed_claims_and_refresh_rotated_keys_once() {
    let peer = PEER.parse::<SocketAddr>().unwrap().ip();
    let now = crate::db::now();
    for alg in [Alg::Es256, Alg::Rs256] {
        let idp = FakeIdp::start(alg).await;
        let cfg = config(
            "pomerium",
            &[
                ("FORWARD_AUTH_JWKS_URL", &format!("{}/jwks", idp.issuer)),
                ("FORWARD_AUTH_ISSUER", &idp.issuer),
                ("FORWARD_AUTH_AUDIENCE", &idp.client_id),
                ("FORWARD_AUTH_TWO_FACTOR", "amr"),
            ],
        )
        .unwrap();
        let sso = Sso::new(cfg).unwrap();
        let proxy = sso.config.forward.as_ref().unwrap();
        let claims = json!({"sub":"account","user":"leaf","groups":["team","unmapped"],"amr":["mfa","unknown"],"iss":idp.issuer,"aud":[idp.client_id],"exp":now+60});
        let mut h = HeaderMap::new();
        h.insert("remote-user", "unrelated".parse().unwrap());
        let assertion = "x-pomerium-jwt-assertion";
        h.insert(assertion, idp.sign(claims.clone()).parse().unwrap());
        let (id, amr) = proxy
            .identity(&sso, &Default::default(), peer, &h, now)
            .await
            .unwrap();
        assert_eq!(id.username_claim.as_deref(), Some("leaf"));
        assert_eq!(id.groups, ["team"]);
        assert_eq!(amr, ["mfa"]);
        for (claim, value) in [
            ("iss", json!("other")),
            ("aud", json!("other")),
            ("exp", json!(now - 61)),
            ("iat", json!(now + 61)),
            ("sub", json!(" ")),
        ] {
            let mut bad = claims.clone();
            bad[claim] = value;
            h.insert(assertion, idp.sign(bad).parse().unwrap());
            assert!(
                proxy
                    .identity(&sso, &Default::default(), peer, &h, now)
                    .await
                    .is_none()
            );
        }
        assert_eq!(idp.jwks_fetches(), 1);
        for expected in [true, false] {
            idp.rotate_key();
            h.insert(assertion, idp.sign(claims.clone()).parse().unwrap());
            assert_eq!(
                proxy
                    .identity(&sso, &Default::default(), peer, &h, now)
                    .await
                    .is_some(),
                expected
            );
            assert_eq!(idp.jwks_fetches(), 2);
        }
    }
}

fn site(state: &AppState, overrides: &[(&str, &str)]) -> Router {
    let sso = Sso::new(config("authentik", overrides).unwrap()).unwrap();
    register_routes(
        None,
        None,
        &AppConfig::without_frontend(),
        state.clone().with_sso(Arc::new(sso)),
    )
}

async fn page(app: &Router, subject: &str, query: &str) -> Response {
    let req = http::Request::get(format!("/forward-auth?{query}"))
        .extension(ConnectInfo(PEER.parse::<SocketAddr>().unwrap()))
        .header("x-rchat-proxy-secret", SECRET)
        .header("x-authentik-uid", subject)
        .header("x-authentik-username", "leaf")
        .header("x-authentik-groups", "staff|private")
        .body(Body::empty())
        .unwrap();
    app.clone().call(req).await.unwrap()
}

async fn code(app: &Router, subject: &str, to: &str) -> String {
    let res = page(
        app,
        subject,
        &format!("challenge={}&to={to}", challenge_of(VERIFIER)),
    )
    .await;
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(res.headers()[header::REFERRER_POLICY], "no-referrer");
    let code = res.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .strip_prefix("/login/?forward_code=")
        .unwrap();
    assert_eq!(code.len(), 43);
    code.into()
}

fn exchange(code: &str) -> Value {
    json!({"code":code,"verifier":VERIFIER})
}

const AUTO: &[(&str, &str)] = &[
    ("FORWARD_AUTH_AUTO_CREATE", "on"),
    ("FORWARD_AUTH_FIRST_SUBJECT", "first"),
    ("FORWARD_AUTH_LOGOUT_URL", "https://login.example/logout"),
];

#[tokio::test]
async fn registration_codes_allow_linked_sign_in_without_creating_proxy_accounts() {
    for (state, db) in each_db("forward_registration").await {
        let app = site(&state, AUTO);
        let query = format!("challenge={}", challenge_of(VERIFIER));
        let pending = code(&app, "first", "/").await;
        crate::api::test_util::site_sets(&state, json!({"registration":"codes"})).await;
        assert_eq!(page(&app, "first", &query).await.status(), 404);
        assert_eq!(
            call(&app, "POST", EXCHANGE, "", exchange(&pending)).await.0,
            403
        );
        assert!(
            crate::db::get_user(&state.db, "leaf")
                .await
                .unwrap()
                .is_none()
        );

        crate::api::test_util::site_sets(&state, json!({"registration":"sso"})).await;
        let initial = code(&app, "first", "/").await;
        let _ = ok_body(&app, "POST", EXCHANGE, "", exchange(&initial)).await;
        assert!(
            !crate::db::get_user(&state.db, "leaf")
                .await
                .unwrap()
                .unwrap()
                .is_site_admin
        );
        crate::api::test_util::site_sets(&state, json!({"registration":"codes"})).await;
        let linked = code(&app, "first", "/").await;
        let session = ok_body(&app, "POST", EXCHANGE, "", exchange(&linked)).await;
        assert_eq!(session["user"]["username"], "leaf");
        assert_eq!(page(&app, "other", &query).await.status(), 404);
        drop(app);
        db.done(state).await;
    }
}

#[tokio::test]
async fn first_account_requires_a_designated_subject_and_a_single_use_verifier() {
    for (state, db) in each_db("forward_first").await {
        let state = state.with_clock(Clock::fixed(crate::db::now()));
        let query = format!("challenge={}", challenge_of(VERIFIER));
        for overrides in [
            &[][..],
            &[("FORWARD_AUTH_AUTO_CREATE", "on")][..],
            &[("FORWARD_AUTH_FIRST_SUBJECT", "first")][..],
        ] {
            let res = page(&site(&state, overrides), "first", &query).await;
            assert_eq!(res.status(), 404);
            assert_eq!(
                &to_bytes(res.into_body(), 512).await.unwrap()[..],
                b"Not found"
            );
        }
        let app = site(&state, AUTO);
        assert_eq!(page(&app, "other", &query).await.status(), 404);
        assert_eq!(page(&app, "first", "").await.status(), 400);
        let expired = code(&app, "first", "/").await;
        state.clock.advance(60);
        let wrong = code(&app, "first", "/").await;
        for data in [
            exchange(&expired),
            json!({"code":wrong,"verifier":crate::api::auth::new_token()}),
            exchange(&wrong),
        ] {
            let (status, body) = call(&app, "POST", EXCHANGE, "", data).await;
            assert_eq!(status, 400);
            assert_eq!(body["error"], "Invalid or expired code");
        }
        let c = code(&app, "first", "//elsewhere.example").await;
        assert_eq!(
            call(&app, "POST", "/auth/oidc/exchange", "", exchange(&c))
                .await
                .0,
            400
        );
        assert!(
            crate::db::get_user(&state.db, "leaf")
                .await
                .unwrap()
                .is_none()
        );
        let session = ok_body(&app, "POST", EXCHANGE, "", exchange(&c)).await;
        assert_eq!(session["to"], "/");
        assert_eq!(session["user"]["username"], "leaf");
        assert_eq!(session["end_session"], true);
        assert_eq!(call(&app, "POST", EXCHANGE, "", exchange(&c)).await.0, 400);
        let groups = crate::sso::groups::effective_groups(&state.db, "leaf")
            .await
            .unwrap();
        assert_eq!(groups.into_iter().collect::<Vec<_>>(), ["staff"]);
        let actions:Vec<String>=sqlx::query_scalar("SELECT action FROM instance_audit WHERE actor='leaf' AND action LIKE 'forward_auth_%' ORDER BY id").fetch_all(&state.db).await.unwrap();
        assert_eq!(
            actions,
            [
                "forward_auth_create",
                "forward_auth_link",
                "forward_auth_signin"
            ]
        );
        let token = session["token"].as_str().unwrap();
        let network = ok_body(&app, "GET", "/admin/network", token, Value::Null).await;
        assert_eq!(
            network["forward_auth"],
            json!({"enabled":true,"preset":"authentik"})
        );
        let info = ok_body(&app, "GET", "/instance", "", Value::Null).await;
        assert_eq!(info["trust"]["forward_auth"], true);
        assert_eq!(info["trust"]["forward_name"], "proxy");
        let logout = ok_body(&app, "POST", "/auth/logout", token, Value::Null).await;
        assert_eq!(logout["end_session_url"], "https://login.example/logout");
        drop(app);
        db.done(state).await;
    }
}

#[tokio::test]
async fn name_collision_does_not_link_and_local_second_factor_applies() {
    for (state, db) in each_db("forward_collision").await {
        let app = site(&state, AUTO);
        let original = code(&app, "first", "/").await;
        let session = ok_body(&app, "POST", EXCHANGE, "", exchange(&original)).await;
        let token = session["token"].as_str().unwrap();
        let c = code(&app, "other", "/chat/").await;
        let choice = ok_body(&app, "POST", EXCHANGE, "", exchange(&c)).await;
        assert_eq!(choice["kind"], "pick_username");
        assert!(choice.get("token").is_none());
        let mut picked = exchange(&c);
        picked["username"] = json!("leaf");
        assert_eq!(
            call(&app, "POST", EXCHANGE, "", picked.clone()).await.0,
            400
        );
        picked["username"] = json!("maple");
        let other = ok_body(&app, "POST", EXCHANGE, "", picked).await;
        assert_eq!(other["user"]["username"], "maple");
        assert_eq!(other["to"], "/chat/");
        let req = http::Request::get("/api/v1/me")
            .extension(ConnectInfo(PEER.parse::<SocketAddr>().unwrap()))
            .header("authorization", format!("Bearer {token}"))
            .header("x-rchat-proxy-secret", SECRET)
            .header("x-authentik-uid", "other")
            .header("x-authentik-username", "maple")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().call(req).await.unwrap();
        let me: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(me["username"], "leaf");
        let (_, recovery) = enable_codes(&state, "leaf", token.to_owned()).await;
        let closed = site(&state, &[]);
        let login = code(&closed, "first", "/").await;
        let (status, body) = call(&closed, "POST", EXCHANGE, "", exchange(&login)).await;
        assert_eq!(status, 401);
        assert_eq!(body["second_factor"]["username"], "leaf");
        assert!(body.get("token").is_none());
        let finish = json!({"username":"leaf","pending":body["second_factor"]["pending"],"recovery_code":recovery[0]});
        let final_session = ok_body(&closed, "POST", "/auth/second_factor", "", finish).await;
        assert_eq!(final_session["user"]["username"], "leaf");
        drop((app, closed));
        db.done(state).await;
    }
}
