//! A served API for the trust tests: requests from chosen addresses and devices, and a solver.

use crate::api::SettingsExt as _;
use std::net::SocketAddr;

use serde_json::{Value, json};

use crate::config::Roles;
use crate::server::client_ip::{ClientIp, ProxyTrust};
use crate::state::AppState;

/// Client ids of two devices.
pub const DEVICE_A: &str = "AAECAwQFBgcICQoLDA0ODw";
pub const DEVICE_B: &str = "EBESExQVFhcYGRobHB0eHw";
pub const AT: i64 = 1_800_000_000;

pub struct Served {
    pub addr: SocketAddr,
    prefix: &'static str,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Served {
    pub fn at(addr: SocketAddr) -> Self {
        Self {
            addr,
            prefix: "/api/v1",
            task: None,
        }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// The API routes on a local port, behind a proxy at 127.0.0.1 whose `X-Forwarded-For` names
/// the client.
pub async fn serve(state: &AppState) -> Served {
    let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let app = crate::api::routes(state.clone(), &Roles::ALL, ClientIp(trusted), None)
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    Served {
        addr,
        prefix: "",
        task: Some(task),
    }
}

/// Who sends a request: the address, and the headers a client of that kind sends.
#[derive(Clone, Debug)]
pub struct Who {
    pub from: &'static str,
    pub bearer: Option<String>,
    pub client: Option<&'static str>,
    pub agent: &'static str,
    pub trust: Option<String>,
}

impl Who {
    pub fn guest(from: &'static str, client: &'static str) -> Who {
        Who {
            from,
            bearer: None,
            client: Some(client),
            agent: "Browser",
            trust: None,
        }
    }

    /// A caller that sends no client id, as an app from before trust tokens does.
    pub fn plain(from: &'static str, agent: &'static str) -> Who {
        Who {
            from,
            bearer: None,
            client: None,
            agent,
            trust: None,
        }
    }

    pub fn account(from: &'static str, session: &str) -> Who {
        Who {
            bearer: Some(session.to_string()),
            ..Who::guest(from, DEVICE_A)
        }
    }

    pub fn with(&self, trust: &str) -> Who {
        Who {
            trust: Some(trust.to_string()),
            ..self.clone()
        }
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: Value,
}

impl Answer {
    pub fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or_default()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

pub async fn send(
    served: &Served,
    who: &Who,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Answer {
    let mut req = reqwest::Client::new()
        .request(
            method.parse().expect("method"),
            format!("http://{}{}{path}", served.addr, served.prefix),
        )
        .header("user-agent", who.agent);
    if !who.from.is_empty() {
        req = req.header("x-forwarded-for", who.from);
    }
    if let Some(session) = &who.bearer {
        req = req.header("authorization", format!("Bearer {session}"));
    }
    if let Some(id) = who.client {
        req = req.header("x-trust-client", id);
    }
    if let Some(token) = &who.trust {
        req = req.header("x-trust-token", token);
    }
    if let Some(body) = body {
        req = req
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let res = req.send().await.expect("answered");
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let bytes = res.bytes().await.expect("body");
    Answer {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

pub async fn post(served: &Served, who: &Who, path: &str, body: Value) -> Answer {
    send(served, who, "POST", path, Some(body)).await
}

pub async fn get(served: &Served, who: &Who, path: &str) -> Answer {
    send(served, who, "GET", path, None).await
}

/// Stores proof-of-work settings as the admin page would, and drops what was read before.
pub async fn store(state: &AppState, pairs: &[(&str, &str)]) {
    for (key, value) in pairs {
        let changed = sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
            .bind(*value)
            .bind(*key)
            .execute(&state.db)
            .await
            .expect("stored");
        assert_eq!(changed.rows_affected(), 1, "{key}");
    }
    crate::api::Settings::forget(&state.db);
    super::settings::PowSettings::forget(&state.db);
}

/// Proof of work on, with puzzles small enough for a test: 1,024 tries in 4 parts.
pub async fn turn_on(state: &AppState) {
    store(
        state,
        &[
            ("pow", "1"),
            ("pow_work_general", "1024"),
            ("pow_work_signin", "1024"),
            ("pow_k", "4"),
        ],
    )
    .await;
}

/// The nonces that solve a challenge answer.
pub fn solve(challenge: &Value) -> String {
    let sealed = challenge["challenge"].as_str().expect("challenge");
    let k = challenge["k"].as_u64().expect("k") as u32;
    let target: u64 = challenge["target"]
        .as_str()
        .expect("target")
        .parse()
        .expect("number");
    let (nonces, _) = rchat_pow::solve(&rchat_pow::seed_of(sealed), k, target);
    rchat_pow::encode_nonces(&nonces)
}

/// A challenge of `class` for `who`, solved: the body `POST /pow/token` takes.
pub async fn solved(served: &Served, who: &Who, ask: Value) -> Value {
    let challenge = post(served, who, "/pow/challenge", ask).await;
    assert_eq!(challenge.status, 200, "{}", challenge.body);
    json!({
        "challenge": challenge.body["challenge"],
        "nonces": solve(&challenge.body),
    })
}

/// A token of `class` for `who`.
pub async fn token(served: &Served, who: &Who, ask: Value) -> String {
    let solution = solved(served, who, ask).await;
    let issued = post(served, who, "/pow/token", solution).await;
    assert_eq!(issued.status, 200, "{}", issued.body);
    issued.body["token"].as_str().expect("token").to_string()
}

/// A general token for `who`.
pub async fn general(served: &Served, who: &Who) -> String {
    token(served, who, json!({})).await
}

/// A new account's session token.
pub async fn sign_up(served: &Served, from: &'static str, name: &str) -> String {
    let device = Who::guest(from, DEVICE_A);
    let status = get(served, &device, "/pow/status").await;
    let who = match status.status {
        200 if status.body["needs"]["signin"] == json!(true) => device.with(
            &token(
                served,
                &device,
                json!({"class": "signin", "username": name}),
            )
            .await,
        ),
        _ => device,
    };
    let made = post(
        served,
        &who,
        "/auth/register",
        json!({"username": name, "password": "A-local-proof-pass-712", "avatar_kind": "identicon"}),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    made.body["token"].as_str().expect("session").to_string()
}
