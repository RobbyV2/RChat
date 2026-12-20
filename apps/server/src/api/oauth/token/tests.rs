use super::*;
use crate::api::SettingsExt as _;
use crate::api::{
    oauth::{
        authorize::tests::{
            SITE, URI, VERIFIER, fields, json_response, parameter, pin, request_path, send, setup,
        },
        principal,
    },
    test_util::{each_db, each_db_one_connection, identity::ok_body},
};
use axum::{
    Router,
    http::{StatusCode, header},
};
use rchat_identity::pkce;
use serde_json::{Value, json};
use url::{Url, form_urlencoded};

async fn request(http: &Router, id: &str, session: &str, offline: bool) -> String {
    let mut query = fields(id);
    let mut scopes = vec!["openid", "profile", "friends"];
    if offline {
        query = query.replace("friends", "friends+offline_access");
        scopes.push("offline_access");
    }
    let path = request_path(&send(http, "/oauth/authorize", Some(&query), None).await);
    let decided = ok_body(
        http,
        "POST",
        &format!("{path}/decision"),
        session,
        json!({"approve":true,"scopes":scopes}),
    )
    .await;
    let target: Url = decided["redirect_to"].as_str().unwrap().parse().unwrap();
    parameter(&target, "code")
}
fn exchange(code: &str) -> String {
    let mut data = form_urlencoded::Serializer::new(String::new());
    data.extend_pairs([
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", VERIFIER),
        ("redirect_uri", URI),
    ]);
    data.finish()
}

async fn post(http: &Router, id: &str, secret: &str, data: &str) -> Value {
    let res = send(http, "/oauth/token", Some(data), Some((id, secret))).await;
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    json_response(res).await
}

async fn live(state: &AppState, res: &Value) -> bool {
    let token = res["access_token"].as_str().expect("access token");
    principal::resolve(state, token, SecretKind::Access)
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn code_exchange_checks_pkce_signed_claims_and_revokes_a_replayed_code() {
    for (state, temp) in each_db_one_connection("oauth_exchange").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, id, secret) = setup(&state, false).await;
        let data = exchange(&request(&http, &id, &session, false).await);
        let wrong = data.replace(
            VERIFIER,
            "abcdefghijklmnopqrstuvwxyz123456789abcdefghijklmnopqrstuvwxyzZ",
        );
        assert!(!pkce::verifier_ok(
            &format!("{VERIFIER}Z"),
            &pkce::challenge_of(VERIFIER)
        ));
        assert_eq!(
            post(&http, &id, &secret, &wrong).await["error"],
            "invalid_grant"
        );
        assert_eq!(
            post(&http, &id, &secret, &data).await["error"],
            "invalid_grant"
        );
        for alg in [Alg::Rs256, Alg::Es256] {
            sqlx::query("UPDATE applications SET id_token_alg=$1 WHERE id=$2")
                .bind(alg.name())
                .bind(&id)
                .execute(&state.db)
                .await
                .unwrap();
            let data = exchange(&request(&http, &id, &session, false).await);
            let tokens = post(&http, &id, &secret, &data).await;
            assert_eq!(tokens["token_type"], "Bearer");
            assert_eq!(tokens["expires_in"], 3600);
            assert_eq!(tokens["scope"], "openid profile friends");
            assert!(live(&state, &tokens).await);
            let access = tokens["access_token"].as_str().unwrap();
            assert!(access.starts_with("rca_"));
            assert!(
                tokens["refresh_token"]
                    .as_str()
                    .unwrap()
                    .starts_with("rcr_")
            );
            let snapshot = keys::current(&state).await.unwrap();
            let jwk = snapshot.signing(alg).unwrap().public_jwk();
            let jwt = jose::verify_with(jwk, tokens["id_token"].as_str().unwrap()).unwrap();
            let claims: Value = serde_json::from_slice(&jwt.payload).unwrap();
            assert_eq!(claims["iss"], SITE);
            assert_eq!(claims["aud"], id);
            assert_eq!(claims["azp"], id);
            assert_eq!(claims["at_hash"], jose::at_hash(alg, access));
            assert_eq!(claims["nonce"], "one-time nonce");
            assert_eq!(claims["preferred_username"], "alice");
            assert_eq!(claims["sub"].as_str().unwrap().len(), 43);
            assert_eq!(claims["exp"].as_i64().unwrap(), state.clock.unix() + 300);
            for absent in ["email", "phone", "is_site_admin", "groups", "rchat_servers"] {
                assert!(claims.get(absent).is_none())
            }
            assert_eq!(
                post(&http, &id, &secret, &data).await["error"],
                "invalid_grant"
            );
            assert!(!live(&state, &tokens).await);
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn refresh_cas_returns_the_same_successor_then_reuse_revokes_the_family() {
    for (state, temp) in each_db("oauth_refresh").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, id, secret) = setup(&state, false).await;
        let code = request(&http, &id, &session, false).await;
        let tokens = post(&http, &id, &secret, &exchange(&code)).await;
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let fields = format!("grant_type=refresh_token&refresh_token={refresh}");
        assert_eq!(
            post(&http, &id, &secret, &format!("{fields}&scope=admin")).await["error"],
            "invalid_scope"
        );
        let narrowed = format!("{fields}&scope=openid+profile");
        let (a, b) = tokio::join!(
            post(&http, &id, &secret, &narrowed),
            post(&http, &id, &secret, &narrowed)
        );
        assert_eq!(a["scope"], "openid profile");
        assert!(a == b);
        assert_ne!(a["refresh_token"], refresh);
        assert!(live(&state, &a).await);
        let sealed: String = sqlx::query_scalar("SELECT successor FROM grant_tokens WHERE key=$1")
            .bind(db::secret_key(refresh))
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!sealed.contains(a["refresh_token"].as_str().unwrap()));
        state.clock.advance(29);
        assert!(post(&http, &id, &secret, &narrowed).await == a);
        state.clock.advance(1);
        assert_eq!(
            post(&http, &id, &secret, &narrowed).await["error"],
            "invalid_grant"
        );
        assert!(!live(&state, &tokens).await);
        assert!(!live(&state, &a).await);
        for sql in [
            "SELECT COUNT(*) FROM application_audit WHERE action='refresh.reused'",
            "SELECT COUNT(*) FROM notices WHERE kind='security' AND username='alice' AND text LIKE '%old sign-in token%'",
        ] {
            let n: i64 = sqlx::query_scalar(sql).fetch_one(&state.db).await.unwrap();
            assert_eq!(n, 1);
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn confidential_clients_authenticate_by_basic_or_form_and_failures_do_not_block_them() {
    for (state, temp) in each_db("oauth_client_auth").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, id, secret) = setup(&state, false).await;
        let input = exchange(&request(&http, &id, &session, false).await);
        for i in 0..21 {
            let res = send(&http, "/oauth/token", Some(&input), Some((&id, "wrong"))).await;
            if i < 20 {
                assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
            } else {
                assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
                assert!(res.headers().contains_key(header::RETRY_AFTER));
            }
        }
        let both = format!("{input}&client_id={id}&client_secret={secret}");
        assert_eq!(
            post(&http, &id, &secret, &both).await["error"],
            "invalid_client"
        );
        let issued = send(&http, "/oauth/token", Some(&both), None).await;
        assert_eq!(issued.status(), StatusCode::OK);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn only_offline_access_survives_sign_out() {
    for (state, temp) in each_db("oauth_offline").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, id, secret) = setup(&state, false).await;
        let first = request(&http, &id, &session, false).await;
        let online = post(&http, &id, &secret, &exchange(&first)).await;
        let second = request(&http, &id, &session, true).await;
        let offline = post(&http, &id, &secret, &exchange(&second)).await;
        sqlx::query("DELETE FROM tokens WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(!live(&state, &online).await);
        assert!(live(&state, &offline).await);
        for (tokens, allowed) in [(online, false), (offline, true)] {
            let refresh = tokens["refresh_token"].as_str().unwrap();
            let result = post(
                &http,
                &id,
                &secret,
                &format!("grant_type=refresh_token&refresh_token={refresh}"),
            )
            .await;
            assert_eq!(result.get("access_token").is_some(), allowed);
        }
        drop(http);
        temp.done(state).await;
    }
}

pub(in crate::api) async fn signed_in(state: &AppState) -> (Router, String, String, String, Value) {
    keys::initialize(state, None, None).await.unwrap();
    let (http, session, id, secret) = setup(state, false).await;
    let code = request(&http, &id, &session, false).await;
    let tokens = post(&http, &id, &secret, &exchange(&code)).await;
    assert_eq!(tokens["token_type"], "Bearer");
    (http, session, id, secret, tokens)
}

#[tokio::test]
async fn admin_needs_the_app_mark_and_the_control() {
    use crate::api::test_util::{
        identity::{call, register},
        site_sets,
    };
    for (state, temp) in each_db("oauth_admin_scope").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, owner, id, secret) = setup(&state, false).await;
        let member = register(&http, "bob").await;
        sqlx::query("UPDATE users SET is_site_admin=CASE WHEN username='alice' THEN 1 ELSE 0 END")
            .execute(&state.db)
            .await
            .unwrap();
        let mark = format!("/admin/applications/{id}/may_ask_admin");
        let edit = format!("/applications/{id}");
        let request = json!({"change":"add_scope","scope":"admin","optional":false});
        let list = "/admin/applications?q=read";
        assert_eq!(
            call(&http, "GET", list, &member, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&http, "POST", &mark, &member, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        let apps = ok_body(&http, "GET", list, &owner, Value::Null).await;
        assert_eq!(apps[0]["id"], id);
        assert_eq!(apps[0]["may_ask_admin"], false);
        assert!(
            !crate::api::Settings::cached(&state.db)
                .await
                .application_admin_scope
        );
        site_sets(&state, json!({"application_admin_scope":true})).await;
        assert_eq!(
            call(&http, "PATCH", &edit, &owner, request.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        site_sets(&state, json!({"application_admin_scope":false})).await;
        let review = format!("{edit}/admin_request");
        assert_eq!(
            call(&http, "POST", &mark, &owner, Value::Null).await.0,
            StatusCode::CONFLICT
        );
        ok_body(&http, "POST", &review, &owner, Value::Null).await;
        ok_body(&http, "POST", &mark, &owner, Value::Null).await;
        assert_eq!(
            call(&http, "PATCH", &edit, &owner, request.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        site_sets(&state, json!({"application_admin_scope":true})).await;
        ok_body(&http, "PATCH", &edit, &owner, request).await;
        let query = fields(&id).replace("friends", "admin");
        let mut first = None;
        for (session, wants, staff) in [
            (&member, true, false),
            (&owner, false, false),
            (&owner, true, true),
            (&owner, true, true),
        ] {
            let path = request_path(&send(&http, "/oauth/authorize", Some(&query), None).await);
            let screen = ok_body(&http, "GET", &path, session, Value::Null).await;
            assert_eq!(
                screen["optional_scopes"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("admin")),
                session == &owner
            );
            assert!(
                !screen["selected_scopes"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("admin"))
            );
            assert_eq!(screen["covered"], false);
            let path = format!("{path}/decision");
            let mut choice = json!({"approve":true,"scopes":["openid","profile"]});
            if wants {
                choice["scopes"] = json!(["openid", "profile", "admin"]);
            }
            if staff {
                assert_eq!(
                    call(&http, "POST", &path, session, choice.clone()).await.0,
                    StatusCode::UNAUTHORIZED
                );
                // The two approvals use the same session reauthentication budget.
                state.clock.advance(3);
                choice["reauth"] = json!({"password":"pw"});
            }
            let redirect = ok_body(&http, "POST", &path, session, choice).await;
            let target: Url = redirect["redirect_to"].as_str().unwrap().parse().unwrap();
            let tokens = post(&http, &id, &secret, &exchange(&parameter(&target, "code"))).await;
            assert_eq!(
                tokens["scope"],
                if staff {
                    "openid profile admin"
                } else {
                    "openid profile"
                }
            );
            let access = tokens["access_token"].as_str().unwrap();
            assert_eq!(
                call(&http, "GET", "/admin/overview", access, Value::Null)
                    .await
                    .0,
                if staff {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                }
            );
            assert_eq!(
                call(&http, "DELETE", &mark, access, Value::Null).await.0,
                StatusCode::FORBIDDEN
            );
            if !staff {
                continue;
            }
            if let Some(old) = first.as_deref() {
                assert_eq!(
                    call(&http, "GET", "/admin/overview", old, Value::Null)
                        .await
                        .0,
                    StatusCode::FORBIDDEN
                );
                site_sets(&state, json!({"application_admin_scope":false})).await;
            } else {
                ok_body(&http, "DELETE", &mark, &owner, Value::Null).await;
                first = Some(access.to_owned());
            }
            let denied = send(&http, "/oauth/authorize", Some(&query), None).await;
            let target: Url = denied.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(parameter(&target, "error"), "invalid_scope");
            let stored: Vec<String> = sqlx::query_scalar("SELECT scopes FROM grant_tokens")
                .fetch_all(&state.db)
                .await
                .unwrap();
            assert!(
                stored
                    .iter()
                    .all(|s| !s.split_ascii_whitespace().any(|p| p == "admin"))
            );
            assert_eq!(
                call(&http, "GET", "/admin/overview", access, Value::Null)
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
            ok_body(&http, "POST", &review, &owner, Value::Null).await;
            ok_body(&http, "POST", &mark, &owner, Value::Null).await;
            site_sets(&state, json!({"application_admin_scope":true})).await;
            let refresh = tokens["refresh_token"].as_str().unwrap();
            let data = format!("grant_type=refresh_token&refresh_token={refresh}");
            let renewed = post(&http, &id, &secret, &data).await;
            assert_eq!(renewed["scope"], "openid profile");
        }
        drop(http);
        temp.done(state).await;
    }
}
