use super::*;
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::{KeyPair as RsaPair, KeySize},
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request, Response, Version},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ring::signature;
use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};
use tokio::{net::TcpListener, sync::mpsc};

struct Received {
    path: String,
    version: Version,
    headers: HeaderMap,
    body: Vec<u8>,
}
async fn receive(
    req: Request<Body>,
    tx: mpsc::Sender<Received>,
    mode: Arc<AtomicU8>,
) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let oauth = parts.uri.path() == "/token";
    let body = to_bytes(body, 16 * 1024).await.unwrap().to_vec();
    tx.send(Received {
        path: parts.uri.path().to_owned(),
        version: parts.version,
        headers: parts.headers,
        body,
    })
    .await
    .unwrap();
    let (code, data) = if oauth {
        (
            200,
            json!({"token_type":"Bearer","access_token":"local-provider-token","expires_in":3600}),
        )
    } else {
        match mode.load(Ordering::Relaxed) {
            1 => (410, json!({"reason":"Unregistered"})),
            2 => (403, json!({"reason":"InvalidProviderToken"})),
            3 => (
                404,
                json!({"error":{"details":[{"errorCode":"UNREGISTERED"}]}}),
            ),
            4 => (404, json!({"error":{"status":"NOT_FOUND"}})),
            7 => (403, json!({"reason":"ExpiredProviderToken"})),
            8 => (401, json!({"error":{"status":"UNAUTHENTICATED"}})),
            5 => (429, json!({})),
            6 => (503, json!({})),
            _ => (200, json!({})),
        }
    };
    Response::builder()
        .status(code)
        .header(
            "retry-after",
            if code == 503 {
                httpdate::fmt_http_date(
                    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_780_000_096),
                )
            } else {
                "12".to_owned()
            },
        )
        .body(Body::from(data.to_string()))
        .unwrap()
}
struct Endpoint {
    url: Url,
    requests: mpsc::Receiver<Received>,
    mode: Arc<AtomicU8>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.server.abort()
    }
}
impl Endpoint {
    async fn start(h2: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let (tx, requests) = mpsc::channel(16);
        let mode = Arc::new(AtomicU8::new(0));
        let setting = mode.clone();
        let server = tokio::spawn(async move {
            if h2 {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    let tx = tx.clone();
                    let setting = setting.clone();
                    tokio::spawn(async move {
                        let service = hyper::service::service_fn(
                            move |req: Request<hyper::body::Incoming>| {
                                let tx = tx.clone();
                                let setting = setting.clone();
                                async move {
                                    Ok::<_, Infallible>(
                                        receive(req.map(Body::new), tx, setting).await,
                                    )
                                }
                            },
                        );
                        let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                            .serve_connection(TokioIo::new(socket), service)
                            .await;
                    });
                }
            } else {
                let router = axum::Router::new()
                    .fallback(move |req: Request<Body>| receive(req, tx.clone(), setting.clone()));
                axum::serve(listener, router).await.unwrap()
            }
        });
        Self {
            url,
            requests,
            mode,
            server,
        }
    }
}
fn pem(der: &[u8]) -> String {
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        STANDARD.encode(der)
    )
}
fn signed(
    token: &str,
    alg: &'static dyn signature::VerificationAlgorithm,
    key: &[u8],
) -> (JsonValue, JsonValue) {
    let (parts, sig) = token.rsplit_once('.').unwrap();
    signature::UnparsedPublicKey::new(alg, key)
        .verify(parts.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
        .unwrap();
    let (h, c) = parts.split_once('.').unwrap();
    (
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(h).unwrap()).unwrap(),
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(c).unwrap()).unwrap(),
    )
}
fn notice() -> Notice<'static> {
    Notice {
        device: "fake-device",
        tag: "message-27",
        path: "/c/1/27/",
        title: "RChat",
        body: "New message",
        fallback: None,
        silent: true,
        read_through: Some(26),
    }
}
fn limits(now: i64) -> SendOptions {
    SendOptions {
        now,
        attempts: 1,
        ttl: 90,
        high: true,
        bytes: 2816,
    }
}

#[tokio::test]
async fn apple_uses_http2_and_authorizes_its_topic_and_firebase_exchanges_its_own_signed_assertion()
{
    let now = 1780000000;
    let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
    let rsa = RsaPair::generate(KeySize::Rsa2048).unwrap();
    let pk: Pkcs8V1Der = rsa.as_der().unwrap();
    let apple=Secret::new(json!({"team_id":"TEAM000001","key_id":"KID0000001","topic":"org.example.chat","private_key":pem(ec.to_pkcs8v1().unwrap().as_ref())}).to_string());
    let google=Secret::new(json!({"client_email":"local@rchat-fixture.example","project_id":"rchat-fixture","private_key_id":"local-kid","private_key":pem(pk.as_ref())}).to_string());
    let mut providers = Providers::configured(Some(&apple), Some(&google)).unwrap();
    let mut apns = Endpoint::start(true).await;
    providers.test_origin = Some(apns.url.clone());
    let token = "ab".repeat(32);
    assert_eq!(
        providers.send("apns", &token, notice(), limits(now)).await,
        Sent::Accepted
    );
    let req = apns.requests.recv().await.unwrap();
    assert_eq!(req.version, Version::HTTP_2);
    assert_eq!(req.headers["apns-collapse-id"].to_str().unwrap().len(), 43);
    assert_eq!(req.path, format!("/3/device/{token}"));
    let auth = req.headers["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("bearer ")
        .unwrap();
    let (head, claims) = signed(
        auth,
        &signature::ECDSA_P256_SHA256_FIXED,
        ec.public_key().as_ref(),
    );
    assert_eq!(head["kid"], "KID0000001");
    assert_eq!(head["alg"], "ES256");
    assert_eq!(claims, json!({"iss":"TEAM000001","iat":now}));
    assert_eq!(req.headers["apns-topic"], "org.example.chat");
    assert_eq!(req.headers["apns-priority"], "10");
    assert_eq!(
        req.headers["apns-expiration"].to_str().unwrap(),
        (now + 90).to_string()
    );
    assert_eq!(req.headers["apns-push-type"], "alert");
    let data: JsonValue = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(data["aps"]["alert"]["body"], "New message");
    assert!(data["aps"]["sound"].is_null());
    for (mode, result) in [
        (1, Sent::Obsolete),
        (2, Sent::Drop),
        (7, Sent::Retry(now + 1)),
        (5, Sent::Retry(now + 12)),
        (6, Sent::Retry(now + 96)),
    ] {
        apns.mode.store(mode, Ordering::Relaxed);
        assert_eq!(
            providers.send("apns", &token, notice(), limits(now)).await,
            result
        );
    }
    let mut fcm = Endpoint::start(false).await;
    providers.test_origin = Some(fcm.url.clone());
    let token = "e000000000000000000002";
    assert_eq!(
        providers.send("fcm", token, notice(), limits(now)).await,
        Sent::Accepted
    );
    let oauth = fcm.requests.recv().await.unwrap();
    assert_eq!(oauth.path, "/token");
    let form: std::collections::HashMap<_, _> = url::form_urlencoded::parse(&oauth.body).collect();
    assert_eq!(
        form["grant_type"],
        "urn:ietf:params:oauth:grant-type:jwt-bearer"
    );
    let (head, claims) = signed(
        &form["assertion"],
        &signature::RSA_PKCS1_2048_8192_SHA256,
        rsa.public_key().as_ref(),
    );
    assert_eq!(head["kid"], "local-kid");
    assert_eq!(claims["iss"], "local@rchat-fixture.example");
    assert_eq!(claims["aud"], OAUTH);
    assert_eq!(claims["scope"], FCM_SCOPE);
    assert_eq!(claims["exp"], now + 3600);
    let req = fcm.requests.recv().await.unwrap();
    assert_eq!(req.path, "/v1/projects/rchat-fixture/messages:send");
    assert_eq!(req.headers["authorization"], "Bearer local-provider-token");
    let data: JsonValue = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(data["message"]["fid"], token);
    assert_eq!(data["message"]["android"]["ttl"], "90s");
    assert_eq!(data["message"]["data"]["rchat_read_through"], "26");
    for (mode, result) in [
        (3, Sent::Obsolete),
        (4, Sent::Drop),
        (5, Sent::Retry(now + 60)),
        (6, Sent::Retry(now + 96)),
    ] {
        fcm.mode.store(mode, Ordering::Relaxed);
        assert_eq!(
            providers.send("fcm", token, notice(), limits(now)).await,
            result
        );
        assert_eq!(
            fcm.requests.recv().await.unwrap().path,
            "/v1/projects/rchat-fixture/messages:send"
        );
    }
    fcm.mode.store(5, Ordering::Relaxed);
    let mut later = limits(now);
    later.attempts = 2;
    assert_eq!(
        providers.send("fcm", token, notice(), later).await,
        Sent::Retry(now + 120)
    );
    fcm.requests.recv().await.unwrap();
    // A rejected OAuth token is discarded. The next attempt must fetch a fresh short-lived token.
    fcm.mode.store(8, Ordering::Relaxed);
    assert_eq!(
        providers.send("fcm", token, notice(), limits(now)).await,
        Sent::Retry(now + 1)
    );
    assert_eq!(
        fcm.requests.recv().await.unwrap().path,
        "/v1/projects/rchat-fixture/messages:send"
    );
    fcm.mode.store(0, Ordering::Relaxed);
    let large = "private".repeat(1000);
    let mut oversized = notice();
    oversized.body = &large;
    oversized.fallback = Some("New direct message");
    assert_eq!(
        providers
            .send("fcm", token, oversized, limits(now + 1))
            .await,
        Sent::Accepted
    );
    assert_eq!(fcm.requests.recv().await.unwrap().path, "/token");
    let sent = fcm.requests.recv().await.unwrap();
    let data: JsonValue = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(data["message"]["data"]["rchat_body"], "New direct message");
    assert!(data["message"]["data"]["rchat_preview"].is_null());
    assert!(sent.body.len() <= limits(now).bytes);
    assert!(!device_token("fcm", "a/b"));
    assert!(!device_token("apns", "fe00zz"));
    assert!(Providers::configured(Some(&google), None).is_err());
    assert!(Providers::configured(None, Some(&apple)).is_err());
}
