use super::*;
use crate::api::{
    oauth::authorize::tests::{SITE, URI, json_response, pin, send, setup},
    test_util::{
        each_db, each_db_one_connection,
        identity::{call, enable_codes, ok_body},
        site_sets,
    },
};
use axum::Router;
use serde_json::{Value, json};

async fn begin(http: &Router) -> Value {
    let result = send(
        http,
        "/oauth/device_authorization",
        Some("client_id=rchat&scope=session"),
        None,
    )
    .await;
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(result.headers()[header::CACHE_CONTROL], "no-store");
    let codes = json_response(result).await;
    assert_eq!(codes["verification_uri"], format!("{SITE}/device/"));
    assert!(codes.get("verification_uri_complete").is_none());
    assert!(codes["device_code"].as_str().unwrap().starts_with("rcd_"));
    assert_eq!(codes["user_code"].as_str().unwrap().len(), 9);
    assert_eq!(codes["interval"], 5);
    assert_eq!(codes["expires_in"], 600);
    codes
}

async fn collect(http: &Router, codes: &Value, client: Option<(&str, &str)>) -> Value {
    let code = codes["device_code"].as_str().unwrap();
    let id = if client.is_none() {
        "&client_id=rchat"
    } else {
        ""
    };
    let input = format!("grant_type={GRANT_TYPE}&device_code={code}{id}");
    let result = send(http, "/oauth/token", Some(&input), client).await;
    assert_eq!(result.headers()[header::CACHE_CONTROL], "no-store");
    json_response(result).await
}

async fn decide(
    http: &Router,
    session: &str,
    codes: &Value,
    decision: Value,
) -> (StatusCode, Value) {
    call(
        http,
        "POST",
        "/oauth/device/decision",
        session,
        json!({"user_code":codes["user_code"],"decision":decision}),
    )
    .await
}

#[tokio::test]
async fn typed_sign_in_confirms_and_consumes_once_and_records_a_notice() {
    for (state, temp) in each_db_one_connection("device_sign_in").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let codes = begin(&http).await;
        let row: (String, String, Vec<u8>) =
            sqlx::query_as("SELECT id,lookup,data_sealed FROM auth_pending WHERE kind='device'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert!(row.0.starts_with("h:"));
        assert!(row.1.starts_with("u1:"));
        assert!(!String::from_utf8_lossy(&row.2).contains(codes["user_code"].as_str().unwrap()));
        let code = codes["user_code"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .replace('-', " ");
        let review = ok_body(
            &http,
            "POST",
            "/oauth/device",
            &session,
            json!({"user_code":code}),
        )
        .await;
        assert_eq!(review["user_code"], codes["user_code"]);
        assert_eq!(review["place"], "203.0.x.x");
        assert_eq!(review["reauthenticate"], true);
        assert!(review["application"].is_null());
        assert!(review.get("device_code").is_none());
        for proof in [Value::Null, json!({"fresh_session":true})] {
            let (status, _) = decide(
                &http,
                &session,
                &codes,
                json!({"approve":true,"reauth":proof}),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let yes = json!({"approve":true,"reauth":{"password":"pw"}});
        let (status, answer) = decide(&http, &session, &codes, yes.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            decide(&http, &session, &codes, yes).await.0,
            StatusCode::BAD_REQUEST
        );
        state.clock.advance(5);
        let tokens = collect(&http, &codes, None).await;
        assert_eq!(tokens["scope"], "session", "{tokens}");
        let token = tokens["access_token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        let profile = ok_body(&http, "GET", "/me", token, json!({})).await;
        assert_eq!(profile["username"], "alice");
        assert!(tokens.get("id_token").is_none());
        let (method,amr,notice):(String,String,i64)=sqlx::query_as("SELECT n.sign_in_method,n.amr,COUNT(*) OVER() FROM tokens t JOIN tokens n ON t.notice_id=n.session_id WHERE t.token=$1")
            .bind(db::secret_key(&session)).fetch_one(&state.db).await.unwrap();
        assert_eq!(
            (method.as_str(), amr.as_str(), notice),
            ("device", "pwd", 1)
        );
        assert_eq!(collect(&http, &codes, None).await["error"], "expired_token");
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pending_delays_increase_then_denial_expiry_and_signout_are_final() {
    for (state, temp) in each_db("device_poll").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let codes = begin(&http).await;
        state.clock.advance(5);
        assert_eq!(
            collect(&http, &codes, None).await["error"],
            "authorization_pending"
        );
        assert_eq!(collect(&http, &codes, None).await["error"], "slow_down");
        state.clock.advance(5);
        assert_eq!(collect(&http, &codes, None).await["error"], "slow_down");
        assert_eq!(
            decide(&http, &session, &codes, json!({"approve":false}))
                .await
                .0,
            StatusCode::OK
        );
        state.clock.advance(15);
        assert_eq!(collect(&http, &codes, None).await["error"], "access_denied");
        assert_eq!(collect(&http, &codes, None).await["error"], "expired_token");
        let expired = begin(&http).await;
        state.clock.advance(600);
        assert_eq!(
            collect(&http, &expired, None).await["error"],
            "expired_token"
        );
        let approved = begin(&http).await;
        assert_eq!(
            decide(
                &http,
                &session,
                &approved,
                json!({"approve":true,"reauth":{"password":"pw"}})
            )
            .await
            .0,
            StatusCode::OK
        );
        sqlx::query("DELETE FROM tokens WHERE token=$1")
            .bind(db::secret_key(&session))
            .execute(&state.db)
            .await
            .unwrap();
        state.clock.advance(5);
        assert_eq!(
            collect(&http, &approved, None).await["error"],
            "access_denied"
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn first_party_requires_two_kinds_when_codes_are_on_and_obeys_site_control() {
    for (state, temp) in each_db("device_factors").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let codes = begin(&http).await;
        site_sets(&state, json!({"device_sign_in":"not_admins"})).await;
        let (status, body) = call(
            &http,
            "POST",
            "/oauth/device",
            &session,
            json!({"user_code":codes["user_code"]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("admin"));
        site_sets(&state, json!({"device_sign_in":"on"})).await;
        let (_, recovery) = enable_codes(&state, "alice", session.clone()).await;
        let password = "a long enough password";
        assert_eq!(
            decide(
                &http,
                &session,
                &codes,
                json!({"approve":true,"reauth":{"password":password}})
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, body) = decide(
            &http,
            &session,
            &codes,
            json!({"approve":true,"reauth":{"password":password,"recovery_code":recovery[0]}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        state.clock.advance(5);
        let tokens = collect(&http, &codes, None).await;
        let amr: String = sqlx::query_scalar("SELECT amr FROM tokens WHERE token=$1")
            .bind(db::secret_key(tokens["access_token"].as_str().unwrap()))
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(amr.split(',').any(|s| s == "mfa"));
        site_sets(&state, json!({"device_sign_in":"off"})).await;
        let refused = send(
            &http,
            "/oauth/device_authorization",
            Some("client_id=rchat&scope=session"),
            None,
        )
        .await;
        assert_eq!(json_response(refused).await["error"], "access_denied");
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn wrong_codes_are_limited_and_live_codes_share_a_client_group_cap() {
    for (state, temp) in each_db("device_caps").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        for _ in 0..9 {
            begin(&http).await;
        }
        let codes = begin(&http).await;
        let blocked = send(
            &http,
            "/oauth/device_authorization",
            Some("client_id=rchat&scope=session"),
            None,
        )
        .await;
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(json_response(blocked).await["error"], "rate");
        let valid = json!({"user_code":codes["user_code"]});
        let review = |input| call(&http, "POST", "/oauth/device", &session, input);
        for _ in 0..11 {
            assert_eq!(review(valid.clone()).await.0, StatusCode::OK);
        }
        for _ in 0..10 {
            assert_eq!(
                review(json!({"user_code":"bogus"})).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(review(valid.clone()).await.0, StatusCode::TOO_MANY_REQUESTS);
        state.clock.advance(60);
        assert_eq!(review(valid).await.0, StatusCode::OK);
        state.clock.advance(540);
        begin(&http).await;
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn registered_device_application_checks_grant_type_scope_step_up_and_secret() {
    for (state, temp) in each_db("device_application").await {
        let state = pin(state);
        crate::api::oauth::keys::initialize(&state, None, None)
            .await
            .unwrap();
        let (http, session, old, old_secret) = setup(&state, false).await;
        let path = "/oauth/device_authorization";
        let unsupported = send(&http, path, Some("scope=openid"), Some((&old, &old_secret))).await;
        assert_eq!(
            json_response(unsupported).await["error"],
            "unauthorized_client"
        );
        let app=ok_body(&http,"POST","/applications",&session,json!({
            "kind":"oauth","name":"Command reader","redirect_uris":[URI],
            "scopes":["openid","profile","dms.read"],"grant_types":["device_code","refresh_token"]
        })).await;
        let id = app["client_id"].as_str().unwrap();
        let credentials = Some((id, app["client_secret"].as_str().unwrap()));
        for denied in ["admin", "encrypted.read", "encrypted.send"] {
            let result = send(
                &http,
                path,
                Some(&format!("scope=openid+{denied}")),
                credentials,
            )
            .await;
            assert_eq!(json_response(result).await["error"], "invalid_scope");
        }
        let codes =
            json_response(send(&http, path, Some("scope=openid+dms.read"), credentials).await)
                .await;
        let review = ok_body(
            &http,
            "POST",
            "/oauth/device",
            &session,
            json!({"user_code":codes["user_code"]}),
        )
        .await;
        assert_eq!(review["application"]["id"], id);
        let scopes = json!(["openid", "profile", "dms.read"]);
        let decision = json!({"approve":true,"scopes":scopes});
        assert_eq!(
            decide(&http, &session, &codes, decision).await.0,
            StatusCode::UNAUTHORIZED
        );
        let yes = json!({"approve":true,"scopes":scopes,"reauth":{"password":"pw"}});
        assert_eq!(decide(&http, &session, &codes, yes).await.0, StatusCode::OK);
        state.clock.advance(5);
        assert_eq!(
            collect(&http, &codes, Some((id, "bad"))).await["error"],
            "invalid_client"
        );
        let tokens = collect(&http, &codes, credentials).await;
        assert!(tokens["access_token"].as_str().unwrap().starts_with("rca_"));
        assert!(
            tokens["refresh_token"]
                .as_str()
                .unwrap()
                .starts_with("rcr_")
        );
        assert!(tokens["id_token"].is_string());
        assert_eq!(
            collect(&http, &codes, credentials).await["error"],
            "expired_token"
        );
        drop(http);
        temp.done(state).await;
    }
}
