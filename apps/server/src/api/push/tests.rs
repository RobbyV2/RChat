mod mobile_devices;
mod peer_wakes;
use super::*;
use crate::api::test_util::each_db;
use aws_lc_rs::{
    aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral},
    hkdf,
    rand::SystemRandom,
    signature,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode},
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_crypto::{Suite, hpke, kem::DecapsulationKey};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
};
use tokio::sync::mpsc;
use tower_service::Service;

async fn request(
    state: &AppState,
    method: &str,
    path: &str,
    token: &str,
    data: Value,
) -> (StatusCode, Value) {
    let mut app = crate::api::routes(
        state.clone(),
        &crate::config::Roles::ALL,
        crate::server::client_ip::ClientIp(Default::default()),
        None,
    )
    .with_state(state.clone());
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
    if !token.is_empty() {
        req = req.header("authorization", format!("Bearer {token}"))
    }
    let req = if data.is_null() {
        req.body(Body::empty())
    } else {
        req.header("content-type", "application/json")
            .body(Body::from(data.to_string()))
    }
    .unwrap();
    let res = app.call(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into())),
    )
}

async fn ok(state: &AppState, method: &str, path: &str, token: &str, data: Value) -> Value {
    let (status, out) = request(state, method, path, token, data).await;
    assert_eq!(status, StatusCode::OK, "{method} {path}: {out}");
    out
}

struct Subscription {
    private: EphemeralPrivateKey,
    public: Vec<u8>,
    auth: [u8; 16],
}
impl Subscription {
    fn new() -> Self {
        let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
        let public = private.compute_public_key().unwrap().as_ref().to_vec();
        Self {
            private,
            public,
            auth: [27; 16],
        }
    }
    fn registration(&self, endpoint: &str, device: &str, previews: bool) -> Value {
        json!({"device":device,"label":"Browser","endpoint":endpoint,"p256dh":B64.encode(&self.public),"auth":B64.encode(self.auth),"previews":previews,"sound":false})
    }
    /// Independent recipient using ring's HKDF API and the received RFC 8188 record header.
    fn open(self, body: &[u8]) -> Value {
        assert_eq!(body.len(), 2816);
        assert_eq!(body[20], 65);
        assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 2816);
        let server = &body[21..86];
        struct Len(usize);
        impl hkdf::KeyType for Len {
            fn len(&self) -> usize {
                self.0
            }
        }
        fn expand(salt: &[u8], shared: &[u8], info: &[&[u8]], n: usize) -> Vec<u8> {
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(shared);
            let mut bytes = vec![0; n];
            prk.expand(info, Len(n)).unwrap().fill(&mut bytes).unwrap();
            bytes
        }
        let ikm = agree_ephemeral(
            self.private,
            UnparsedPublicKey::new(&ECDH_P256, server),
            (),
            |shared| {
                Ok(expand(
                    &self.auth,
                    shared,
                    &[b"WebPush: info\0", &self.public, server],
                    32,
                ))
            },
        )
        .unwrap();
        let key = expand(&body[..16], &ikm, &[b"Content-Encoding: aes128gcm\0"], 16);
        let nonce = expand(&body[..16], &ikm, &[b"Content-Encoding: nonce\0"], 12);
        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).unwrap());
        let mut encrypted = body[86..].to_vec();
        let plain = key
            .open_in_place(
                Nonce::try_assume_unique_for_key(&nonce).unwrap(),
                Aad::empty(),
                &mut encrypted,
            )
            .unwrap();
        let last = plain.iter().rposition(|b| *b != 0).unwrap();
        assert_eq!(plain[last], 2);
        serde_json::from_slice(&plain[..last]).unwrap()
    }
}

fn check_authorization(headers: &HeaderMap, key: &str, origin: &str, now: i64) {
    let auth = headers["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("vapid t=")
        .unwrap();
    let (token, pubkey) = auth.split_once(", k=").unwrap();
    assert_eq!(pubkey, key);
    let (signed, signature) = token.rsplit_once('.').unwrap();
    let (header, claims) = signed.split_once('.').unwrap();
    let header: Value = serde_json::from_slice(&B64.decode(header).unwrap()).unwrap();
    assert_eq!(header["alg"], "ES256");
    let claims: Value = serde_json::from_slice(&B64.decode(claims).unwrap()).unwrap();
    assert_eq!(claims["aud"], origin);
    assert!(
        claims["exp"]
            .as_i64()
            .is_some_and(|n| n > now && n <= now + 86400)
    );
    signature::UnparsedPublicKey::new(
        &signature::ECDSA_P256_SHA256_FIXED,
        B64.decode(pubkey).unwrap(),
    )
    .verify(signed.as_bytes(), &B64.decode(signature).unwrap())
    .unwrap();
}

#[tokio::test]
async fn opted_in_browser_receives_an_encrypted_notification_and_revocation_stops_it() {
    for (mut state, temp) in each_db("push_receiver").await {
        let clock = crate::clock::Clock::fixed(crate::db::now());
        state = state.with_clock(clock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let endpoint = format!("{origin}/capability");
        let (tx, mut rx) = mpsc::channel::<(HeaderMap, Vec<u8>)>(8);
        let response = Arc::new(AtomicU16::new(201));
        let receiver = Router::new().route(
            "/capability",
            post({
                let response = response.clone();
                move |headers: HeaderMap, body: axum::body::Bytes| {
                    let response = response.clone();
                    let tx = tx.clone();
                    async move {
                        tx.send((headers, body.to_vec())).await.unwrap();
                        (
                            StatusCode::from_u16(response.load(Ordering::SeqCst)).unwrap(),
                            [("retry-after", "37")],
                        )
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
        let alice = ok(
            &state,
            "POST",
            "/auth/register",
            "",
            json!({"username":"alice","password":"pw","avatar_kind":"identicon"}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let bob = ok(
            &state,
            "POST",
            "/auth/register",
            "",
            json!({"username":"bob","password":"pw","avatar_kind":"identicon"}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let cfg = ok(&state, "GET", "/push/config", "", Value::Null).await;
        assert_eq!(cfg["enabled"], true);
        assert_eq!(cfg["sealed_previews"], true);
        let key = cfg["public_key"].as_str().unwrap();
        let browser = Subscription::new();
        let registration =
            browser.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", false);
        assert_eq!(
            request(
                &state,
                "POST",
                "/me/push/subscriptions",
                &bob,
                registration.clone()
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        state.push = Arc::new(Runtime {
            receiver: crate::net_guard::AllowedHost::parse(&addr.to_string()),
            ..Runtime::default()
        });
        let saved = ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &bob,
            registration.clone(),
        )
        .await;
        assert_eq!(saved["service"], origin);
        assert!(!saved.to_string().contains("capability"));
        assert_eq!(
            ok(&state, "GET", "/me/push/subscriptions", &alice, Value::Null).await,
            json!([])
        );
        assert_eq!(
            request(
                &state,
                "DELETE",
                "/me/push/subscriptions/5e7c0a1d9b2f48e6a3c1d07f9e8b6a24",
                &alice,
                Value::Null
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let stored: Vec<u8> = sqlx::query_scalar("SELECT attachment FROM push_subscriptions")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(!stored.windows(10).any(|b| b == b"capability"));
        let dm: i64 =
            sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let send = |state: AppState, token: String, body: &'static str| async move {
            ok(
                &state,
                "POST",
                &format!("/dms/{dm}/messages"),
                &token,
                json!({"content":body}),
            )
            .await
        };
        let sent = send(state.clone(), alice.clone(), "private body").await;
        delivery::drain(&state).await.unwrap();
        let (headers, record) = rx.try_recv().expect("relay received the message");
        check_authorization(&headers, key, &origin, clock.unix());
        assert_eq!(headers["content-encoding"], "aes128gcm");
        let payload = browser.open(&record);
        assert_eq!(payload["body"], "New direct message");
        assert_eq!(payload["silent"], true);
        assert!(payload.get("fallback").is_none());
        assert_eq!(payload["path"], format!("/dm/{dm}/{}/", sent["id"]));
        assert!(!payload.to_string().contains("private body"));
        let preview = Subscription::new();
        let registered = preview.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", true);
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &bob,
            registered.clone(),
        )
        .await;
        send(state.clone(), alice.clone(), "||secret spoiler||").await;
        delivery::drain(&state).await.unwrap();
        assert_eq!(
            preview.open(&rx.try_recv().unwrap().1)["body"],
            "New direct message"
        );
        let sealed = Subscription::new();
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &bob,
            sealed.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", true),
        )
        .await;
        send(
            state.clone(),
            alice.clone(),
            "before enabling encrypted storage",
        )
        .await;
        sqlx::query("UPDATE dms SET seal=1 WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        delivery::drain(&state).await.unwrap();
        assert_eq!(
            sealed.open(&rx.try_recv().unwrap().1)["body"],
            "New direct message"
        );
        sqlx::query("UPDATE dms SET seal=0 WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        let plain = Subscription::new();
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &bob,
            plain.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", true),
        )
        .await;
        send(state.clone(), alice.clone(), "preview requested").await;
        delivery::drain(&state).await.unwrap();
        // A browser that gave no key to seal to gets no preview.
        let shown = plain.open(&rx.try_recv().unwrap().1);
        assert_eq!(shown["body"], "New direct message");
        assert!(shown.get("sealed").is_none());
        assert!(!shown.to_string().contains("preview requested"));
        let opener = DecapsulationKey::from_seed(Suite::H1, &[7; 32]);
        let keyed = Subscription::new();
        let mut with_key = keyed.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", true);
        let classic = DecapsulationKey::from_seed(Suite::C1, &[7; 32]);
        with_key["kem"] = B64.encode(classic.encapsulation_key().encode()).into();
        assert_eq!(
            request(
                &state,
                "POST",
                "/me/push/subscriptions",
                &bob,
                with_key.clone()
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        with_key["kem"] = B64.encode(opener.encapsulation_key().encode()).into();
        ok(&state, "POST", "/me/push/subscriptions", &bob, with_key).await;
        let sent = send(state.clone(), alice.clone(), "preview sealed ✓").await;
        delivery::drain(&state).await.unwrap();
        let shown = keyed.open(&rx.try_recv().unwrap().1);
        assert_eq!(shown["body"], "New direct message");
        assert!(!shown.to_string().contains("preview sealed"));
        let tag = format!("message-{}", sent["id"]);
        assert_eq!(shown["tag"], tag);
        let inner = hpke::open(
            &opener,
            b"rchat-push-preview1",
            format!("5e7c0a1d9b2f48e6a3c1d07f9e8b6a24/{tag}").as_bytes(),
            &B64.decode(shown["sealed"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&inner).unwrap(),
            json!({"body":"preview sealed ✓"})
        );
        // The worker reads the same form.
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../web/app/lib/__tests__/fixtures/push_sealed_preview.json"
        ))
        .unwrap();
        let keys = |v: &Value| {
            let mut k: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&fixture["payload"]), keys(&shown));
        let fixed = DecapsulationKey::from_seed(
            Suite::H1,
            &B64.decode(fixture["seed"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap(),
        );
        let opened = hpke::open(
            &fixed,
            b"rchat-push-preview1",
            format!(
                "{}/{}",
                fixture["device"].as_str().unwrap(),
                fixture["payload"]["tag"].as_str().unwrap()
            )
            .as_bytes(),
            &B64.decode(fixture["payload"]["sealed"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&opened).unwrap(),
            json!({"body": fixture["preview"]})
        );
        // A read on another device after commit cancels this delivery.
        let read = send(state.clone(), alice.clone(), "already read").await;
        sqlx::query(
            "INSERT INTO read_state(username, scope, last_read) VALUES($1, $2, $3)
         ON CONFLICT(username, scope) DO UPDATE SET last_read=excluded.last_read",
        )
        .bind("bob")
        .bind(format!("d{dm}"))
        .bind(read["id"].as_i64().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        sqlx::query("UPDATE users SET is_site_admin=1 WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        let configs = ok(&state, "GET", "/admin/config", &alice, Value::Null).await;
        assert!(!configs.to_string().contains("capability"));
        assert_eq!(configs["push_services_used"], json!([origin]));
        let override_policy = json!({"dm":{"ttl":300,"urgency":"normal"}}).to_string();
        let (status, _) = request(
            &state,
            "PATCH",
            "/admin/settings",
            &bob,
            json!({"push_delivery_policies":override_policy}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        ok(
            &state,
            "PATCH",
            "/admin/settings",
            &alice,
            json!({"push_delivery_policies":override_policy}),
        )
        .await;
        let _ = send(state.clone(), alice.clone(), "short-lived").await;
        delivery::drain(&state).await.unwrap();
        let headers = rx.try_recv().unwrap().0;
        assert_eq!(headers["ttl"], "300");
        assert_eq!(headers["urgency"], "normal");
        // A channel's default mentions-only rule and membership are checked at dispatch.
        let room = ok(
            &state,
            "POST",
            "/servers",
            &alice,
            json!({"name":"push-room"}),
        )
        .await;
        let channel = room["channels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["kind"] == "text")
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        ok(&state, "POST", "/servers/push-room/join", &bob, json!({})).await;
        let path = format!("/channels/{channel}/messages");
        ok(
            &state,
            "POST",
            &path,
            &alice,
            json!({"content":"ordinary channel message"}),
        )
        .await;
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        let mention = Subscription::new();
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &bob,
            mention.registration(&endpoint, "5e7c0a1d9b2f48e6a3c1d07f9e8b6a24", false),
        )
        .await;
        ok(
            &state,
            "POST",
            &path,
            &alice,
            json!({"content":"@bob hello in the channel"}),
        )
        .await;
        delivery::drain(&state).await.unwrap();
        let message = mention.open(&rx.try_recv().expect("member mention").1);
        assert!(
            message["body"]
                .as_str()
                .unwrap()
                .starts_with("New message in #")
        );
        assert!(message["body"].as_str().unwrap().ends_with(", push-room"));
        assert!(!message.to_string().contains("hello in the channel"));
        ok(
            &state,
            "POST",
            &path,
            &alice,
            json!({"content":"@bob after a leave"}),
        )
        .await;
        sqlx::query("DELETE FROM members WHERE server='push-room' AND username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        let mut rules = ok(&state, "GET", "/me/push/rules", &bob, Value::Null).await;
        rules["rules"]["dms"][dm.to_string()] = json!({"muteUntil":"forever"});
        ok(&state, "PUT", "/me/push/rules", &bob, rules.clone()).await;
        assert_eq!(
            request(&state, "PUT", "/me/push/rules", &bob, rules)
                .await
                .0,
            StatusCode::CONFLICT
        );
        send(state.clone(), alice.clone(), "mute").await;
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        let rules = ok(&state, "GET", "/me/push/rules", &bob, Value::Null).await;
        ok(
            &state,
            "PUT",
            "/me/push/rules",
            &bob,
            json!({"revision":rules["revision"],"rules":{"v":1}}),
        )
        .await;
        response.store(503, Ordering::SeqCst);
        send(state.clone(), alice.clone(), "temporary").await;
        delivery::drain(&state).await.unwrap();
        rx.try_recv().expect("transient error");
        clock.advance(36);
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        clock.advance(1);
        response.store(429, Ordering::SeqCst);
        delivery::drain(&state).await.unwrap();
        rx.try_recv().expect("one retry");
        clock.advance(100);
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        response.store(410, Ordering::SeqCst);
        send(state.clone(), alice.clone(), "expired").await;
        delivery::drain(&state).await.unwrap();
        rx.try_recv().expect("expired subscription refused");
        assert_eq!(
            ok(&state, "GET", "/me/push/subscriptions", &bob, Value::Null).await,
            json!([])
        );
        ok(&state, "POST", "/me/push/subscriptions", &bob, registered).await;
        send(state.clone(), alice.clone(), "session ended").await;
        sqlx::query("DELETE FROM tokens WHERE token=$1")
            .bind(crate::db::secret_key(&bob))
            .execute(&state.db)
            .await
            .unwrap();
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM push_subscriptions")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        server.abort();
        temp.done(state).await;
    }
}

#[test]
fn quiet_hours_use_named_zones_and_withhold_alerts_on_bad_input() {
    let mut hours = QuietHours {
        start: 60,
        end: 120,
        zone: "UTC".into(),
    };
    assert!(!hours.active(0));
    assert!(hours.active(3600));
    assert!(!hours.active(7200));
    assert!(hours.active(i64::MAX));
    hours.zone = "Asia/Kathmandu".into();
    assert!(
        hours.active(
            crate::clock::rfc3339("2026-01-03T19:15:00Z")
                .unwrap()
                .unix_timestamp()
        )
    );
    assert!(
        !hours.active(
            crate::clock::rfc3339("2026-01-03T20:15:00Z")
                .unwrap()
                .unix_timestamp()
        )
    );
    hours.zone = "Invalid/Zone".into();
    assert!(hours.active(0));
}

#[test]
fn quiet_hours_follow_dst_and_cross_midnight() {
    let timestamp = |raw: &str| crate::clock::rfc3339(raw).unwrap().unix_timestamp();
    let hours = QuietHours {
        start: 22 * 60,
        end: 7 * 60,
        zone: "America/Chicago".into(),
    };
    assert!(hours.active(timestamp("2026-03-08T07:45:00Z")));
    assert!(hours.active(timestamp("2026-03-08T08:15:00Z")));
    assert!(!hours.active(timestamp("2026-03-08T12:00:00Z")));
    assert!(hours.active(timestamp("2026-11-01T06:30:00Z")));
    assert!(hours.active(timestamp("2026-11-01T07:30:00Z")));
}
