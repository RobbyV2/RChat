use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Uri},
    response::Redirect,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const TITLE: &str = "Day 1 ☀";
const DESCRIPTION: &str = "A short clip\nwith a caption.";

async fn publish(app: Router, mime: &str, description: &str) -> Result<(), &'static str> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let result = send(
        &http,
        &endpoint,
        "test-token",
        42,
        TITLE,
        description,
        mime,
        b"video bytes".to_vec(),
    )
    .await;
    server.abort();
    result
}

fn owner() -> Router {
    Router::new().route(
        "/api/v1/users/me",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer test-token");
            Json(json!({"videoChannels":[{"id":7},{"id":42}]}))
        }),
    )
}

fn details() -> Value {
    json!({
        "id": 13, "isLocal": true, "name": TITLE,
        "channel": {"id": 42}, "privacy": {"id": 1}
    })
}

fn check_form(body: &str, mime: &str, filename: &str, description: &str) {
    assert!(!body.contains("test-token"));
    for (name, value) in [
        ("name", TITLE),
        ("channelId", "42"),
        ("privacy", "1"),
        ("waitTranscoding", "true"),
        ("description", description),
    ] {
        let key = format!("name=\"{name}\"");
        if value.is_empty() {
            assert!(!body.contains(&key));
        } else {
            assert_eq!(body.matches(&key).count(), 1);
            assert!(body.contains(&format!("{key}\r\n\r\n{value}\r\n")));
        }
    }
    assert_eq!(body.matches("name=\"videofile\"").count(), 1);
    assert!(body.contains(&format!(
        "name=\"videofile\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\nvideo bytes\r\n"
    )));
}

#[test]
fn validates_channel_metadata_and_supported_types_before_upload() {
    let title = "é".repeat(120);
    let description = "🌱".repeat(10_000);
    assert!(validate(1, &title, &description, "video/webm").is_ok());
    assert!(validate(1, "abc", "", "video/mp4").is_ok());
    assert!(validate(0, TITLE, "", "video/mp4").is_err());
    assert!(validate(42, TITLE, "", "video/quicktime").is_err());
    for invalid in ["ab", "   ", "two\nlines", &format!("{title}x")] {
        assert!(validate(42, invalid, "", "video/mp4").is_err());
    }
    for invalid in ["ab", "   ", "bad\0text", &format!("{description}x")] {
        assert!(validate(42, TITLE, invalid, "video/webm").is_err());
    }
}

#[tokio::test]
async fn uploads_one_public_video_and_reads_its_details_by_number() {
    for (mime, filename, description) in [
        ("video/mp4", "video.mp4", DESCRIPTION),
        ("video/webm", "video.webm", ""),
    ] {
        let app = owner()
            .route(
                "/api/v1/videos/upload",
                post(
                    move |uri: Uri, headers: HeaderMap, body: Bytes| async move {
                        assert!(uri.query().is_none());
                        assert_eq!(headers["authorization"], "Bearer test-token");
                        let content_type = headers["content-type"].to_str().unwrap();
                        assert!(content_type.starts_with("multipart/form-data;"));
                        check_form(
                            std::str::from_utf8(&body).unwrap(),
                            mime,
                            filename,
                            description,
                        );
                        Json(json!({"video":{"id":13,"url":"/other","uuid":"ignore-me"}}))
                    },
                ),
            )
            .route(
                "/api/v1/videos/13",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer test-token");
                    Json(details())
                }),
            );
        assert_eq!(publish(app, mime, description).await, Ok(()));
    }
}

#[tokio::test]
async fn unknown_channel_or_redirect_stops_before_sending_video() {
    for app in [
        Router::new().route(
            "/api/v1/users/me",
            get(|| async {
                Json(json!({"videoChannels":[{"id":7}],"videoChannelCollaborations":[{"id":42}]}))
            }),
        ),
        Router::new().route(
            "/api/v1/users/me",
            get(|| async { Redirect::temporary("/other") }),
        ),
    ] {
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let app = app.fallback(move || async move {
            count.fetch_add(1, Ordering::Relaxed);
            StatusCode::NOT_FOUND
        });
        assert!(publish(app, "video/mp4", DESCRIPTION).await.is_err());
        assert_eq!(requests.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn does_not_confirm_a_different_remote_or_nonpublic_video() {
    for (key, value) in [
        ("privacy", json!({"id":2})),
        ("channel", json!({"id":7})),
        ("id", json!(14)),
        ("isLocal", json!(false)),
        ("name", json!("test-token")),
        ("error", json!("test-token")),
    ] {
        let mut video = details();
        video[key] = value;
        let app = owner()
            .route(
                "/api/v1/videos/upload",
                post(|| async { Json(json!({"video":{"id":13}})) }),
            )
            .route("/api/v1/videos/13", get(move || async move { Json(video) }));
        assert_eq!(
            publish(app, "video/mp4", DESCRIPTION).await,
            Err(UNCONFIRMED)
        );
    }
}
