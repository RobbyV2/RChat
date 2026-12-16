use super::*;
use crate::config::AppConfig;

const ROLE: &str = "arn:aws:iam::123456789012:role/chat/media";
const STORAGE: &str = "https://s3.eu-west-1.amazonaws.com";

fn store(extra: &[(&str, &str)]) -> Result<StoreConfig> {
    let base = [
        ("S3_BUCKET", "media"),
        ("S3_ENDPOINT", STORAGE),
        ("AWS_ROLE_ARN", ROLE),
        ("AWS_REGION", "eu-west-1"),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "/run/token"),
    ];
    let lookup = |name: &str| {
        extra
            .iter()
            .chain(base.iter())
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    };
    StoreConfig::load(&Env::new(&lookup))?.context("no store")
}

#[test]
fn s3_web_identity_uses_the_regional_sts_endpoint() {
    for (settings, expected) in [
        (vec![], "https://sts.eu-west-1.amazonaws.com/"),
        (
            vec![("AWS_STS_REGIONAL_ENDPOINTS", "legacy")],
            "https://sts.amazonaws.com/",
        ),
        (
            vec![("AWS_REGION", "eu-north-1"), ("S3_REGION", "eu-west-1")],
            "https://sts.eu-north-1.amazonaws.com/",
        ),
        (
            vec![
                ("AWS_REGION", "cn-north-1"),
                ("AWS_ROLE_ARN", "arn:aws-cn:iam::123456789012:role/app"),
                ("S3_ENDPOINT", "https://s3.cn-north-1.amazonaws.com.cn"),
            ],
            "https://sts.cn-north-1.amazonaws.com.cn/",
        ),
    ] {
        let Source::Identity(identity) = store(&settings).unwrap().source else {
            panic!("identity")
        };
        assert_eq!(identity.endpoint(), expected);
    }
    for (key, value) in [
        ("S3_ENDPOINT", "http://s3.eu-west-1.amazonaws.com"),
        (
            "S3_ENDPOINT",
            "https://s3.eu-west-1.amazonaws.com@example.org",
        ),
        (
            "S3_ENDPOINT",
            "https://s3.eu-west-1.amazonaws.com.other.example",
        ),
        ("AWS_REGION", "example.org/path?"),
        ("AWS_REGION", "cn-north-1"),
        ("AWS_ROLE_ARN", "wrong"),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", ""),
        ("S3_SECRET_KEY", "only-one-key"),
    ] {
        assert!(store(&[(key, value)]).is_err(), "{key}");
    }
}

#[tokio::test]
async fn static_s3_keys_take_precedence_and_ambient_identity_does_not_enable_storage() {
    let none = AppConfig::from_map(&[
        ("AWS_ROLE_ARN", ROLE),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "/run/token"),
    ])
    .unwrap();
    assert!(none.s3().await.unwrap().is_none());
    let config = store(&[
        ("S3_ENDPOINT", "http://127.0.0.1:9000"),
        ("S3_ACCESS_KEY", "static"),
        ("S3_SECRET_KEY", "private"),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "/missing/file"),
    ])
    .unwrap();
    let bucket = config.open(Clock::fixed(0)).await.unwrap().current();
    assert_eq!(bucket.url(), "http://127.0.0.1:9000/media");
    let keys = bucket.credentials().await.unwrap();
    assert_eq!(keys.access_key.as_deref(), Some("static"));
    assert!(keys.session_token.is_none());
}

async fn stub() -> (String, tokio::task::JoinHandle<()>) {
    use axum::extract::{Form, OriginalUri};
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Redirect};
    use std::collections::HashMap;

    let app = axum::Router::new().route("/", axum::routing::post(
        |OriginalUri(uri): OriginalUri, Form(form): Form<HashMap<String, String>>| async move {
            assert!(uri.query().is_none());
            assert_eq!(form["Action"], "AssumeRoleWithWebIdentity");
            assert_eq!(form["RoleArn"], ROLE);
            let token = &form["WebIdentityToken"];
            match token.as_str() {
                "bad" => (StatusCode::FORBIDDEN, "server-secret").into_response(),
                "invalid" => "<invalid>server-secret".into_response(),
                "redirect" => Redirect::temporary("/").into_response(),
                "large" => "x".repeat(65_537).into_response(),
                _ => format!(r#"<AssumeRoleWithWebIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
                        <AssumeRoleWithWebIdentityResult>
                            <SubjectFromWebIdentityToken>subject</SubjectFromWebIdentityToken>
                            <Credentials><AccessKeyId>{token}</AccessKeyId>
                            <SecretAccessKey>private</SecretAccessKey><SessionToken>session</SessionToken>
                            <Expiration>1970-01-01T01:00:00Z</Expiration></Credentials>
                        </AssumeRoleWithWebIdentityResult>
                    </AssumeRoleWithWebIdentityResponse>"#).into_response(),
            }
        }
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}

#[tokio::test]
async fn s3_web_identity_refreshes_five_minutes_early() {
    let (url, server) = stub().await;
    let path = crate::db::temp_db_path("web_identity");
    let mut config = store(&[("AWS_WEB_IDENTITY_TOKEN_FILE", path.to_str().unwrap())]).unwrap();
    let Source::Identity(identity) = &mut config.source else {
        panic!("identity")
    };
    identity.test_endpoint(url);
    let client = identity.client().unwrap();
    let clock = Clock::fixed(0);
    std::fs::write(&path, "first\n").unwrap();
    let session = client.exchange(&clock).await.unwrap();
    assert_eq!(session.refresh_at, 3300);
    let first = config.bucket(session.keys).unwrap();
    let (tx, mut rx) = watch::channel(first.clone());
    std::fs::write(&path, "second").unwrap();
    clock.set(3300);
    assert!(
        client.exchange(&clock).await.is_err(),
        "short session rejected"
    );
    clock.set(10);
    let refresh = tokio::spawn(renew(client, 10, clock, tx));
    tokio::time::timeout(Duration::from_secs(5), rx.changed())
        .await
        .unwrap()
        .unwrap();
    let second = rx.borrow().clone();
    assert_eq!(
        first.credentials().await.unwrap().access_key.as_deref(),
        Some("first")
    );
    let new = second.credentials().await.unwrap();
    assert_eq!(new.access_key.as_deref(), Some("second"));
    assert_eq!(new.session_token.as_deref(), Some("session"));
    drop(rx);
    tokio::time::timeout(Duration::from_secs(1), refresh)
        .await
        .unwrap()
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn invalid_tokens_and_responses_are_bounded_and_redacted() {
    let (url, server) = stub().await;
    let path = crate::db::temp_db_path("web_identity_errors");
    let Source::Identity(mut identity) =
        store(&[("AWS_WEB_IDENTITY_TOKEN_FILE", path.to_str().unwrap())])
            .unwrap()
            .source
    else {
        panic!("identity")
    };
    identity.test_endpoint(url);
    let client = identity.client().unwrap();
    for token in [
        "bad",
        "invalid",
        "redirect",
        "large",
        " ",
        "one\ntwo",
        &"x".repeat(20_001),
    ] {
        std::fs::write(&path, token).unwrap();
        let error = client
            .exchange(&Clock::fixed(0))
            .await
            .err()
            .expect("reject");
        assert!(!format!("{error:?}").contains("server-secret"));
    }
    server.abort();
}
