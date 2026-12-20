use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tower_service::Service;

use super::*;
use crate::api::test_util::each_db;
use crate::config::Roles;
use crate::server::client_ip::{ClientIp, ProxyTrust};

const AT: i64 = 1_800_000_000;
const REMOTE: &str = "203.0.113.51:8080";

struct Browser {
    router: Router,
}

impl Browser {
    fn new(state: &AppState) -> Self {
        Self {
            router: crate::api::routes(
                state.clone(),
                &Roles::ALL,
                ClientIp(ProxyTrust::default()),
                None,
            )
            .with_state(state.clone()),
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Value,
        peer: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .extension(ConnectInfo(peer.parse::<SocketAddr>().expect("peer")));
        if !token.is_empty() {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = if body.is_null() {
            req.body(Body::empty())
        } else {
            req.header("content-type", "application/json")
                .body(Body::from(body.to_string()))
        }
        .expect("request");
        let res = self.router.clone().call(req).await.expect("route");
        let code = res.status();
        if code == StatusCode::OK && method == "GET" && path.starts_with("/me/sessions") {
            assert_eq!(
                res.headers()
                    .get(header::CACHE_CONTROL)
                    .expect("private response"),
                "no-store"
            );
        }
        let bytes = to_bytes(res.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (code, body)
    }

    async fn ok(&self, method: &str, path: &str, token: &str, data: Value) -> Value {
        let (status, body) = self.call(method, path, token, data, REMOTE, &[]).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {}", body["error"]);
        body
    }

    async fn signin(
        &self,
        register: bool,
        name: &str,
        addr: &str,
        headers: &[(&str, &str)],
    ) -> String {
        let path = if register {
            "/auth/register"
        } else {
            "/auth/login"
        };
        let (code, body) = self
            .call(
                "POST",
                path,
                "",
                json!({"username":name,"password":"pw","avatar_kind":"identicon"}),
                addr,
                headers,
            )
            .await;
        assert_eq!(code, StatusCode::OK, "{path}: {}", body["error"]);
        body["token"].as_str().expect("bearer").into()
    }
}

#[tokio::test]
async fn signed_in_clients_manage_their_own_sessions_and_notices() {
    for (state, temp) in each_db("session_actions").await {
        let state = state.with_clock(crate::clock::Clock::fixed(AT));
        let web = Browser::new(&state);
        let alice = web
            .signin(
                true,
                "alice",
                REMOTE,
                &[(
                    "user-agent",
                    "Mozilla/5.0 (X11; Linux x86_64) Firefox/139.0",
                )],
            )
            .await;
        let eve = web.signin(true, "eve", REMOTE, &[]).await;
        state.clock.advance(5);
        let second = web
            .signin(
                false,
                "alice",
                "[2001:db8:3:4::17]:5500",
                &[("x-rchat-client", "ios")],
            )
            .await;
        sqlx::query("UPDATE tokens SET amr = 'mfa,otp,pwd' WHERE token = $1")
            .bind(secret_key(&second))
            .execute(&state.db)
            .await
            .expect("second proof");
        let list = web.ok("GET", "/me/sessions", &alice, Value::Null).await;
        let rows = list["sessions"].as_array().expect("sessions");
        assert_eq!(rows.len(), 2);
        let id = rows[1]["id"].as_str().expect("handle");
        assert_eq!(rows[0]["current"], true);
        assert_eq!(rows[0]["client"], "Firefox on Linux");
        assert_eq!(rows[1]["current"], false);
        assert_eq!(rows[1]["client"], "iOS app");
        assert_eq!(rows[1]["method"], "password");
        assert_eq!(rows[0]["two_factor"], false);
        assert_eq!(rows[1]["two_factor"], true);
        assert!(rows[1].get("amr").is_none());
        assert_eq!(rows[1]["first_address"], "2001:db8:3:4::17");
        assert_eq!(rows[1]["last_location"], Value::Null);
        let text = list.to_string();
        for credential in [&alice, &second, &secret_key(&alice), &secret_key(&second)] {
            assert!(!text.contains(credential));
        }
        assert_eq!(list["notice"]["client"], "iOS app");
        assert_eq!(
            web.ok("GET", "/me/sessions/notice", &second, Value::Null)
                .await["notice"],
            Value::Null
        );
        assert_eq!(
            web.ok("GET", "/me/sessions", &eve, Value::Null).await["sessions"]
                .as_array()
                .expect("eve")
                .len(),
            1
        );
        let path = format!("/me/sessions/{id}");
        let proof = json!({"reauth":{"password":"pw"}});
        assert_eq!(
            web.call("DELETE", &path, &eve, proof.clone(), REMOTE, &[])
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            web.call("DELETE", &path, &alice, json!({}), REMOTE, &[])
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            web.call(
                "DELETE",
                &path,
                &alice,
                json!({"reauth":{"fresh_session":true}}),
                REMOTE,
                &[]
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        state.clock.advance(5);
        let third = web
            .signin(false, "alice", REMOTE, &[("x-rchat-client", "cli")])
            .await;
        web.ok(
            "POST",
            "/me/sessions/notice/dismiss",
            &alice,
            json!({"id":list["notice"]["id"]}),
        )
        .await;
        let latest = web
            .ok("GET", "/me/sessions/notice", &alice, Value::Null)
            .await["notice"]
            .clone();
        assert_eq!(latest["client"], "CLI");
        web.ok(
            "POST",
            "/me/sessions/notice/dismiss",
            &alice,
            json!({"id":latest["id"]}),
        )
        .await;
        assert_eq!(
            web.ok("GET", "/me/sessions/notice", &alice, Value::Null)
                .await["notice"],
            Value::Null
        );
        web.ok("DELETE", &path, &alice, proof.clone()).await;
        assert_eq!(
            web.call("GET", "/me/sessions", &second, Value::Null, REMOTE, &[])
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        state.clock.advance(5);
        web.ok("POST", "/me/sessions/sign_out_others", &alice, proof)
            .await;
        assert_eq!(
            web.call("GET", "/me/sessions", &third, Value::Null, REMOTE, &[])
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let list = web.ok("GET", "/me/sessions", &alice, Value::Null).await;
        assert_eq!(list["sessions"].as_array().expect("mine").len(), 1);
        let current = list["sessions"][0]["id"].as_str().expect("current");
        web.ok(
            "DELETE",
            &format!("/me/sessions/{current}"),
            &alice,
            json!({}),
        )
        .await;
        assert_eq!(
            web.call("GET", "/me/sessions", &alice, Value::Null, REMOTE, &[])
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            web.ok("GET", "/me/sessions", &eve, Value::Null).await["sessions"][0]["current"],
            true
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn session_addresses_follow_site_retention_and_ten_minutes_of_foreground_use() {
    for (state, temp) in each_db("session_address").await {
        let state = state.with_clock(crate::clock::Clock::fixed(AT));
        let web = Browser::new(&state);
        let token = web
            .signin(
                true,
                "maple",
                REMOTE,
                &[("x-forwarded-for", "198.51.100.99")],
            )
            .await;
        let page = |ip: &'static str, background| {
            let web = &web;
            let token = &token;
            async move {
                let headers = if background {
                    vec![("x-background", "1")]
                } else {
                    vec![]
                };
                let (code, body) = web
                    .call("GET", "/me/sessions", token, Value::Null, ip, &headers)
                    .await;
                assert_eq!(code, StatusCode::OK);
                body["sessions"][0].clone()
            }
        };
        state.clock.advance(599);
        let ipv6 = "[2001:db8:4:abcd:1234::9]:8811";
        let before = page(ipv6, false).await;
        assert_eq!(before["first_address"], "203.0.113.51");
        assert_eq!(before["last_address"], "203.0.113.51");
        state.clock.advance(1);
        assert_eq!(page(ipv6, true).await["last_address"], "203.0.113.51");
        assert_eq!(
            page(ipv6, false).await["last_address"],
            "2001:db8:4:abcd:1234::9"
        );
        web.ok(
            "PATCH",
            "/admin/settings",
            &token,
            json!({"session_addresses":"truncated"}),
        )
        .await;
        let reduced = page(ipv6, false).await;
        assert_eq!(reduced["first_address"], "203.0.113.0/24");
        assert_eq!(reduced["last_address"], "2001:db8:4::/48");
        let masked = web
            .signin(true, "water", "[::ffff:198.51.100.52]:8812", &[])
            .await;
        let masked = web.ok("GET", "/me/sessions", &masked, Value::Null).await;
        assert_eq!(masked["sessions"][0]["first_address"], "198.51.100.0/24");
        assert_eq!(masked["sessions"][0]["last_address"], "198.51.100.0/24");
        let raw:i64=sqlx::query_scalar("SELECT COUNT(*) FROM tokens WHERE first_address IS NOT NULL OR last_address IS NOT NULL").fetch_one(&state.db).await.expect("stored");
        assert_eq!(raw, 0);
        web.ok(
            "PATCH",
            "/admin/settings",
            &token,
            json!({"session_addresses":"off"}),
        )
        .await;
        state.clock.advance(700);
        let private = page(ipv6, false).await;
        assert_eq!(
            (
                private["first_address"].clone(),
                private["last_address"].clone()
            ),
            (Value::Null, Value::Null)
        );
        let hidden = web.signin(true, "forest", REMOTE, &[]).await;
        let hidden_page = web.ok("GET", "/me/sessions", &hidden, Value::Null).await;
        assert!(hidden_page["sessions"][0]["first_address"].is_null());
        assert!(hidden_page["sessions"][0]["last_address"].is_null());
        let empty:i64=sqlx::query_scalar("SELECT COUNT(*) FROM tokens WHERE first_network IS NOT NULL OR last_network IS NOT NULL OR address_at IS NOT NULL").fetch_one(&state.db).await.expect("empty");
        assert_eq!(empty, 0);
        web.ok(
            "PATCH",
            "/admin/settings",
            &token,
            json!({"session_addresses":"full"}),
        )
        .await;
        let resumed = page(ipv6, false).await;
        assert_eq!(resumed["first_address"], Value::Null);
        assert_eq!(resumed["last_address"], "2001:db8:4:abcd:1234::9");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pages_use_opaque_handles_for_legacy_tokens_and_stable_activity_ties() {
    for (state, temp) in each_db("sessions_page").await {
        let web = Browser::new(&state);
        let holder = web.signin(true, "talia", REMOTE, &[]).await;
        let at = state.clock.unix();
        let mut tx = state.db.begin().await.expect("begin");
        for n in 0..59 {
            sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'talia',$2)")
                .bind(secret_key(&format!("legacy{n}")))
                .bind(at + 5)
                .execute(&mut *tx)
                .await
                .expect("legacy");
        }
        tx.commit().await.expect("commit");
        let first = web.ok("GET", "/me/sessions", &holder, Value::Null).await;
        let rows = first["sessions"].as_array().expect("first");
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0]["current"], true);
        assert_eq!(rows[1]["client"], "Unknown client");
        assert_eq!(rows[1]["method"], "unknown");
        assert_eq!(rows[1]["first_address"], Value::Null);
        let next = format!(
            "/me/sessions?cursor={}",
            first["next_cursor"].as_str().expect("cursor")
        );
        let second = web.ok("GET", &next, &holder, Value::Null).await;
        let rest = second["sessions"].as_array().expect("rest");
        assert_eq!(rest.len(), 10);
        assert!(second["next_cursor"].is_null());
        let ids: std::collections::HashSet<_> = rows
            .iter()
            .chain(rest)
            .map(|row| row["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids.len(), 60);
        assert_eq!(
            web.call(
                "GET",
                "/me/sessions?cursor=bad",
                &holder,
                Value::Null,
                REMOTE,
                &[]
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        let legacy = web.ok("GET", "/me/sessions", "legacy0", Value::Null).await;
        assert_eq!(legacy["sessions"][0]["current"], true);
        temp.done(state).await;
    }
}
