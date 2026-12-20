use super::*;
use crate::api::{
    oauth::authorize::tests::{URI, json_response, pin, setup},
    test_util::{each_db_one_connection, identity::ok_body, site_sets},
};
use axum::{Router, body::Body, extract::ConnectInfo, http::Request};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tower_service::Service;

async fn submit(http: &Router, token: &str, data: Value) -> Response {
    let mut req = Request::builder()
        .uri("/oauth/register")
        .method("POST")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(
            "203.0.113.43:8080".parse::<SocketAddr>().unwrap(),
        ));
    if !token.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    http.clone()
        .call(req.body(Body::from(data.to_string())).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn register_needs_register_apps() {
    for (state, temp) in each_db_one_connection("register_client").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let data = json!({"client_name":"Recipe journal","redirect_uris":[URI],"scope":"friends"});
        for token in ["", &session] {
            assert_eq!(
                submit(&http, token, data.clone()).await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
        let issued = ok_body(
            &http,
            "POST",
            "/me/tokens",
            &session,
            json!({
                "name":"Build script","level":"read","days":7,"reauth":{"password":"pw"}
            }),
        )
        .await;
        let token = issued["secret"].as_str().unwrap();
        let grant = issued["token"]["id"].as_i64().unwrap();
        assert_eq!(
            submit(&http, token, data.clone()).await.status(),
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE grants SET register_apps=1 WHERE id=$1")
            .bind(grant)
            .execute(&state.db)
            .await
            .unwrap();
        let invalid = submit(
            &http,
            token,
            json!({"client_name":"Recipe journal","redirect_uris":["http://example.org/"]}),
        )
        .await;
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            json_response(invalid).await["error"],
            "invalid_redirect_uri"
        );
        let res = submit(&http, token, data.clone()).await;
        assert_eq!(res.status(), StatusCode::CREATED);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(res.headers()[header::PRAGMA], "no-cache");
        let made = json_response(res).await;
        assert_eq!(made["client_secret_expires_at"], 0);
        assert!(made["client_secret"].is_string());
        assert_eq!(made["client_id_issued_at"], state.clock.unix());
        assert_eq!(made["token_endpoint_auth_method"], "client_secret_basic");
        assert_eq!(made["grant_types"], json!(["authorization_code"]));
        let id = made["client_id"].as_str().unwrap();
        let app = ok_body(
            &http,
            "GET",
            &format!("/applications/{id}"),
            &session,
            Value::Null,
        )
        .await;
        assert_eq!(app["application"]["role"], "owner");
        assert_eq!(app["settings"]["name"], made["client_name"]);
        for permission in ["openid", "profile", "friends"] {
            assert!(
                made["scope"]
                    .as_str()
                    .unwrap()
                    .split_ascii_whitespace()
                    .any(|p| p == permission)
            );
        }
        assert_eq!(
            submit(&http, token, data.clone()).await.status(),
            StatusCode::BAD_REQUEST
        );
        let public=submit(&http,token,json!({"client_name":"Book club","redirect_uris":[URI],"token_endpoint_auth_method":"none"})).await;
        assert_eq!(public.status(), StatusCode::CREATED);
        let public = json_response(public).await;
        assert!(
            public.get("client_secret").is_none()
                && public.get("client_secret_expires_at").is_none()
        );
        let caller = crate::api::oauth::principal::resolve(
            &state,
            token,
            rchat_identity::codes::SecretKind::Personal,
        )
        .await
        .unwrap()
        .unwrap();
        sqlx::query("UPDATE grants SET revoked_at=1 WHERE id=$1")
            .bind(grant)
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            submit(&http, token, data.clone()).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let (settings, _) = serde_json::from_value::<RegistrationRequest>(
            json!({"client_name":"Already ended","redirect_uris":[URI]}),
        )
        .unwrap()
        .settings()
        .unwrap();
        assert!(
            matches!(applications::register_personal(&state,&caller,settings).await,Err(err) if err.status()==StatusCode::UNAUTHORIZED)
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn registration_policy_and_account_quota_apply_to_personal_tokens() {
    for (state, temp) in each_db_one_connection("registration_limit").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let issued = ok_body(
            &http,
            "POST",
            "/me/tokens",
            &session,
            json!({
                "name":"Build script","register_apps":true,"days":7,"reauth":{"password":"pw"}
            }),
        )
        .await;
        let token = issued["secret"].as_str().unwrap();
        site_sets(&state, json!({"application_registration":"nobody"})).await;
        let data = json!({"client_name":"Maps","redirect_uris":[URI]});
        assert_eq!(
            submit(&http, token, data.clone()).await.status(),
            StatusCode::NOT_FOUND
        );
        site_sets(&state, json!({"application_registration":"everyone"})).await;
        for name in ["Maps", "Gardening", "Meals", "Chores"] {
            let res = submit(
                &http,
                token,
                json!({"client_name":name,"redirect_uris":[URI]}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::CREATED);
        }
        let res = submit(
            &http,
            token,
            json!({"client_name":"Over limit","redirect_uris":[URI]}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        drop(http);
        temp.done(state).await;
    }
}
