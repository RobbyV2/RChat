//! The test providers have no running endpoints. Inject already-validated
//! claims or a denial so no test performs an identity-provider request.
use std::sync::Arc;

use super::super::{Address, CURRENT, Domains, RequestDomain};
use super::*;
use crate::api::{
    reauth::Session,
    test_util::{done, temp_state_env},
};
use crate::config::AppConfig;
use crate::db;
use crate::instance::Instance;
use crate::sso::{
    Sso,
    accounts::{self, SignIn},
    flow::{AppCode, CallbackError, FlowKind, NewFlow},
};
use serde_json::json;

const PRIMARY: &str = "chat.example";
const SCHOOL: &str = "school.example:8443";
const EXTRA: &str = "staff.example";
const OTHER: &str = "other.example";
const ISSUER: &str = "https://identity.example/school";
const NOW: i64 = 1_800_000_000;
const CONFIG: &str = r#"
version = 1
[profiles.student]
name = "Student"
[domains.school]
host = "school.example:8443"
signup_profile = "student"
signin_rule = { kind = "made_here" }
[domains.school.settings]
sso_providers = ["school"]
password_login = false
registration = "sso"
default_servers = []
[domains.staff]
host = "staff.example"
sso_providers = ["school"]
[domains.other]
host = "other.example"
"#;

async fn fixture(tag: &str) -> (AppState, std::path::PathBuf) {
    let env = [
        ("PUBLIC_URL", "https://chat.example"),
        ("RCHAT_CONFIG_TOML", CONFIG),
        ("OIDC_PROVIDERS", "main,school"),
        ("OIDC_MAIN_ISSUER", "https://identity.example/main"),
        ("OIDC_MAIN_CLIENT_ID", "main-client"),
        ("OIDC_SCHOOL_ISSUER", ISSUER),
        ("OIDC_SCHOOL_CLIENT_ID", "school-client"),
        ("OIDC_SCHOOL_CLIENT_SECRET", "only-in-server-config"),
        ("OIDC_SCHOOL_END_SESSION", "on"),
    ];
    let (state, path) = temp_state_env(tag, &env).await;
    let config = AppConfig::from_map(&env).unwrap();
    let mut state = state.with_sso(Arc::new(Sso::new(config.sso).unwrap()));
    state.instance = Instance::ephemeral_at("https://chat.example");
    state.clock = crate::clock::Clock::fixed(NOW);
    state.domains = Domains::load(&state, None).await.unwrap();
    sqlx::query("UPDATE site_domains SET verified_at=$1,addresses_at=$1,check_error=NULL,address_error=NULL")
        .bind(NOW).execute(&state.db).await.unwrap();
    (state, path)
}

async fn at<F: Future>(state: &AppState, host: &str, body: F) -> F::Output {
    let catalog = state.domains.snapshot();
    let requested = catalog.by_name.get(&Address::parse(host).unwrap());
    let exact = requested.is_some();
    let domain = requested
        .cloned()
        .unwrap_or_else(|| catalog.primary.as_ref().unwrap().clone());
    CURRENT
        .scope(
            RequestDomain {
                catalog,
                domain,
                exact,
                view_session: None,
            },
            body,
        )
        .await
}

async fn offered(state: &AppState, host: &str) -> Vec<String> {
    at(state, host, async {
        let mut auth = state.sso.auth_info(true, Default::default());
        discovery(state, &mut auth).await;
        let public = serde_json::to_string(&auth).unwrap();
        assert!(!public.contains("only-in-server-config") && !public.contains("school-client"));
        assert!(!public.contains(ISSUER));
        if host != PRIMARY {
            assert!(auth.client_return.is_none());
        }
        auth.providers.into_iter().map(|p| p.id).collect()
    })
    .await
}

#[test]
fn strict_lists_distinguish_an_empty_override_from_inheritance() {
    use toml::Value;
    let list = Value::Array(vec![
        Value::String("school".into()),
        Value::String("office2".into()),
    ]);
    assert_eq!(setting(&list).unwrap(), "school,office2");
    assert_eq!(export("school,office2").unwrap(), list);
    assert_eq!(setting(&Value::Array(Vec::new())).unwrap(), "");
    assert!(setting(&Value::Array(vec![Value::String("a,b".into())])).is_err());
    assert!(setting(&Value::String("a,b".into())).is_err());
    for raw in [
        "A",
        "school,school",
        "sso,",
        ",start",
        "a/b",
        "https://example.org",
        "test provider",
    ] {
        assert!(validate_value(raw).is_err(), "{raw}");
    }
}

#[tokio::test]
async fn provider_selection_uses_fresh_proofs_and_live_configuration() {
    let (state, path) = fixture("oidc_domains").await;
    assert_eq!(offered(&state, PRIMARY).await, ["main"]);
    assert_eq!(offered(&state, SCHOOL).await, ["school"]);
    assert_eq!(offered(&state, EXTRA).await, ["school"]);
    for host in [OTHER, "school.example", "unknown.example"] {
        assert!(offered(&state, host).await.is_empty());
    }
    at(&state, SCHOOL, async {
        assert!(require(&state, "main", false).await.is_err());
        assert!(require(&state, "school", true).await.is_ok());
        assert!(!allowed_return(&Return::Client {
            origin: "https://other.example".into()
        }));
        assert!(!allowed_return(&Return::Loopback {
            port: 8123,
            state: "x".into()
        }));
        let provider = state.sso.provider("school").unwrap();
        let redirect = callback(&state, &provider.config).unwrap();
        assert_eq!(
            redirect,
            "https://school.example:8443/api/auth/oidc/school/callback"
        );
        let origin = public(&state).unwrap();
        assert_eq!(
            flow::return_url(Return::Web, &origin, "error=expired"),
            "https://school.example:8443/sso?error=expired"
        );
        assert_eq!(
            flow::return_url(Return::App, &origin, "error=expired"),
            "rchat://school.example:8443/sso?error=expired"
        );
        assert!(!authorization_endpoint(
            &Url::parse("https://identity.example/login?redirect_uri=ignored").unwrap()
        ));
    })
    .await;
    at(&state, PRIMARY, async {
        assert!(require(&state, "school", false).await.is_err());
        assert!(require(&state, "school", true).await.is_ok());
    })
    .await;
    sqlx::query("UPDATE site_domains SET listed=0 WHERE host='school.example'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(offered(&state, SCHOOL).await.is_empty());
    state.clock.advance(7200);
    assert!(offered(&state, EXTRA).await.is_empty());
    assert_eq!(offered(&state, PRIMARY).await, ["main"]);
    sqlx::query("UPDATE domain_settings SET value='missing' WHERE key='sso_providers'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(
        validate(&mut state.db.acquire().await.unwrap(), &state.sso.config)
            .await
            .is_err()
    );
    done(state, path).await;
}

fn bound(mut value: serde_json::Value) -> serde_json::Value {
    let binding = serde_json::to_value(Binding::current().unwrap()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .extend(binding.as_object().unwrap().clone());
    value
}

fn code() -> AppCode {
    let mut app: AppCode = serde_json::from_value(bound(json!({
        "kind":"login", "client_id":"school-client",
        "identity":{
            "provider":"school","issuer":ISSUER,"subject":accounts::oidc_key("test-student"),
            "username_claim":"student","display":null,"groups":[],"sid":null
        },
        "challenge":rchat_identity::pkce::challenge_of(&"a".repeat(43))
    })))
    .unwrap();
    app.expires_at = NOW + 60;
    app
}

#[tokio::test]
async fn a_flow_fails_on_another_address_before_any_provider_request() {
    let (state, path) = fixture("oidc_flow_domain").await;
    let provider = state.sso.provider("school").unwrap();
    let store = |redirect: &str| {
        let body = bound(json!({
            "flow":NewFlow{confirm:false,kind:FlowKind::Login,ret:Return::Web,challenge:"challenge".into(),user:None,session_key:None},
            "verifier":"pkce", "nonce":"nonce","issuer":ISSUER,"client_id":"school-client","redirect_uri":redirect
        }));
        sqlx::query("INSERT INTO sso_pending(id,kind,provider,data,expires_at) VALUES($1,'flow','school',$2,$3)")
            .bind(pending_key("state")).bind(body.to_string()).bind(NOW+60).execute(&state.db)
    };
    let denied = || flow::finish_response(&state, &provider, "state", Err(CallbackError::Denied));
    at(&state, SCHOOL, async {
        store(&callback(&state, &provider.config).unwrap())
            .await
            .unwrap();
    })
    .await;
    for wrong in [PRIMARY, EXTRA, "unknown.example"] {
        assert!(matches!(
            at(&state, wrong, denied()).await,
            Err((Return::Web, CallbackError::Expired))
        ));
    }
    assert!(matches!(
        at(&state, SCHOOL, denied()).await,
        Err((Return::Web, CallbackError::Denied))
    ));
    at(&state, SCHOOL, async {
        store("https://staff.example/api/auth/oidc/school/callback")
            .await
            .unwrap();
        assert!(matches!(
            denied().await,
            Err((Return::Web, CallbackError::Expired))
        ));
    })
    .await;
    done(state, path).await;
}

#[tokio::test]
async fn codes_tickets_and_jit_sessions_remain_bound_to_their_own_domain() {
    let (state, path) = fixture("oidc_domain_codes").await;
    at(&state, SCHOOL, async {
        flow::put_back(&state.db, "code", &code(), NOW + 60)
            .await
            .unwrap();
    })
    .await;
    for wrong in [PRIMARY, EXTRA, "unknown.example"] {
        assert!(
            at(&state, wrong, flow::take_code(&state.db, "code", NOW))
                .await
                .is_err()
        );
    }
    let (ticket, token, app) = at(&state, SCHOOL, async {
        let app = flow::take_code(&state.db, "code", NOW).await.unwrap();
        assert!(flow::take_code(&state.db, "code", NOW).await.is_err());
        let result = accounts::exchange(&state, &app, None, None).await.unwrap();
        let SignIn::Session { user, token, created, .. } = result else {
            panic!("expected a signed-in account")
        };
        assert!(created && user.staff().is_none());
        let row:(String,String,String)=sqlx::query_as(
            "SELECT h.host,p.name,d.host FROM users u JOIN domain_accounts a ON u.username=a.username
             JOIN site_domains h ON h.id=a.domain_id JOIN profiles p ON p.id=u.profile_id
             JOIN tokens t ON t.username=u.username JOIN domain_sessions s ON s.token=t.token
             JOIN site_domains d ON d.id=s.domain_id WHERE t.token=$1"
        ).bind(db::secret_key(&token)).fetch_one(&state.db).await.unwrap();
        assert_eq!(row,("school.example".into(),"Student".into(),"school.example".into()));
        let origin=logout_origin(&state,&db::secret_key(&token)).await.unwrap();
        assert_eq!(origin.as_str(),"https://school.example:8443/");
        let session=Session{user,token:token.clone(),created_at:NOW};
        let ticket=flow::issue_ticket(&state,&session,"school",FlowKind::Reauth).await.unwrap();
        (ticket,token,app)
    }).await;
    at(&state, EXTRA, async {
        assert!(
            flow::take_ticket(&state.db, &ticket, "school", NOW)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            app.check_domain(&state, &mut state.db.acquire().await.unwrap())
                .await
                .is_err()
        );
        assert!(
            logout_origin(&state, &db::secret_key(&token))
                .await
                .is_none()
        );
    })
    .await;
    at(&state, SCHOOL, async {
        assert!(
            flow::take_ticket(&state.db, &ticket, "school", NOW)
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query("UPDATE site_domains SET check_error='failed' WHERE host='school.example'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(
            app.check_domain(&state, &mut state.db.acquire().await.unwrap())
                .await
                .is_err()
        );
        assert!(
            logout_origin(&state, &db::secret_key(&token))
                .await
                .is_none()
        );
    })
    .await;
    done(state, path).await;
}

#[tokio::test]
async fn registration_urls_are_admin_only_and_logout_returns_to_the_flow_origin() {
    use crate::api::reauth::AuthedSession;
    use crate::sso::provider::Metadata;
    use axum::extract::{Path, State};

    let (state, path) = fixture("domain_providers_admin").await;
    let id =
        sqlx::query_scalar::<_, i64>("SELECT id FROM site_domains WHERE host='school.example'")
            .fetch_one(&state.db)
            .await
            .unwrap();
    db::NewUser::plain("operator")
        .admin(true)
        .add(&state.db)
        .await;
    let session = Session {
        user: db::get_user(&state.db, "operator").await.unwrap().unwrap(),
        token: crate::api::auth::new_token(),
        created_at: NOW,
    };
    let read = || {
        admin_domain_sso(
            State(state.clone()),
            AuthedSession(session.clone()),
            Path(id),
        )
    };
    assert_eq!(
        read().await.err().unwrap().status(),
        axum::http::StatusCode::NOT_FOUND
    );
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'operator',$2)")
        .bind(db::secret_key(&session.token))
        .bind(NOW)
        .execute(&state.db)
        .await
        .unwrap();
    let response = serde_json::to_value(read().await.unwrap().0).unwrap();
    let item = &response["providers"][0];
    assert_eq!(
        item["callback"],
        "https://school.example:8443/api/auth/oidc/school/callback"
    );
    assert_eq!(item["post_logout"], "https://school.example:8443/login");
    assert_eq!(
        item["backchannel_logout"],
        "https://chat.example/api/auth/oidc/school/backchannel_logout"
    );
    assert_eq!(item["also_offered_on"], json!(["https://staff.example"]));
    assert!(!response.to_string().contains("school-client"));
    assert!(!response.to_string().contains("only-in-server-config"));
    at(&state, SCHOOL, async {
        let provider = state.sso.provider("school").unwrap();
        let endpoint =
            |path: &str| Url::parse(&format!("https://identity.example/{path}")).unwrap();
        let mut metadata = Metadata {
            issuer: ISSUER.into(),
            authorization_endpoint: endpoint("login"),
            token_endpoint: endpoint("token"),
            jwks_uri: endpoint("jwks"),
            end_session_endpoint: Some(endpoint("logout")),
        };
        let origin = public(&state).unwrap();
        let logout = flow::end_session_url(&provider, &metadata, &origin).unwrap();
        let logout = Url::parse(&logout).unwrap();
        let target = logout
            .query_pairs()
            .find(|(name, _)| name == "post_logout_redirect_uri")
            .unwrap()
            .1;
        assert_eq!(target, "https://school.example:8443/login");
        metadata.end_session_endpoint = Some(endpoint("logout?post_logout_redirect_uri=bad"));
        assert!(flow::end_session_url(&provider, &metadata, &origin).is_none());
    })
    .await;
    done(state, path).await;
}
