use crate::api::SettingsExt as _;
use std::net::SocketAddr;

use axum::http::StatusCode;
use rchat_identity::totp;
use serde_json::{Value, json};

use crate::api::Settings;
use crate::api::reauth::Session;
use crate::api::test_util::each_db;
use crate::api::two_factor::{self, TotpConfirm, notices::Alert};
use crate::clock::Clock;
use crate::config::Roles;
use crate::db::{NewUser, get_user, secret_key};
use crate::server::client_ip::{ClientIp, ProxyTrust};
use crate::state::AppState;
use crate::ws::WsEvent;

const T: i64 = 1_800_000_000;
const PASSWORD: &str = "a long enough password";

async fn setup(state: &AppState) -> Session {
    let hash = crate::api::auth::hash_password(PASSWORD)
        .await
        .expect("hash");
    for name in ["root", "alice", "bob", "chris"] {
        NewUser::plain(name)
            .hash(&hash)
            .admin(name == "root")
            .at(1)
            .add(&state.db)
            .await;
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, $3)")
            .bind(secret_key(&format!("{name}-token")))
            .bind(name)
            .bind(T)
            .execute(&state.db)
            .await
            .expect("token");
    }
    Session {
        user: get_user(&state.db, "root").await.unwrap().unwrap(),
        token: "root-token".into(),
        created_at: T,
    }
}

async fn set(state: &AppState, key: &str, value: &str) {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key).bind(value).execute(&state.db).await.expect("setting");
    Settings::forget(&state.db);
}

struct Api {
    url: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Api {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Api {
    async fn serve(state: &AppState) -> Self {
        let trust = ProxyTrust::from_config(false, Some("127.0.0.1")).unwrap();
        let app = crate::api::routes(state.clone(), &Roles::ALL, ClientIp(trust), None)
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/admin", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            url,
            client: reqwest::Client::new(),
            server,
        }
    }

    async fn call(
        &self,
        name: &str,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let url = format!("{}/{path}", self.url);
        let req = match body {
            None => self.client.get(url),
            Some(value) => self
                .client
                .post(url)
                .header("content-type", "application/json")
                .body(value.to_string()),
        };
        let res = req
            .bearer_auth(format!("{name}-token"))
            .send()
            .await
            .unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, expected, "{name} {path} {text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn get(&self, path: &str) -> Value {
        self.call("root", path, None, StatusCode::OK).await
    }
}

#[tokio::test]
async fn protection_counts_match_filtered_pages_without_starting_grace() {
    for (state, temp) in each_db("admin_counts").await {
        let state = state.with_clock(Clock::fixed(T));
        setup(&state).await;
        for sql in [
            "UPDATE users SET totp_at = 10, recovery_pub = 'secret-phrase', recovery_set_at = 11 WHERE username = 'root'",
            "INSERT INTO trusted_devices(id, uid, key, label, created_at, expires_at) SELECT 'd', uid, 'secret-device', 'phone', 1, 2000000000 FROM users WHERE username = 'root'",
            "INSERT INTO protection_grace(uid, key, required_since) SELECT uid, 'totp', 1 FROM users WHERE username = 'alice'",
            "INSERT INTO temp_passwords(username, issued_at, expires_at) VALUES('bob', 1, 2)",
        ] {
            sqlx::query(sql).execute(&state.db).await.expect(sql);
        }
        set(&state, "protection_totp", "everyone").await;
        set(&state, "protection_backup_phrase", "admins").await;
        let api = Api::serve(&state).await;
        api.call("chris", "protections", None, StatusCode::NOT_FOUND)
            .await;
        let summary = api.get("protections").await;
        assert_eq!(summary["no_usable_admin"], false);
        let keys = summary["keys"].as_array().unwrap();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0]["overdue"], 1);
        assert_eq!(keys[1]["met"], 1);
        assert_eq!(keys[1]["overdue"], 1);
        assert_eq!(keys[1]["grace"], 2);
        assert_eq!(keys[2]["met"], 1);
        for row in keys {
            let key = row["key"].as_str().unwrap();
            for status in ["met", "grace", "overdue"] {
                let path = format!("users?protection={key}:{status}");
                let page = api.get(&path).await;
                let users = page.as_array().unwrap();
                assert_eq!(users.len() as i64, row[status], "{path}");
                for account in users {
                    assert!(
                        account["protections"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|p| p["key"] == key && p["state"] == status)
                    );
                    assert!(!account.to_string().contains("secret-"));
                }
            }
        }
        let page = api
            .get("users?protection=totp:grace&offset=1&limit=1")
            .await;
        assert_eq!(page[0]["username"], "chris");
        let page = api.get("users?protection=totp:grace&filter=expired").await;
        assert_eq!(page[0]["username"], "bob");
        assert_eq!(page[0]["temporary"], true);
        for filter in ["totp:unknown", "passkey:grace", "backup_phrase"] {
            api.call(
                "root",
                &format!("users?protection={filter}"),
                None,
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
        let detail = api.get("users/Root").await;
        assert_eq!(detail["two_factor"], "on");
        assert_eq!(detail["two_factor_at"], 10);
        assert_eq!(detail["phrase_at"], 11);
        assert_eq!(detail["devices"], 1);
        assert!(!detail.to_string().contains("secret-"));
        assert!(detail.get("recovery_codes_left").is_none());
        assert_eq!(super::tests::count(&state, "SELECT COUNT(*) FROM protection_grace WHERE uid = (SELECT uid FROM users WHERE username = 'bob')").await, 0);
        super::tests::exec(
            &state,
            "UPDATE users SET totp_at = 5 WHERE username = 'alice'",
        )
        .await;
        assert_eq!(
            api.get("protections").await["keys"][1]["overdue"],
            1,
            "cached"
        );
        state.clock.advance(60);
        assert_eq!(api.get("protections").await["keys"][1]["overdue"], 0);
        set(&state, "protection_totp_grace_hours", "0").await;
        super::tests::exec(
            &state,
            "UPDATE users SET totp_at = NULL WHERE username = 'root'",
        )
        .await;
        assert_eq!(
            api.get("protections").await["no_usable_admin"],
            true,
            "an overdue admin can still repair the site"
        );
        drop(api);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn more_time_extends_an_unmet_key_and_never_shortens_it() {
    for (state, temp) in each_db("admin_more_time").await {
        let state = state.with_clock(Clock::fixed(T));
        setup(&state).await;
        set(&state, "protection_totp", "everyone").await;
        super::tests::exec(
            &state,
            "UPDATE users SET totp_at = 10 WHERE username = 'bob'",
        )
        .await;
        super::tests::exec(&state, "INSERT INTO protection_grace(uid, key, required_since) SELECT uid, 'totp', 1 FROM users WHERE username = 'alice'").await;
        let api = Api::serve(&state).await;
        let give = |key: &str, until| {
            Some(json!({"key":key,"until":until,"reauth":{"password":PASSWORD}}))
        };
        let path = "users/alice/protections/more_time";
        let end = T + 30 * 86400;
        api.call("chris", path, give("totp", end), StatusCode::NOT_FOUND)
            .await;
        for (key, until) in [("totp", end + 1), ("totp", T), ("new_password", end)] {
            api.call("root", path, give(key, until), StatusCode::BAD_REQUEST)
                .await;
        }
        assert_eq!(api.get("protections").await["keys"][1]["overdue"], 1);
        api.call("root", path, give("totp", end), StatusCode::OK)
            .await;
        assert_eq!(api.get("protections").await["keys"][1]["overdue"], 0);
        assert_eq!(
            api.get("users/alice").await["protections"][0]["deadline"],
            end
        );
        for who in ["alice", "bob"] {
            state.clock.advance(4);
            let path = format!("users/{who}/protections/more_time");
            api.call(
                "root",
                &path,
                give("totp", end - 1),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
        assert_eq!(
            api.get("users/alice").await["protections"][0]["deadline"],
            end
        );
        assert_eq!(super::tests::count(&state, "SELECT COUNT(*) FROM instance_audit WHERE action = 'protection.more_time' AND actor = 'root' AND target = 'alice'").await, 1);
        drop(api);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn admin_reset_needs_two_kinds_and_tells_the_target() {
    for (state, temp) in each_db("admin_reset_two").await {
        let state = state.with_clock(Clock::fixed(T));
        let root = setup(&state).await;
        set(&state, "identity_ready", "1").await;
        let proof = serde_json::from_value(json!({"password":PASSWORD})).unwrap();
        let started = two_factor::begin_at(&state, &root, proof, T).await.unwrap();
        let key = totp::Secret::from_base32(&started.key.replace(' ', "")).unwrap();
        let code = |t| totp::totp(key.bytes(), t, totp::DIGITS, totp::Algo::Sha1).unwrap();
        let confirm = TotpConfirm {
            enrolment: started.enrolment,
            code: code(T),
            sign_out_others: None,
        };
        two_factor::confirm_at(&state, &root, confirm, T)
            .await
            .unwrap();
        state.clock.advance(60);
        set(&state, "protection_totp", "everyone").await;
        super::tests::exec(&state, "UPDATE users SET totp_at = 10, recovery_pub = 'kept', recovery_set_at = 11 WHERE username = 'alice'").await;
        let api = Api::serve(&state).await;
        let path = "users/Alice/two_factor/reset";
        let single = || Some(json!({"reauth":{"password":PASSWORD}}));
        api.call("chris", path, single(), StatusCode::NOT_FOUND)
            .await;
        api.call("root", path, single(), StatusCode::UNAUTHORIZED)
            .await;
        assert_eq!(api.get("users/alice").await["two_factor"], "on");
        let mut rx = state.hub.subscribe();
        api.call(
            "root",
            path,
            Some(json!({"reauth":{"password":PASSWORD,"code":code(T+60)}})),
            StatusCode::OK,
        )
        .await;
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(events.iter().any(|e| matches!(e, WsEvent::SecurityNotice { username, kind: Alert::AdminTwoFactorReset } if username == "alice")));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WsEvent::TokensRevoked { username } if username == "alice"))
        );
        let target = api.get("users/alice").await;
        assert_eq!(target["two_factor"], "off");
        assert_eq!(target["sessions"], 0);
        assert_eq!(target["phrase"], true);
        assert_eq!(target["protections"][0]["state"], "grace");
        assert_eq!(super::tests::count(&state, "SELECT COUNT(*) FROM notices WHERE username = 'alice' AND kind = 'security' AND text = 'A site admin reset your two-factor.'").await, 1);
        assert_eq!(super::tests::count(&state, "SELECT COUNT(*) FROM instance_audit WHERE actor = 'root' AND target = 'alice' AND action = 'user.two_factor_reset'").await, 1);
        drop(api);
        temp.done(state).await;
    }
}
