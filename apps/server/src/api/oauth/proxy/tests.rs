use super::*;
use crate::api::{
    applications::proxy::Config,
    oauth::authorize::tests::{pin, request_path, setup},
    test_util::{each_db_one_connection, identity::ok_body},
};
use axum::{Router, body::Body, extract::ConnectInfo, http::Request};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tower_service::Service;

const WIKI: &str = "wiki.sites.example";
const LIST: &str = "/admin/proxy_applications";

async fn get(http: &Router, path: &str, host: &str, token: &str, peer: &str) -> Response {
    let request = Request::builder()
        .uri(path)
        .header("host", host)
        .header("cookie", token)
        .header("x-forwarded-method", "GET")
        .header("x-forwarded-host", WIKI)
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-uri", "/pages")
        .header("x-original-method", "GET")
        .header("x-original-url", "https://wiki.sites.example/pages")
        .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()))
        .body(Body::empty())
        .unwrap();
    http.clone().call(request).await.unwrap()
}

fn first_cookie(response: &Response, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|h| h.to_str().unwrap())
        .find(|s| s.starts_with(name))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn check_login_callback_and_grant_removal() {
    for (state, temp) in each_db_one_connection("proxy_flow").await {
        let mut state = pin(state);
        let peer = "192.0.2.10:8080";
        state.proxy = Arc::new(Config::parse(Some(".sites.example"), Some("192.0.2.10")).unwrap());
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, _, _) = setup(&state, false).await;
        let http = http.merge(crate::api::instance::proxy_checks().with_state(state.clone()));
        sqlx::query("UPDATE users SET is_site_admin=1 WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        let site = ok_body(
            &http,
            "POST",
            LIST,
            &session,
            json!({"name":"Wiki","hosts":[WIKI]}),
        )
        .await;
        let id = site["id"].as_str().unwrap();
        ok_body(
            &http,
            "POST",
            &format!("{LIST}/{id}/test"),
            &session,
            Value::Null,
        )
        .await;
        let check = format!("{PREFIX}auth/caddy?application={id}");
        let backend = "rchat:3000";
        assert_eq!(
            get(&http, &check, backend, "", "192.0.2.11:80")
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&http, &check, WIKI, "", peer).await.status(),
            StatusCode::FORBIDDEN
        );
        let nginx = get(&http, &check.replace("caddy", "nginx"), backend, "", peer).await;
        assert_eq!(nginx.status(), StatusCode::UNAUTHORIZED);
        let login = get(&http, &check, backend, "", peer).await;
        assert_eq!(login.status(), StatusCode::FOUND);
        assert_eq!(
            nginx.headers()[header::LOCATION],
            login.headers()[header::LOCATION]
        );
        let start = Url::parse(login.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let consent = get(&http, &start[url::Position::BeforePath..], WIKI, "", peer).await;
        let flow = first_cookie(&consent, forward::FLOW_COOKIE);
        let path = request_path(&consent);
        let card = ok_body(&http, "GET", &path, &session, Value::Null).await;
        assert_eq!(card["application"]["name"], "Wiki");
        assert_eq!(card["application"]["owners"], json!([]));
        assert!(!card["application"]["run_by"].as_str().unwrap().is_empty());
        assert_eq!(card["application"]["run_with"], Value::Null);
        let approved = ok_body(
            &http,
            "POST",
            &format!("{path}/decision"),
            &session,
            json!({"approve":true,"scopes":["openid","profile"]}),
        )
        .await;
        let callback = Url::parse(approved["redirect_to"].as_str().unwrap()).unwrap();
        let uri = &callback[url::Position::BeforePath..];
        assert_eq!(
            get(&http, uri, WIKI, "", peer).await.status(),
            StatusCode::FORBIDDEN
        );
        let done = get(&http, uri, WIKI, &flow, peer).await;
        assert_eq!(done.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            done.headers()[header::LOCATION],
            "https://wiki.sites.example/pages"
        );
        let cookie = first_cookie(&done, &format!("__Host-rchat_proxy_{id}="));
        assert_eq!(
            get(&http, uri, WIKI, &flow, peer).await.status(),
            StatusCode::BAD_REQUEST
        );
        let other_name = cookie.trim_start_matches("__Host-");
        for wrong in [other_name.to_owned(), format!("{cookie}; {cookie}")] {
            assert_eq!(
                get(&http, &check, backend, &wrong, peer).await.status(),
                StatusCode::FOUND
            );
        }
        let both = format!("{other_name}; {cookie}");
        assert_eq!(
            get(&http, &check, backend, &both, peer).await.status(),
            StatusCode::OK
        );
        let stale = codes::new_secret(SecretKind::Proxy);
        let mixed = format!("__Host-rchat_proxy_{id}={stale}; {other_name}");
        assert_eq!(
            get(&http, &check, backend, &mixed, peer).await.status(),
            StatusCode::FOUND
        );
        let mut policy = Site::at(&state, WIKI).await.unwrap().unwrap().settings;
        for domain in [Some("sites.example"), None] {
            policy.cookie_domain = domain.map(str::to_owned);
            sqlx::query("UPDATE applications SET proxy=$1 WHERE id=$2")
                .bind(serde_json::to_string(&policy).unwrap())
                .bind(id)
                .execute(&state.db)
                .await
                .unwrap();
            for header in [other_name, &mixed] {
                let response = get(&http, &check, backend, header, peer).await;
                assert_eq!(
                    response.status(),
                    if domain.is_some() {
                        StatusCode::OK
                    } else {
                        StatusCode::FOUND
                    }
                );
            }
        }
        // A long-lived proxy session does not use grant tokens. The weekly
        // grant-token sweep must leave its session (and cookie) intact.
        sqlx::query("UPDATE grant_sessions SET created_at=$1")
            .bind(state.clock.unix() - 8 * 86_400)
            .execute(&state.db)
            .await
            .unwrap();
        crate::db::sweep_stale_at(&state.db, &state.limits, state.clock.unix())
            .await
            .unwrap();
        for kind in ["nginx", "caddy", "traefik", "envoy"] {
            let access = get(&http, &check.replace("caddy", kind), backend, &cookie, peer).await;
            assert_eq!(access.status(), StatusCode::OK);
            assert_eq!(access.headers()["x-rchat-user"], "alice");
            let snapshot = keys::current(&state).await.unwrap();
            let jwt = jose::verify_compact(
                &snapshot.public,
                access.headers()["x-rchat-assertion"].to_str().unwrap(),
                jose::TYP_PROXY,
            )
            .unwrap();
            let claims: Value = serde_json::from_slice(&jwt.payload).unwrap();
            assert_eq!(claims["aud"], id);
            assert_eq!(claims["exp"], state.clock.unix() + 60);
        }
        let grants = ok_body(&http, "GET", "/me/grants", &session, Value::Null).await;
        assert_eq!(grants[0]["devices"], 1);
        assert_eq!(grants[0]["application"]["owners"], json!([]));
        assert_eq!(
            grants[0]["application"]["run_by"],
            card["application"]["run_by"]
        );
        let grant = grants[0]["id"].as_i64().unwrap();
        ok_body(
            &http,
            "DELETE",
            &format!("/me/grants/{grant}"),
            &session,
            Value::Null,
        )
        .await;
        assert_eq!(
            get(&http, &check, backend, &cookie, peer).await.status(),
            StatusCode::FOUND
        );
        drop(temp);
    }
}
