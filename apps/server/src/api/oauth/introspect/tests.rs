use super::*;
use crate::api::{
    oauth::{
        authorize::tests::{SITE, URI, json_response, pin, send},
        token::tests::signed_in,
    },
    test_util::{each_db_one_connection, identity::ok_body},
};
use axum::{Router, http::header};

async fn read(http: &Router, id: &str, secret: &str, token: &str) -> Value {
    let request = format!("token={token}&token_type_hint=other");
    let response = send(
        http,
        "/oauth/introspect",
        Some(&request),
        Some((id, secret)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    json_response(response).await
}

async fn remove(http: &Router, id: &str, secret: &str, token: &str) {
    let request = format!("token={token}");
    let response = send(http, "/oauth/revoke", Some(&request), Some((id, secret))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn introspect_only_own_tokens() {
    for (state, temp) in each_db_one_connection("oauth_introspection").await {
        let state = pin(state);
        let (http, session, id, secret, tokens) = signed_in(&state).await;
        let access = tokens["access_token"].as_str().unwrap();
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let app = ok_body(
            &http,
            "POST",
            "/applications",
            &session,
            json!({"kind":"oauth","name":"Another reader","redirect_uris":[URI]}),
        )
        .await;
        let other = app["client_id"].as_str().unwrap();
        let other_secret = app["client_secret"].as_str().unwrap();
        let inactive = json!({"active":false});
        let active = read(&http, &id, &secret, access).await;
        assert_eq!(active["active"], true);
        assert_eq!(active["client_id"], id);
        assert_eq!(active["iss"], SITE);
        assert_eq!(active["username"], "alice");
        assert_eq!(active["scope"], tokens["scope"]);
        assert_eq!(active["token_type"], "Bearer");
        assert!(active.get("is_site_admin").is_none());
        assert!(active.get("uid").is_none());
        let renewed = read(&http, &id, &secret, refresh).await;
        assert_eq!(renewed["token_type"], "refresh_token");
        assert_eq!(active["sid"], renewed["sid"]);
        assert_eq!(active["sub"], renewed["sub"]);
        for token in [access, refresh, &session, "unknown"] {
            assert_eq!(read(&http, other, other_secret, token).await, inactive);
            remove(&http, other, other_secret, token).await;
        }
        assert_eq!(read(&http, &id, &secret, access).await, active);
        sqlx::query("UPDATE grants SET scopes='openid'")
            .execute(&state.db)
            .await
            .unwrap();
        let narrowed = read(&http, &id, &secret, access).await;
        assert_eq!(narrowed["scope"], "openid");
        assert!(narrowed.get("username").is_none());
        state.clock.advance(3600);
        assert_eq!(read(&http, &id, &secret, access).await, inactive);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn revoke_family_and_unknown_200() {
    for (state, temp) in each_db_one_connection("oauth_revocation").await {
        let state = pin(state);
        let (http, session, id, secret, tokens) = signed_in(&state).await;
        let access = tokens["access_token"].as_str().unwrap();
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let inactive = json!({"active":false});
        for token in ["unknown", &session, access, access] {
            remove(&http, &id, &secret, token).await;
        }
        assert_eq!(read(&http, &id, &secret, access).await, inactive);
        assert_eq!(read(&http, &id, &secret, refresh).await["active"], true);
        let change = format!("grant_type=refresh_token&refresh_token={refresh}");
        let response = send(&http, "/oauth/token", Some(&change), Some((&id, &secret))).await;
        let pair = json_response(response).await;
        let current = pair["refresh_token"].as_str().unwrap();
        let child = pair["access_token"].as_str().unwrap();
        assert_eq!(read(&http, &id, &secret, refresh).await, inactive);
        assert_eq!(read(&http, &id, &secret, child).await["active"], true);
        remove(&http, &id, &secret, current).await;
        for token in [refresh, current, access, child] {
            assert_eq!(read(&http, &id, &secret, token).await, inactive);
        }
        drop(http);
        temp.done(state).await;
    }
}
