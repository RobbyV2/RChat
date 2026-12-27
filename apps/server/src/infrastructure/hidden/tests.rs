use super::*;

const TOR: &str = "http://bqgaydambqgaydambqgaydambqgaydambqgaydambqgaydambqgctzyd.onion";
const LOCAL: &str = "127.0.0.1:9050";

#[test]
fn mirrors_are_opt_in_with_fixed_independent_local_transports() {
    let i2p = format!("http://{}.b32.i2p", "a".repeat(52));
    assert!(
        Config::parse(None, None, None, None)
            .unwrap()
            .mirrors
            .is_empty()
    );
    assert_eq!(
        Config::parse(Some(TOR), Some(LOCAL), Some(&i2p), Some("[::1]:4444"))
            .unwrap()
            .mirrors
            .len(),
        2
    );
    for invalid in [
        "",
        "localhost:9050",
        "127.0.0.2:9050",
        "127.0.0.1:0",
        "http://127.0.0.1:9050",
        "192.0.2.4:80",
    ] {
        assert!(Config::parse(Some(TOR), Some(invalid), None, None).is_err());
    }
    assert!(Config::parse(Some(TOR), None, None, None).is_err());
    assert!(Config::parse(Some(TOR), Some(LOCAL), Some(&i2p), Some(LOCAL)).is_err());
    assert!(Config::parse(Some(&i2p), Some(LOCAL), None, None).is_err());
    assert!(Config::parse(Some(&format!("{TOR}/")), Some(LOCAL), None, None).is_err());
    assert!(Config::parse(None, None, Some(TOR), Some(LOCAL)).is_err());
}

use crate::{
    api::{
        self,
        reauth::Session,
        test_util::{done, temp_state},
    },
    clock::Clock,
    db,
    infrastructure::domains,
    instance::Instance,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
    routing::{get, post},
};
use prost::Message;
use rchat_netcard::wire::{AddressCard, AddressCardBody};
use serde_json::{Value, json};
use std::io;
use tower::ServiceExt;

const PRIMARY: &str = "https://chat.example";
const VERIFY: &str = "/api/v1/admin/networks/hidden/verify";

async fn site() -> (AppState, std::path::PathBuf, Session, Router) {
    let (mut state, path) = temp_state("hidden_contact").await;
    state.clock = Clock::fixed(state.clock.unix());
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = domains::Domains::load(&state, Some("other.example"))
        .await
        .unwrap();
    state.cards = cards::Config::parse(true, 7, false, None)
        .unwrap()
        .with_client_cid(Some(&rchat_netcard::raw_cid(b"client")))
        .unwrap();
    let i2p = format!("http://{}.b32.i2p", "a".repeat(52));
    state.hidden = Config::parse(Some(TOR), Some(LOCAL), Some(&i2p), Some("[::1]:4444")).unwrap();
    db::NewUser::plain("owner").admin(true).add(&state.db).await;
    let session = Session {
        user: db::get_user(&state.db, "owner").await.unwrap().unwrap(),
        token: "ab".repeat(32),
        created_at: state.clock.unix(),
    };
    sqlx::query(
        "INSERT INTO tokens(token,username,created_at,last_used_at) VALUES($1,'owner',$2,$2)",
    )
    .bind(db::secret_key(&session.token))
    .bind(session.created_at)
    .execute(&state.db)
    .await
    .unwrap();
    let routes: Router = Router::new()
        .route(CARD_PATH, get(cards::address_card))
        .route("/api/v1/instance", get(api::instance::instance))
        .route(VERIFY, post(admin_verify_hidden))
        .route("/api/v1/admin/networks/hidden",get(admin_hidden_mirrors))
        .route("/api/v1/channels/1/messages.rss", get(|| async {
            ([(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8")],
             r#"<rss><channel><title>&lt;topic&gt;</title><link>https://other.example</link><item><description>&amp;lt;script&amp;gt;</description></item></channel></rss>"#)
        }))
        .fallback(|| async { "primary only" })
        .with_state(state.clone());
    let app = Router::new()
        .fallback_service(routes)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            domains::bind,
        ));
    (state, path, session, app)
}

fn get_local(host: &str, path: &str) -> Request<Body> {
    Request::get(path)
        .header(header::HOST, host)
        .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()))
        .body(Body::empty())
        .unwrap()
}

async fn bytes(app: &Router, host: &str, path: &str) -> Vec<u8> {
    let res = app.clone().oneshot(get_local(host, path)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{path}");
    assert!(!res.headers().contains_key(header::SET_COOKIE));
    assert!(!res.headers().contains_key(header::LOCATION));
    to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
}

async fn live(app: &Router) -> AddressCardBody {
    let data = bytes(app, "chat.example", CARD_PATH).await;
    let card = AddressCard::decode(data.as_slice()).unwrap();
    AddressCardBody::decode(card.body.as_slice()).unwrap()
}

async fn probe(app: &Router, mirror: &Mirror, nonce: String) -> io::Result<Vec<u8>> {
    let send = |host: &str, value: &str| {
        let mut req = get_local(host, CARD_PATH);
        req.headers_mut().insert(CHALLENGE, value.parse().unwrap());
        app.clone().oneshot(req)
    };
    for (host, value) in [
        ("chat.example", nonce.as_str()),
        (mirror.host.as_str(), "wrong"),
    ] {
        assert_eq!(
            send(host, value).await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST
        );
    }
    let res = send(&mirror.host, &nonce).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut answer = res.headers()[PROOF].as_bytes().to_vec();
    assert_eq!(answer.len(), 64);
    assert_ne!(answer, nonce.as_bytes());
    answer.extend_from_slice(
        &to_bytes(res.into_body(), rchat_netcard::CARD_MAX)
            .await
            .unwrap(),
    );
    assert_eq!(
        send(&mirror.host, &nonce).await.unwrap().status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    Ok(answer)
}

#[tokio::test]
async fn only_a_fresh_round_trip_adds_a_short_lived_route_to_the_live_card() {
    let (state, path, owner, app) = site().await;
    let mirror = &state.hidden.mirrors[0];
    let before = live(&app).await;
    let anchor = bytes(&app, "chat.example", "/.well-known/rchat-card?anchor=1").await;
    assert!(routes(&state).0.is_empty());
    assert_eq!(
        app.clone()
            .oneshot(get_local(&mirror.host, "/"))
            .await
            .unwrap()
            .status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    admin::verify(&state, &owner, mirror, |nonce| probe(&app, mirror, nonce))
        .await
        .unwrap();
    let active = live(&app).await;
    assert!(active.seq > before.seq);
    assert_eq!(active.routes.last(), Some(&mirror.route()));
    assert_eq!(active.expires, state.clock.unix() + LIFE);
    assert_eq!(
        anchor,
        bytes(&app, "chat.example", "/.well-known/rchat-card?anchor=1").await
    );
    let info: Value =
        serde_json::from_slice(&bytes(&app, &mirror.host, "/api/v1/instance").await).unwrap();
    assert_eq!(info["public_url"], TOR);
    assert_eq!(info["site"]["domain"], TOR);
    assert_eq!(info["site"]["primary"], PRIMARY);
    assert_eq!(info["api_url"], format!("{TOR}/api"));
    assert_eq!(info["auth"]["password_login"], false);
    assert!(info.get("oauth").is_none() && info.get("ice").is_none());
    let page = String::from_utf8(bytes(&app, &mirror.host, "/?channel=1").await).unwrap();
    assert!(page.contains("&lt;script&gt;") && page.contains("&lt;topic&gt;"));
    assert!(!page.contains("<script>") && !page.contains("https://other.example"));
    for path in [
        "/ap",
        "/ap/users/owner",
        "/.well-known/webfinger?resource=acct:x@y",
        "/auth",
        "/api/v1/me",
        "/api/v1/ws",
        "/oauth",
        "/?channel=1&token=x",
        "/?channel=-1",
        "/api/v1/admin/networks/hidden",
        "/.well-known/rchat-card?next=foo",
    ] {
        assert_eq!(
            app.clone()
                .oneshot(get_local(&mirror.host, path))
                .await
                .unwrap()
                .status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{path}"
        );
    }
    for (name, value) in [
        ("cookie", "rchat_media=secret"),
        ("authorization", "Bearer secret"),
        ("forwarded", "host=chat.example"),
        ("x-forwarded-host", "chat.example"),
        ("origin", PRIMARY),
        ("host", "chat.example"),
        ("x-guest-grant", "secret"),
    ] {
        let mut req = get_local(&mirror.host, "/");
        req.headers_mut().append(name, value.parse().unwrap());
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{name}"
        );
    }
    let mut outer = get_local(&mirror.host, "/");
    outer
        .extensions_mut()
        .insert(ConnectInfo("192.0.2.1:1234".parse::<SocketAddr>().unwrap()));
    assert_eq!(
        app.clone().oneshot(outer).await.unwrap().status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    state.clock.advance(LIFE);
    assert!(routes(&state).0.is_empty());
    assert_eq!(live(&app).await.routes, before.routes);
    assert_eq!(
        app.clone()
            .oneshot(get_local(&mirror.host, "/"))
            .await
            .unwrap()
            .status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    done(state, path).await;
}

#[tokio::test]
async fn tampered_proof_card_or_revoked_session_never_enables_a_mirror() {
    let (state, path, owner, app) = site().await;
    let mirror = &state.hidden.mirrors[0];
    for at in [0, 64] {
        let result = admin::verify(&state, &owner, mirror, |nonce| async {
            let mut reply = probe(&app, mirror, nonce).await?;
            reply[at] ^= 1;
            Ok(reply)
        })
        .await;
        assert!(result.is_err());
        assert!(routes(&state).0.is_empty());
    }
    let result = admin::verify(&state, &owner, mirror, |nonce| async {
        let reply = probe(&app, mirror, nonce).await?;
        sqlx::query("DELETE FROM tokens WHERE username='owner'")
            .execute(&state.db)
            .await
            .unwrap();
        Ok(reply)
    })
    .await;
    assert_eq!(result.unwrap_err().status(), StatusCode::NOT_FOUND);
    assert!(routes(&state).0.is_empty());
    done(state, path).await;
}

#[tokio::test]
async fn the_other_transport_cannot_answer_and_a_failed_recheck_withdraws_i2p() {
    let (state, path, owner, app) = site().await;
    let (onion, i2p) = (&state.hidden.mirrors[0], &state.hidden.mirrors[1]);
    admin::verify(&state, &owner, i2p, |nonce| async {
        let mut req = get_local(&onion.host, CARD_PATH);
        req.headers_mut().insert(CHALLENGE, nonce.parse().unwrap());
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST
        );
        probe(&app, i2p, nonce).await
    })
    .await
    .unwrap();
    assert_eq!(live(&app).await.routes.last(), Some(&i2p.route()));
    assert_eq!(routes(&state).0, [i2p.route()]);
    let result = admin::verify(&state, &owner, i2p, |_| async {
        Err(io::ErrorKind::ConnectionRefused.into())
    })
    .await;
    assert_eq!(result.unwrap_err().status(), StatusCode::BAD_GATEWAY);
    assert!(routes(&state).0.is_empty());
    assert!(!live(&app).await.routes.contains(&i2p.route()));
    done(state, path).await;
}

#[tokio::test]
async fn operator_requires_exact_primary_origin_and_explicit_configured_target_consent() {
    let (state, path, owner, app) = site().await;
    let post = |host: &str, origin: Option<&str>, body: Value| {
        let mut request = Request::post(VERIFY)
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {}", owner.token));
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        app.clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
    };
    for (host, origin) in [
        ("chat.example", None),
        ("chat.example", Some("https://other.example")),
        ("wrong.example", Some(PRIMARY)),
        ("other.example", Some("https://other.example")),
    ] {
        assert_eq!(
            post(host, origin, json!({"origin":TOR,"publish":true}))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    for body in [
        json!({"origin":TOR,"publish":false}),
        json!({"origin":TOR,"publish":true,"proxy":"127.0.0.1:1"}),
        json!({"origin":"http://other.example","publish":true}),
    ] {
        assert_eq!(
            post("chat.example", Some(PRIMARY), body)
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert!(routes(&state).0.is_empty());
    done(state, path).await;
}
