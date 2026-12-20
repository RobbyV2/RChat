use super::*;
use crate::api::{
    oauth::{
        authorize::tests::{SITE, json_response, pin, send},
        token::tests::signed_in,
    },
    test_util::{each_db, each_db_one_connection},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use tower_service::Service;

async fn get(http: &Router, token: &str) -> Response {
    http.clone()
        .call(
            Request::get("/oauth/userinfo")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::ORIGIN, "https://rp.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn userinfo_scopes() {
    for (state, temp) in each_db_one_connection("userinfo_scopes").await {
        let state = pin(state);
        let (http, session, _, _, tokens) = signed_in(&state).await;
        let http = http.layer(crate::server::cors_layer());
        let access = tokens["access_token"].as_str().unwrap();
        let response = get(&http, access).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://rp.example"
        );
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
                .is_none()
        );
        let claims = json_response(response).await;
        assert_eq!(claims["preferred_username"], "alice");
        assert_eq!(claims["rchat_instance"], "chat.example");
        let sub = claims["sub"].as_str().unwrap();
        assert_ne!(sub, "alice");
        assert_eq!(claims.as_object().unwrap().len(), 6);
        for name in [
            "is_site_admin",
            "nonce",
            "amr",
            "auth_time",
            "sid",
            "email",
            "groups",
            "rchat_servers",
        ] {
            assert!(claims.get(name).is_none());
        }
        let form = format!("access_token={access}");
        assert_eq!(
            claims,
            json_response(send(&http, "/oauth/userinfo", Some(&form), None).await).await
        );
        let twice = format!("{form}&{form}");
        assert_eq!(
            send(&http, "/oauth/userinfo", Some(&twice), None)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        for bad in [
            session.as_str(),
            tokens["refresh_token"].as_str().unwrap(),
            "unknown",
        ] {
            let res = get(&http, bad).await;
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                res.headers()[header::WWW_AUTHENTICATE],
                r#"Bearer error="invalid_token""#
            );
        }
        sqlx::query("UPDATE grants SET scopes='openid' WHERE kind='application'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            json_response(get(&http, access).await).await,
            json!({"sub":sub})
        );
        sqlx::query("UPDATE grants SET scopes='friends' WHERE kind='application'")
            .execute(&state.db)
            .await
            .unwrap();
        let res = get(&http, access).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(json_response(res).await["error"], "insufficient_scope");
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn avatar_urls_unguessable() {
    for (state, temp) in each_db("oauth_avatar").await {
        let state = pin(state);
        let (http, _, _, _, tokens) = signed_in(&state).await;
        let access = tokens["access_token"].as_str().unwrap();
        let claims = json_response(get(&http, access).await).await;
        let path = claims["picture"]
            .as_str()
            .unwrap()
            .strip_prefix(SITE)
            .unwrap();
        let key = path
            .strip_prefix("/api/v1/avatars/")
            .unwrap()
            .split_once(".png?v=")
            .unwrap()
            .0;
        assert_eq!(key.len(), 22);
        assert!(!path.contains("alice"));
        let photo = send(&http, path, None, None).await;
        assert_eq!(photo.status(), StatusCode::OK);
        assert_eq!(photo.headers()[header::CONTENT_TYPE], "image/png");
        let bytes = to_bytes(photo.into_body(), 256 * 1024).await.unwrap();
        assert_eq!(brand::png_size(&bytes), Some((128, 128)));
        for bad in [
            path.replace(key, "alice"),
            path.replace(key, "0000000000000000000000"),
            path.replace(".png", ".svg"),
        ] {
            assert_eq!(
                send(&http, &bad, None, None).await.status(),
                StatusCode::NOT_FOUND
            );
        }
        for statement in [
            "UPDATE grants SET scopes='openid'",
            "UPDATE grants SET scopes='openid profile',revoked_at=1",
        ] {
            sqlx::query(statement).execute(&state.db).await.unwrap();
            assert_eq!(
                send(&http, path, None, None).await.status(),
                StatusCode::NOT_FOUND
            );
        }
        drop(http);
        temp.done(state).await;
    }
}
