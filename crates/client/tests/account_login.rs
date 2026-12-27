//! Exercise the same typed session and second-factor path as the CLI against
//! a loopback instance. All values below are fixed test data.
use axum::{
    Json, Router,
    extract::OriginalUri,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use rchat_client::{Client, Error, SecondFactor, Secret};
use serde_json::{Value, json};
use tokio::net::TcpListener;

fn session() -> Value {
    json!({
        "kind":"session", "end_session":false, "token":"local-test-token",
        "user":{
            "username":"alice", "display_name":"Alice", "avatar_kind":"identicon",
            "appear_offline":false, "can_create_servers":false, "is_site_admin":false,
            "has_password":true, "password_kind":"text", "dms":[], "dms_more":false,
            "servers":[], "servers_more":false
        }
    })
}

async fn respond(
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert!(uri.query().is_none());
    assert!(!headers.contains_key("authorization"));
    assert_eq!(body["username"], "alice");
    match uri.path() {
        "/api/v1/auth/oidc/exchange" => {
            assert_eq!(body["code"], "test-code");
            assert_eq!(body["verifier"], "test-verifier");
        }
        "/api/v1/auth/recovery" => {
            assert_eq!(body["new"]["password"], "new");
            assert_eq!(body["nonce"], "test-nonce");
            assert_eq!(body["sig"], "test-signature");
            assert!(body.get("phrase").is_none());
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error":"Code required", "second_factor":{
                        "username":"alice","pending":"test-step", "expires_at":9999999999i64,
                        "tries_left":2,"methods":["totp"]
                    }
                })),
            );
        }
        "/api/v1/auth/second_factor" => {
            assert_eq!(body["pending"], "test-step");
            assert_eq!(body["code"], "123456");
            assert!(body.get("password").is_none());
        }
        "/api/v1/auth/register" => {
            assert_eq!(body["code"], "registration-test");
            assert_eq!(body["password"], "new");
        }
        "/api/v1/auth/login" => {
            assert!(body.get("password").is_none());
            assert_eq!(body["words"].as_array().unwrap().len(), 7);
        }
        _ => panic!("unexpected operation"),
    }
    (StatusCode::OK, Json(session()))
}

fn secret(value: &str) -> Secret<String> {
    Secret::new(value.to_owned())
}

#[tokio::test]
async fn browser_recovery_words_and_registration_produce_independent_managed_sessions() {
    let app = Router::new().route("/api/v1/auth/{*op}", post(respond));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let client = Client::builder(base).data_dir(dir.path()).build().unwrap();
    let registered = client
        .register("alice", secret("new"), Some(secret("registration-test")))
        .await
        .unwrap();
    assert_eq!(registered.user.username, "alice");
    registered.client.save_session().await.unwrap();
    assert!(matches!(
        registered
            .client
            .register("alice", secret("new"), None)
            .await,
        Err(Error::Credential)
    ));
    let browser = client
        .sign_in_oidc(
            "alice",
            secret("test-code"),
            secret("test-verifier"),
            |_| async { None },
        )
        .await
        .unwrap();
    assert_eq!(browser.user.username, "alice");
    let words = Secret::new(vec!["example".to_owned(); 7]);
    assert_eq!(
        client
            .sign_in_words("alice", words, |_| async { None })
            .await
            .unwrap()
            .user
            .username,
        "alice"
    );
    let recovered = client
        .recover(
            "alice",
            secret("test-nonce"),
            secret("test-signature"),
            secret("new"),
            |methods| async move {
                assert_eq!(methods, ["totp"]);
                Some(SecondFactor::Code(secret("123456")))
            },
        )
        .await
        .unwrap();
    recovered.client.save_session().await.unwrap();
    assert!(client.restore_session().await.unwrap().is_some());
    server.abort();
    let _ = server.await;
}
