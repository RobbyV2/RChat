use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    routing::{get, post},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api::{
    self,
    test_util::{done, temp_state, temp_state_env},
};
use crate::db;
use crate::server::client_ip::ProxyTrust;

const PRIMARY: &str = "https://chat.example";
const PRIVATE: &str = "students.example:8443";
const SETTINGS: &str = r#"
version = 1
[domains.students]
host = "students.example:8443"
listed = false
registration = "codes"
[domains.students.settings]
instance_name = "Student chat"
app_name = "Study"
default_servers = []
guests_enabled = false
[domains.staff]
host = "staff.example"
registration = "closed"
"#;

fn router(state: &AppState) -> Router {
    Router::new()
        .route("/api/v1/instance", get(api::instance::instance))
        .route("/api/v1/brand", get(api::brand::get_brand))
        .route("/api/v1/settings", get(api::admin::get_settings))
        .route("/api/v1/auth/register", post(api::auth::register))
        .route("/fed/check", get(|| async { "primary" }))
        .route("/", get(|| async { "home" }))
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(state.clone(), bind))
}

fn get_request(host: &str, path: &str) -> Request {
    Request::builder()
        .uri(path)
        .header(header::HOST, host)
        .body(Body::empty())
        .unwrap()
}

async fn body(res: Response) -> Value {
    let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn signup_request(app: &Router, host: &str, username: &str, code: Option<&str>) -> Response {
    let input = json!({"username": username, "avatar_kind": "identicon", "password": "application test password", "code": code});
    app.clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/register")
                .method("POST")
                .header(header::HOST, host)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[test]
fn file_addresses_require_one_unpinned_https_origin_and_domain_controls() {
    let file: BTreeMap<String, DomainConfig> =
        toml::from_str("[school]\nhost='SCHOOL.example.'").unwrap();
    let validate = |entries: &[(&str, &str)]| {
        let lookup = |name: &str| {
            entries
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        };
        FileAddresses::from_env(&rchat_settings::Env::new(&lookup)).validate(&file)
    };
    assert!(validate(&[("PUBLIC_URL", PRIMARY)]).is_ok());
    for invalid in [
        "",
        "http://chat.example",
        "https://school.example",
        "https://127.0.0.1",
        "https://chat.example/path",
    ] {
        assert!(validate(&[("PUBLIC_URL", invalid)]).is_err(), "{invalid}");
    }
    for pin in ["PUBLIC_API_URL", "PUBLIC_WS_URL", "PUBLIC_PEERJS_URL"] {
        assert!(validate(&[("PUBLIC_URL", PRIMARY), (pin, "https://chat.example")]).is_err());
    }
    for site_key in [
        "e2ee",
        "two_factor",
        "pow",
        "server_joining",
        "outgoing_webhooks",
        "unknown",
    ] {
        assert!(config::control(site_key).is_err());
    }
}

#[tokio::test]
async fn discovery_binds_only_configured_hosts_and_keeps_private_addresses_private() {
    let (mut state, path) = temp_state_env(
        "domain_discovery",
        &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", SETTINGS)],
    )
    .await;
    state.instance = Instance::ephemeral_at(PRIMARY);
    Arc::get_mut(&mut state.instance).unwrap().proxy_trust =
        ProxyTrust::from_config(false, Some("192.0.2.1")).unwrap();
    state.domains = Domains::load(&state, None).await.unwrap();
    let app = router(&state);
    for host in [
        "other.example",
        "students.example",
        "students.example:123",
        "bad@students.example:8443",
        "127.0.0.1",
    ] {
        let answer = app
            .clone()
            .oneshot(get_request(host, "/api/v1/instance"))
            .await
            .unwrap();
        let info = body(answer).await;
        assert_eq!(info["public_url"], PRIMARY);
        assert!(
            !info["site"]["domains"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("https://{PRIVATE}")))
        );
    }
    for (peer, expected) in [
        ("192.0.2.1:10", "https://students.example:8443"),
        ("192.0.2.2:10", PRIMARY),
    ] {
        let mut request = get_request("chat.example", "/api/v1/instance");
        request
            .extensions_mut()
            .insert(peer.parse::<std::net::SocketAddr>().unwrap());
        request.headers_mut().insert(
            "x-forwarded-host",
            "STUDENTS.example:8443, ignored.example".parse().unwrap(),
        );
        let answer = app.clone().oneshot(request).await.unwrap();
        assert!(
            answer.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("no-store")
        );
        assert!(
            answer.headers()[header::VARY]
                .to_str()
                .unwrap()
                .contains("Host")
        );
        let info = body(answer).await;
        assert_eq!(info["site"]["domain"], expected);
        assert_eq!(info["site"]["primary"], PRIMARY);
        assert_eq!(info["api_url"], format!("{expected}/api"));
        assert_eq!(
            info["ws_url"],
            format!("{}/api/ws", expected.replace("https://", "wss://"))
        );
        if expected != PRIMARY {
            assert_eq!(info["name"], "Student chat");
            assert_eq!(info["auth"]["registration"], "codes");
        }
    }
    let brand = body(
        app.clone()
            .oneshot(get_request(PRIVATE, "/api/v1/brand"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(brand["app_name"], "Study");
    let settings = body(
        app.clone()
            .oneshot(get_request(PRIVATE, "/api/v1/settings"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(settings["guest_servers"], json!([]));
    assert_eq!(settings["guests_enabled"], false);
    assert_eq!(
        app.clone()
            .oneshot(get_request(PRIVATE, "/fed/check"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        state
            .instance
            .serves(&url::Url::parse("https://students.example:8443/post").unwrap())
    );
    assert!(
        !state
            .instance
            .serves(&url::Url::parse("https://students.example/post").unwrap())
    );
    let mut out = api::webhooks::Outbound::default();
    state.domains.protect(&mut out);
    assert!(out.own_hosts.contains(&"students.example".to_owned()));
    assert_eq!(
        signup_request(&app, PRIVATE, "newuser", None)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        signup_request(&app, "staff.example", "newuser", None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(request_id(), 0);
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn alias_signup_profile_and_home_are_transactional_and_never_grant_first_admin() {
    let source = r#"
version = 1
[profiles.students]
name = "Students"
[domains.school]
host = "school.example"
registration = "open"
signup_profile = "students"
signin_rule = { kind = "made_here" }
app_name = "Student app"
default_servers = []
"#;
    let (mut state, path) = temp_state_env(
        "domain_signup",
        &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", source)],
    )
    .await;
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = Domains::load(&state, None).await.unwrap();
    let app = router(&state);
    let answer = signup_request(&app, "school.example", "newstudent", None).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let account = body(answer).await;
    let row: (i64, String, String) = sqlx::query_as(
        "SELECT u.is_site_admin,p.name,d.host FROM users u
        JOIN domain_accounts a ON a.username=u.username JOIN site_domains d ON d.id=a.domain_id
        JOIN profiles p ON p.id=u.profile_id WHERE u.username='newstudent'",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(row, (0, "Students".into(), "school.example".into()));
    let mut other = get_request("chat.example", "/api/v1/brand");
    other.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {}", account["token"].as_str().unwrap())
            .parse()
            .unwrap(),
    );
    assert_eq!(
        body(app.clone().oneshot(other).await.unwrap()).await["app_name"],
        "Student app"
    );
    let catalog = state.domains.snapshot();
    let domain = catalog.by_name[&Address::parse("school.example").unwrap()].clone();
    db::NewUser::plain("outsider").add(&state.db).await;
    CURRENT.scope(RequestDomain { catalog, domain, exact: true, view_session: None }, async {
        assert!(before_factor(&state.db,"newstudent",true).await.is_ok());
        let refused = before_factor(&state.db,"outsider",true).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::UNAUTHORIZED);
        assert_eq!(refused.1, api::auth::invalid_credentials().1);
        sqlx::query("INSERT INTO domain_settings(domain_id,key,value,updated_at) VALUES($1,'registration','closed',1)
            ON CONFLICT(domain_id,key) DO UPDATE SET value='closed'").bind(request_id()).execute(&state.db).await.unwrap();
        assert_eq!(signup(&mut state.db.acquire().await.unwrap()).await.unwrap().mode, api::features::Registration::Closed);
    }).await;
    let mut tx = db::begin_write(&state.db).await.unwrap();
    apply_file(&mut tx, &BTreeMap::new(), &BTreeMap::new(), 3, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    state.domains.reload(&state).await.unwrap();
    let gone = app
        .clone()
        .oneshot(get_request("school.example", "/api/v1/settings"))
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(body(gone).await["reason"]["kind"], "gone");
    let page = app
        .clone()
        .oneshot(get_request("school.example", "/"))
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::GONE);
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM tokens WHERE username='newstudent'")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        0
    );
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn changing_primary_keeps_the_original_address_and_rejects_service_pins() {
    let (mut state, path) = temp_state("domains_promotion").await;
    assert!(Domains::load(&state, Some("school.example")).await.is_err());
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = Domains::load(&state, Some("school.example")).await.unwrap();
    let old = state.domains.snapshot().primary.as_ref().unwrap().id;
    state.instance = Instance::ephemeral_at("https://school.example");
    state.domains = Domains::load(&state, None).await.unwrap();
    let catalog = state.domains.snapshot();
    assert!(!catalog.by_id[&old].primary);
    assert_eq!(catalog.by_id[&old].origin, PRIMARY);
    Arc::get_mut(&mut state.instance).unwrap().api_url =
        Some(url::Url::parse("https://api.example").unwrap());
    assert!(Domains::load(&state, None).await.is_err());
    done(state, path).await;
}

#[tokio::test]
async fn codes_select_their_own_profile_and_a_refusal_never_spends_one() {
    let source = r#"
version = 1
[profiles.students]
name = "Students"
[profiles.tutors]
name = "Tutors"
[registration_codes.tutors]
profile = "tutors"
code = "fixture-tutor-code"
[domains.school]
host = "school.example"
registration = "codes"
signup_profile = "students"
signin_rule = { kind = "profiles", profiles = ["tutors"] }
[domains.closed]
host = "closed.example"
registration = "closed"
"#;
    let (mut state, path) = temp_state_env(
        "domain_code",
        &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", source)],
    )
    .await;
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = Domains::load(&state, None).await.unwrap();
    let app = router(&state);
    let code = Some("fixture-tutor-code");
    assert_eq!(
        signup_request(&app, "closed.example", "tutor", code)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let reply = signup_request(&app, "school.example", "tutor", code).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let assigned: (String, i64, i64) = sqlx::query_as(
        "SELECT p.name,u.is_site_admin,c.uses FROM users u
         JOIN profiles p ON p.id=u.profile_id JOIN registration_codes c ON c.id=u.registered_with
         WHERE u.username='tutor'",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(assigned, ("Tutors".into(), 0, 1));
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn a_settings_notification_refreshes_the_socket_domain_without_overwriting_site_values() {
    use crate::api::{PublicSettings, PublicSettingsExt as _};
    use crate::ws::WsEvent;
    let (mut state, path) = temp_state_env(
        "domain_refresh",
        &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", SETTINGS)],
    )
    .await;
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = Domains::load(&state, None).await.unwrap();
    let catalog = state.domains.snapshot();
    let domain = catalog.by_name[&Address::parse(PRIVATE).unwrap()].clone();
    let id = domain.id;
    let upgrade = CURRENT
        .scope(
            RequestDomain {
                catalog,
                domain,
                exact: true,
                view_session: None,
            },
            async { SocketDomain::capture(&state) },
        )
        .await;
    upgrade.run(async {
        assert_eq!(request_id(),id);
        assert!(!guests_allowed());
        let site = PublicSettings::cached(&state.db).await;
        let event = WsEvent::SettingsChanged { settings:site.clone() };
        sqlx::query("UPDATE domain_settings SET value='closed' WHERE key='registration' AND domain_id=$1")
            .bind(id).execute(&state.db).await.unwrap();
        state.hub.broadcast(event.clone());
        state.domains.refresh(&state).await.unwrap();
        let Some(WsEvent::SettingsChanged { settings: local }) = socket_event(&state,&event).await else {
            panic!("missing local settings");
        };
        assert_eq!(local.registration, api::features::Registration::Closed);
        assert!(site.guests_enabled && !local.guests_enabled);
        assert!(socket_session(None));
        assert_ne!(request_id(),id);
        assert!(guests_allowed());
        assert!(socket_session(Some(id)));
        assert!(!guests_allowed());
        assert!(!socket_session(Some(i64::MAX)));
    }).await;
    assert_eq!(request_id(), 0);
    assert!(PublicSettings::cached(&state.db).await.guests_enabled);
    done(state, path).await;
}

#[test]
fn browser_origin_matches_one_site_and_keeps_native_exchange_support() {
    let mut headers = HeaderMap::new();
    assert!(same_client_origin(&headers, PRIMARY, false));
    assert!(!same_client_origin(&headers, PRIMARY, true));
    headers.insert(header::ORIGIN, HeaderValue::from_static(PRIMARY));
    headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(same_client_origin(&headers, PRIMARY, true));
    assert!(!same_client_origin(
        &headers,
        "https://students.example",
        false
    ));
    headers.append(header::ORIGIN, HeaderValue::from_static(PRIMARY));
    assert!(!same_client_origin(&headers, PRIMARY, false));
    headers.remove(header::ORIGIN);
    headers.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
    assert!(!same_client_origin(&headers, PRIMARY, false));
    headers.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
    assert!(!same_client_origin(&headers, PRIMARY, false));
}
