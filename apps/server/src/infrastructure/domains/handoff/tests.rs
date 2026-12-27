#[test]
fn consent_input_cannot_supply_a_redirect_or_replace_the_actor() {
    use serde_json::json;
    let valid = json!({"to":"https://chat.example","prompt":"consent","challenge":"a".repeat(43)});
    assert!(serde_json::from_value::<super::HandoffMint>(valid.clone()).is_ok());
    for key in ["return_to", "redirect", "username", "session"] {
        let mut extra = valid.clone();
        extra[key] = json!("untrusted");
        assert!(serde_json::from_value::<super::HandoffMint>(extra).is_err());
    }
}

use super::super::{Domains, bind};
use super::*;
use crate::{
    api::{
        self,
        test_util::{allow_password, done, temp_state_env},
    },
    clock::Clock,
    db,
    instance::Instance,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_identity::pkce;
use serde_json::{Value, json};
use tower::ServiceExt;

const PRIMARY: &str = "https://chat.example";
const TARGET: &str = "https://school.example:8443";
const TO: &str = "school.example:8443";
const FROM: &str = "chat.example";
const NOW: i64 = 1_800_000_000;
const CONFIG: &str = r#"
version = 1
[domains.school]
host = "school.example:8443"
label = "Operator-only school label"
[[handoff]]
from = "primary"
to = "school"
mode = "ask"
"#;

struct SiteTest {
    state: AppState,
    app: Router,
    path: std::path::PathBuf,
    token: String,
}

impl SiteTest {
    async fn new(tag: &str) -> Self {
        let (mut state, path) = temp_state_env(
            tag,
            &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", CONFIG)],
        )
        .await;
        state.instance = Instance::ephemeral_at(PRIMARY);
        state.clock = Clock::fixed(NOW);
        db::NewUser::plain("alice")
            .hash("ordinary")
            .add(&state.db)
            .await;
        allow_password(&state, "alice").await;
        let token = api::auth::new_token();
        sqlx::query("INSERT INTO tokens(token,username,created_at,last_used_at,amr,auth_time,sign_in_method,session_id)
            VALUES($1,'alice',$2,$3,'pwd',$2,'password','source')")
            .bind(db::secret_key(&token)).bind(NOW-600).bind(NOW).execute(&state.db).await.unwrap();
        state.domains = Domains::load(&state, None).await.unwrap();
        // Simulate the two independent successful checks locally. No DNS or HTTP client.
        sqlx::query("UPDATE site_domains SET verified_at=$1, addresses_at=$1,check_error=NULL,address_error=NULL")
            .bind(NOW).execute(&state.db).await.unwrap();
        let app = Router::new()
            .route("/instance", get(api::instance::instance))
            .route("/pair", get(handoff_pair))
            .route("/mint", post(handoff_mint))
            .route("/exchange", post(handoff_exchange))
            .with_state(state.clone())
            .layer(axum::middleware::from_fn_with_state(state.clone(), bind));
        Self {
            state,
            app,
            path,
            token,
        }
    }

    async fn close(self) {
        drop(self.app);
        done(self.state, self.path).await;
    }

    async fn request(
        &self,
        host: &str,
        path: &str,
        origin: &str,
        input: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().uri(path).header(header::HOST, host);
        if !origin.is_empty() {
            req = req.header(header::ORIGIN, origin);
        }
        if path == "/mint" {
            req = req.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let req = match input {
            Some(body) => req
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        };
        let answer = self.app.clone().oneshot(req).await.unwrap();
        let status = answer.status();
        if status == StatusCode::OK && path != "/instance" {
            assert!(
                answer.headers()[header::CACHE_CONTROL]
                    .to_str()
                    .unwrap()
                    .contains("no-store")
            );
        }
        let bytes = to_bytes(answer.into_body(), 1_000_000).await.unwrap();
        let value = serde_json::from_slice(&bytes).expect("JSON response");
        (status, value)
    }

    async fn mint(&self) -> String {
        let (status, body) = self.request(FROM, "/mint", PRIMARY, Some(consent())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.as_object().unwrap().len(), 1);
        let code = body["code"].as_str().unwrap();
        assert!(pkce::challenge_shape(code));
        code.into()
    }

    async fn redeem(&self, code: &str, verifier: &str) -> (StatusCode, Value) {
        self.request(
            TO,
            "/exchange",
            TARGET,
            Some(json!({"code":code,"verifier":verifier})),
        )
        .await
    }

    async fn invalid(&self, code: &str) {
        let (status, body) = self.redeem(code, &verifier()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "invalid_grant");
        assert_eq!(body["reason"]["field"], "code");
        assert!(body.get("user").is_none() && body.get("token").is_none());
    }

    async fn live(&self, token: &str) -> bool {
        sqlx::query("SELECT token FROM tokens WHERE token=$1")
            .bind(db::secret_key(token))
            .fetch_optional(&self.state.db)
            .await
            .unwrap()
            .is_some()
    }
}

fn verifier() -> String {
    URL_SAFE_NO_PAD.encode([9; 32])
}

fn consent() -> Value {
    json!({"to":TARGET,"prompt":"consent","challenge":pkce::challenge_of(&verifier())})
}

#[tokio::test]
async fn only_current_verified_pairs_are_signed_and_only_for_the_exact_domain() {
    let site = SiteTest::new("handoff_proof").await;
    let (status, doc) = site.request(TO, "/instance", "", None).await;
    assert_eq!(status, StatusCode::OK);
    let view = &doc["site"];
    assert_eq!(view["handoff"], json!([{"mode":"ask","origin":PRIMARY}]));
    let proof = &view["handoff_proof"];
    assert_eq!(proof["at"], NOW);
    let key = site.state.instance.keys.active();
    assert_eq!(proof["kid"], key.kid);
    let signature = URL_SAFE_NO_PAD
        .decode(proof["sig"].as_str().unwrap())
        .unwrap();
    let input = serde_json::to_vec(&json!([
        "rchat-handoff-v1",
        site.state.instance.id,
        PRIMARY,
        TARGET,
        [PRIMARY, TARGET],
        [PRIMARY],
        NOW
    ]))
    .unwrap();
    assert!(rchat_fed::keys::verified(
        key.federation_signing_key().verifying_key(),
        &input,
        &signature
    ));
    let query = "/pair?to=https%3A%2F%2Fschool.example%3A8443";
    let (status, pair) = site.request(FROM, query, "", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pair, json!({"mode":"ask","host":TO,"name":TO}));
    assert!(!pair.to_string().contains("Operator-only"));
    for host in ["unknown.example", "chat.example:8443", TO] {
        assert_eq!(
            site.request(host, query, "", None).await.0,
            StatusCode::NOT_FOUND
        );
    }
    let (_, fallback) = site.request("unknown.example", "/instance", "", None).await;
    assert!(fallback["site"].get("handoff_proof").is_none());
    for failed in [FROM, "school.example"] {
        sqlx::query(
            "UPDATE site_domains SET address_error=CASE WHEN host=$1 THEN 'failed' ELSE NULL END",
        )
        .bind(failed)
        .execute(&site.state.db)
        .await
        .unwrap();
        assert_eq!(
            site.request(FROM, query, "", None).await.0,
            StatusCode::NOT_FOUND
        );
        let (_, doc) = site.request(TO, "/instance", "", None).await;
        assert!(doc["site"].get("handoff").is_none());
        assert!(doc["site"].get("handoff_proof").is_none());
    }
    site.close().await;
}

#[tokio::test]
async fn a_failed_exchange_burns_the_code_but_does_not_revoke_the_source() {
    let site = SiteTest::new("handoff_burn").await;
    let mut silent = consent();
    silent["prompt"] = json!("none");
    let (status, body) = site.request(FROM, "/mint", PRIMARY, Some(silent)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "consent_required");
    for (host, origin) in [
        (FROM, TARGET),
        (FROM, ""),
        ("unknown.example", PRIMARY),
        (TO, TARGET),
    ] {
        assert_eq!(
            site.request(host, "/mint", origin, Some(consent())).await.0,
            StatusCode::NOT_FOUND
        );
    }
    let code = site.mint().await;
    let hash: String = sqlx::query_scalar("SELECT hash FROM handoff_codes")
        .fetch_one(&site.state.db)
        .await
        .unwrap();
    assert_eq!(hash, db::secret_key(&code));
    assert_ne!(hash, code);
    assert_eq!(
        site.redeem(&code, &URL_SAFE_NO_PAD.encode([8; 32])).await.0,
        StatusCode::BAD_REQUEST
    );
    site.invalid(&code).await;
    for (host, origin) in [(FROM, PRIMARY), (TO, PRIMARY), (TO, "")] {
        let code = site.mint().await;
        let bad = site
            .request(
                host,
                "/exchange",
                origin,
                Some(json!({"code":code,"verifier":verifier()})),
            )
            .await;
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);
        site.invalid(&code).await;
    }
    let code = site.mint().await;
    site.state.clock.advance(60);
    site.invalid(&code).await;
    assert!(site.live(&site.token).await);
    site.close().await;
}

#[tokio::test]
async fn exchange_rechecks_the_source_and_target_and_does_not_reactivate_withdrawn_codes() {
    let site = SiteTest::new("handoff_policy").await;
    let db = &site.state.db;
    let code = site.mint().await;
    sqlx::query("UPDATE site_domains SET signin_rule='made_here' WHERE is_primary=0")
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    assert_eq!(
        site.request(FROM, "/mint", PRIMARY, Some(consent()))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE site_domains SET signin_rule='any'")
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    let code = site.mint().await;
    let mut tx = db::begin_write(db).await.unwrap();
    assert!(apply_file(&mut tx, &[], NOW, Some(FROM)).await.unwrap());
    let pair: FilePair = toml::from_str("from='primary'\nto='school'\nmode='ask'").unwrap();
    assert!(apply_file(&mut tx, &[pair], NOW, Some(FROM)).await.unwrap());
    tx.commit().await.unwrap();
    site.invalid(&code).await;
    let code = site.mint().await;
    sqlx::query("UPDATE site_domains SET verified_at=NULL WHERE is_primary=0")
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    sqlx::query("UPDATE site_domains SET verified_at=$1")
        .bind(NOW)
        .execute(db)
        .await
        .unwrap();
    let code = site.mint().await;
    sqlx::query("DELETE FROM tokens WHERE session_id='source'")
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    site.close().await;
}

#[tokio::test]
async fn replay_ends_exactly_the_session_that_was_issued_and_logout_ends_the_family() {
    let site = SiteTest::new("handoff_replay").await;
    let code = site.mint().await;
    let (status, body) = site.redeem(&code, &verifier()).await;
    assert_eq!(status, StatusCode::OK);
    let token = body["token"].as_str().unwrap();
    assert_ne!(token, site.token);
    let row:(String,String,i64,i64,String)=sqlx::query_as(
        "SELECT d.host,t.sign_in_method,t.created_at,t.auth_time,t.amr FROM tokens t
        JOIN domain_sessions s ON t.token=s.token JOIN site_domains d ON d.id=s.domain_id WHERE t.token=$1"
    ).bind(db::secret_key(token)).fetch_one(&site.state.db).await.unwrap();
    assert_eq!(
        row,
        (
            "school.example".into(),
            "handoff".into(),
            NOW - 600,
            NOW - 600,
            "pwd".into()
        )
    );
    let other = site.mint().await;
    let (_, answer) = site.redeem(&other, &verifier()).await;
    let sibling = answer["token"].as_str().unwrap();
    site.invalid(&code).await;
    assert!(!site.live(token).await);
    assert!(site.live(&site.token).await && site.live(sibling).await);
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)")
        .bind(db::secret_key("independent"))
        .bind(NOW)
        .execute(&site.state.db)
        .await
        .unwrap();
    assert!(
        end_family(&site.state.db, &db::secret_key(sibling), "alice")
            .await
            .unwrap()
            .is_some()
    );
    assert!(!site.live(&site.token).await && !site.live(sibling).await);
    assert!(site.live("independent").await);
    site.close().await;
}

#[tokio::test]
async fn losing_verification_or_local_authentication_refuses_pending_sign_ins() {
    let site = SiteTest::new("handoff_restricted").await;
    let db = &site.state.db;
    let code = site.mint().await;
    sqlx::query("UPDATE tokens SET sso_provider='managed' WHERE session_id='source'")
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    let (status, _) = site.request(FROM, "/mint", PRIMARY, Some(consent())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE tokens SET sso_provider=NULL WHERE session_id='source'")
        .execute(db)
        .await
        .unwrap();
    let code = site.mint().await;
    sqlx::query("INSERT INTO temp_passwords(username,issued_at) VALUES('alice',$1)")
        .bind(NOW)
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    sqlx::query("DELETE FROM temp_passwords WHERE username='alice'")
        .execute(db)
        .await
        .unwrap();
    let code = site.mint().await;
    sqlx::query("UPDATE site_domains SET addresses_at=$1 WHERE is_primary=1")
        .bind(NOW - 7200)
        .execute(db)
        .await
        .unwrap();
    site.invalid(&code).await;
    assert_eq!(
        site.request(FROM, "/mint", PRIMARY, Some(consent()))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    site.close().await;
}

#[tokio::test]
async fn concurrent_redemptions_issue_only_once_and_replay_closes_only_that_session() {
    let site = SiteTest::new("handoff_race").await;
    let code = site.mint().await;
    let secret = verifier();
    let (a, b) = tokio::join!(site.redeem(&code, &secret), site.redeem(&code, &secret));
    let (winner, replay) = if a.0 == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(winner.0, StatusCode::OK);
    assert_eq!(replay.0, StatusCode::BAD_REQUEST);
    assert!(!site.live(winner.1["token"].as_str().unwrap()).await);
    assert!(site.live(&site.token).await);
    site.close().await;
}
