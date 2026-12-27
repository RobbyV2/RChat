//! Attachment regressions through the hosted HTTP routes.
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower_service::Service;

use crate::api::access_profiles::content::tests::exception;
use crate::api::admin::SiteAdmin;
use crate::api::media::{MEDIA_TTL_SECS, store_media};
use crate::api::seal::{
    self,
    jobs::{self, Direction, Target},
};
use crate::api::test_util::identity::{app, call, ok_body};
use crate::api::test_util::{each_db, each_db_keyed, mem_user};
use crate::api::{Settings, SettingsExt};
use crate::db::{NewUser, secret_key};
use crate::state::AppState;
use rchat_avatar::samples::{gif, halves, png, read};

const FIRST: &str = "00000000000000000000000000000001";
const SECOND: &str = "00000000000000000000000000000002";

async fn setup(state: &AppState) -> Router {
    for name in ["alice", "bob"] {
        NewUser::plain(name).hash("x").add(&state.db).await;
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,$2,$3)")
            .bind(secret_key(name))
            .bind(name)
            .bind(state.clock.unix())
            .execute(&state.db)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE settings SET value='everyone' WHERE key='profile_visibility'")
        .execute(&state.db)
        .await
        .unwrap();
    Settings::forget(&state.db);
    app(state)
}

async fn file(state: &AppState, id: &str, data: &[u8]) {
    store_media(
        &state.db,
        id,
        "original.png",
        "image/png",
        data.len() as i64,
        Some(data),
        "alice",
        state.clock.unix(),
    )
    .await
    .unwrap();
}

async fn publish(app: &Router, upload: &str, audience: &str) -> Value {
    let result = ok_body(
        app,
        "POST",
        "/me/posts",
        "alice",
        json!({"body":"hello","image_upload":upload,"audience":audience}),
    )
    .await;
    assert!(!result.to_string().contains(upload));
    assert!(result["image"]["revision"].is_string());
    result
}

fn image_path(post: &Value) -> String {
    format!(
        "/users/alice/posts/{}/media?revision={}",
        post["id"],
        post["image"]["revision"].as_str().unwrap()
    )
}

async fn preview(app: &Router, path: &str, token: &str, status: StatusCode) -> Vec<u8> {
    let mut req = Request::builder()
        .uri(format!("/api/v1{path}"))
        .extension(ConnectInfo(
            "203.0.113.51:8080".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .header(header::IF_NONE_MATCH, "*")
        .header(header::RANGE, "bytes=0-1");
    if !token.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let res = app
        .clone()
        .call(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), status, "{token} {path}");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "private, no-store");
    assert!(!res.headers().contains_key(header::ETAG));
    assert!(!res.headers().contains_key(header::CONTENT_DISPOSITION));
    if status.is_success() {
        assert_eq!(res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/jpeg");
    }
    to_bytes(res.into_body(), 5 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn images_follow_the_post_and_never_disclose_the_upload() {
    for (state, temp) in each_db("profile_image_gate").await {
        let app = setup(&state).await;
        let mut original = png(&halves(32, 16));
        original.extend_from_slice(b"hidden camera footer");
        file(&state, FIRST, &original).await;
        let post = publish(&app, FIRST, "private").await;
        let own = format!("/me/posts/{}", post["id"]);
        let path = image_path(&post);
        assert_eq!(post["image"]["width"], 32);
        assert_eq!(post["image"]["height"], 16);
        assert_eq!(post["image"]["mime"], "image/jpeg");
        assert!(post["image"]["expires_at"].as_i64().unwrap() > state.clock.unix());
        for who in ["", "bob"] {
            preview(&app, &path, who, StatusCode::NOT_FOUND).await;
        }
        let picture = preview(&app, &path, "alice", StatusCode::OK).await;
        assert_eq!(read(&picture).unwrap().0.dimensions(), (32, 16));
        assert!(!picture.windows(6).any(|part| part == b"hidden"));
        for who in ["", "alice", "bob"] {
            for endpoint in [format!("/media/{FIRST}"), format!("/media/{FIRST}/where")] {
                assert_eq!(
                    call(&app, "GET", &endpoint, who, Value::Null).await.0,
                    StatusCode::NOT_FOUND
                );
            }
        }
        let updated = ok_body(&app, "PATCH", &own, "alice", json!({"audience":"public"})).await;
        assert_eq!(updated["image"], post["image"]);
        preview(&app, &path, "", StatusCode::OK).await;
        preview(
            &app,
            &path.replace("/alice/", "/bob/"),
            "bob",
            StatusCode::NOT_FOUND,
        )
        .await;
        ok_body(&app, "PUT", "/users/alice/follow", "bob", Value::Null).await;
        for endpoint in ["/users/alice/posts", "/me/following/posts"] {
            let result = ok_body(&app, "GET", endpoint, "bob", Value::Null).await;
            assert_eq!(result["posts"][0]["image"], post["image"]);
            assert!(!result.to_string().contains(FIRST));
        }
        let rss = ok_body(&app, "GET", "/users/alice/posts.rss", "", Value::Null).await;
        assert!(
            !rss.as_str()
                .unwrap()
                .contains(post["image"]["revision"].as_str().unwrap())
        );
        assert!(!rss.as_str().unwrap().contains("/media"));
        for (blocker, blocked) in [("alice", "bob"), ("bob", "alice")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(&state.db)
                .await
                .unwrap();
            preview(&app, &path, "bob", StatusCode::NOT_FOUND).await;
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('alice','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        preview(&app, &path, "", StatusCode::NOT_FOUND).await;
        preview(&app, &path, "bob", StatusCode::NOT_FOUND).await;
        ok_body(&app, "DELETE", &own, "alice", Value::Null).await;
        preview(&app, &path, "alice", StatusCode::NOT_FOUND).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_policy_change_cannot_publish_an_existing_upload_or_replace_the_current_image() {
    for (state, temp) in each_db("profile_image_policy").await {
        let app = setup(&state).await;
        for id in [FIRST, SECOND] {
            file(&state, id, &png(&halves(32, 16))).await;
        }
        let post = publish(&app, FIRST, "private").await;
        let own = format!("/me/posts/{}", post["id"]);
        let path = image_path(&post);
        for key in ["asset_uploads", "profile_edits"] {
            exception(&state.db, "alice", key, "false").await;
            let replacement = json!({"audience":"public","image_upload":SECOND});
            assert_eq!(
                call(&app, "PATCH", &own, "alice", replacement).await.0,
                StatusCode::FORBIDDEN
            );
            preview(&app, &path, "alice", StatusCode::OK).await;
            preview(&app, &path, "", StatusCode::NOT_FOUND).await;
            exception(&state.db, "alice", key, "true").await;
        }
        // Losing upload permission alone must still allow removal.
        exception(&state.db, "alice", "asset_uploads", "false").await;
        ok_body(&app, "PATCH", &own, "alice", json!({"remove_image":true})).await;
        preview(&app, &path, "alice", StatusCode::NOT_FOUND).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn replacement_consumes_the_upload_and_revokes_the_previous_revision() {
    for (state, temp) in each_db("profile_image_replacement").await {
        let state = state.with_clock(crate::clock::Clock::fixed(crate::db::now()));
        let app = setup(&state).await;
        for token in [FIRST, SECOND] {
            file(&state, token, &png(&halves(48, 32))).await;
        }
        let post = publish(&app, FIRST, "profile").await;
        let own = format!("/me/posts/{}", post["id"]);
        let first = image_path(&post);
        preview(&app, &first, "", StatusCode::NOT_FOUND).await;
        preview(&app, &first, "bob", StatusCode::OK).await;
        for input in [
            json!({"image_upload":FIRST}),
            json!({"image_upload":SECOND,"remove_image":true}),
        ] {
            assert_eq!(
                call(&app, "PATCH", &own, "alice", input).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            call(&app, "PATCH", &own, "bob", json!({"image_upload":SECOND}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        preview(&app, &first, "alice", StatusCode::OK).await;
        let updated = ok_body(&app, "PATCH", &own, "alice", json!({"image_upload":SECOND})).await;
        let second = image_path(&updated);
        assert_ne!(first, second);
        preview(&app, &first, "alice", StatusCode::NOT_FOUND).await;
        preview(&app, &second, "alice", StatusCode::OK).await;
        let removed = ok_body(&app, "PATCH", &own, "alice", json!({"remove_image":true})).await;
        assert!(removed.get("image").is_none());
        preview(&app, &second, "alice", StatusCode::NOT_FOUND).await;
        for token in [FIRST, SECOND] {
            assert_eq!(
                call(
                    &app,
                    "POST",
                    "/me/posts",
                    "alice",
                    json!({"body":"reuse","image_upload":token})
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn invalid_reserved_and_expired_uploads_cannot_be_claimed() {
    for (state, temp) in each_db("profile_image_inputs").await {
        let state = state.with_clock(crate::clock::Clock::fixed(crate::db::now()));
        let app = setup(&state).await;
        let valid = png(&halves(32, 16));
        for (i, bytes) in [b"<svg/>".to_vec(), gif(16, 2, 100), valid[..32].to_vec()]
            .iter()
            .enumerate()
        {
            let id = format!("{:032x}", i + 20);
            file(&state, &id, bytes).await;
            assert_eq!(
                call(
                    &app,
                    "POST",
                    "/me/posts",
                    "alice",
                    json!({"body":"bad","image_upload":id})
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        file(&state, FIRST, &valid).await;
        file(&state, SECOND, &valid).await;
        let body = json!({"body":"reserved","image_upload":FIRST});
        assert_eq!(
            call(&app, "POST", "/me/posts", "bob", body.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("UPDATE media SET e2ee=1 WHERE id=$1")
            .bind(FIRST)
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            call(&app, "POST", "/me/posts", "alice", body.clone())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("UPDATE media SET e2ee=0 WHERE id=$1")
            .bind(FIRST)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO scheduled_messages(username,content,due_at,next_at,created_at,updated_at,media_id) VALUES('alice','x',1,1,1,1,$1)")
            .bind(FIRST).execute(&state.db).await.unwrap();
        assert_eq!(
            call(&app, "POST", "/me/posts", "alice", body.clone())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("DELETE FROM scheduled_messages")
            .execute(&state.db)
            .await
            .unwrap();
        let post = publish(&app, SECOND, "public").await;
        state.clock.advance(MEDIA_TTL_SECS);
        assert_eq!(
            call(&app, "POST", "/me/posts", "alice", body).await.0,
            StatusCode::BAD_REQUEST
        );
        preview(&app, &image_path(&post), "", StatusCode::NOT_FOUND).await;
        let page = ok_body(&app, "GET", "/users/alice/posts", "", Value::Null).await;
        assert_eq!(page["posts"].as_array().unwrap().len(), 1);
        assert!(page["posts"][0].get("image").is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn profile_images_use_site_sealing_and_the_existing_media_keys() {
    for (state, temp) in each_db_keyed("profile_image_seal").await {
        let app = setup(&state).await;
        file(&state, FIRST, &png(&halves(48, 24))).await;
        let post = publish(&app, FIRST, "public").await;
        let path = image_path(&post);
        let before = preview(&app, &path, "", StatusCode::OK).await;
        for direction in [Direction::Seal, Direction::Unseal] {
            let on = direction == Direction::Seal;
            seal::require_site(&state, SiteAdmin::of(mem_user("root", true)).unwrap(), on)
                .await
                .unwrap();
            let job = jobs::begin(&state, &Target::All, direction, None)
                .await
                .unwrap();
            assert!(jobs::run_job(&state, job.id).await);
            let key: Option<i64> = sqlx::query_scalar("SELECT seal_key FROM media WHERE id=$1")
                .bind(FIRST)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(key.is_some(), on);
            assert_eq!(preview(&app, &path, "", StatusCode::OK).await, before);
            if on {
                file(&state, SECOND, &png(&halves(16, 16))).await;
                let new = publish(&app, SECOND, "private").await;
                let sealed: Option<i64> =
                    sqlx::query_scalar("SELECT seal_key FROM media WHERE id=$1")
                        .bind(SECOND)
                        .fetch_one(&state.db)
                        .await
                        .unwrap();
                assert!(sealed.is_some());
                preview(&app, &image_path(&new), "alice", StatusCode::OK).await;
                preview(&app, &image_path(&new), "bob", StatusCode::NOT_FOUND).await;
            }
        }
        temp.done(state).await;
    }
}

// WebM header, 100 ms segment, one 32x16 VP8 track and a single SimpleBlock.
// The server inspects the container and streams the sample without decoding it.
const WEBM: &[u8] = b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm\
    \x18\x53\x80\x67\xb7\x15\x49\xa9\x66\x87\x44\x89\x84\x42\xc8\x00\x00\
    \x16\x54\xae\x6b\x97\xae\x95\xd7\x81\x01\x83\x81\x01\x86\x85V_VP8\
    \xe0\x86\xb0\x81\x20\xba\x81\x10\
    \x1f\x43\xb6\x75\x8a\xe7\x81\x00\xa3\x85\x81\x00\x00\x80\x01";
const ALT: &str = "A bell rings once";
const CAPTIONS: &str = "WEBVTT\n\n00:00.000 --> 00:00.070\n[bell]\n";

fn mp3() -> Vec<u8> {
    let mut frame = [0_u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    frame.repeat(3)
}

fn no_upload_details(text: &str) {
    for private in [FIRST, SECOND, "original.png"] {
        assert!(!text.contains(private), "upload detail in {text}");
    }
}

async fn publish_stream(app: &Router, upload: &str) -> Value {
    let post = ok_body(
        app,
        "POST",
        "/me/posts",
        "alice",
        json!({"body":"Listen","audience":"public","media_upload":upload,
            "media_alt":ALT,"media_captions":CAPTIONS}),
    )
    .await;
    no_upload_details(&post.to_string());
    assert!(post.get("image").is_none());
    assert_eq!(post["media"]["alt"], ALT);
    assert_eq!(post["media"]["captions"], CAPTIONS);
    post
}

fn stream_path(post: &Value) -> String {
    format!(
        "/users/alice/posts/{}/media?revision={}",
        post["id"],
        post["media"]["revision"].as_str().unwrap()
    )
}

async fn stream(
    app: &Router,
    path: &str,
    token: &str,
    range: Option<&str>,
    status: StatusCode,
) -> (axum::http::HeaderMap, axum::body::Bytes) {
    let mut req = Request::builder()
        .uri(format!("/api/v1{path}"))
        .extension(ConnectInfo(
            "203.0.113.51:8080".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .header(header::IF_NONE_MATCH, "*");
    if !token.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(range) = range {
        req = req.header(header::RANGE, range);
    }
    let res = app
        .clone()
        .call(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), status, "{token} {path} {range:?}");
    let (parts, body) = res.into_parts();
    let headers = parts.headers;
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert!(!headers.contains_key(header::ETAG));
    assert!(!headers.contains_key(header::CONTENT_DISPOSITION));
    no_upload_details(&format!("{headers:?}"));
    if status.is_success() {
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(
            headers[header::CONTENT_SECURITY_POLICY],
            crate::api::media::MEDIA_CSP
        );
    }
    let bytes = to_bytes(body, 64 * 1024).await.unwrap();
    if status == StatusCode::NOT_FOUND {
        assert!(!headers.contains_key(header::CONTENT_RANGE));
        no_upload_details(&String::from_utf8_lossy(&bytes));
    }
    (headers, bytes)
}

#[tokio::test]
async fn hosted_streams_serve_verified_types_and_ranges_only_to_current_readers() {
    for (state, temp) in each_db("profile_stream_http").await {
        let app = setup(&state).await;
        let audio = mp3();
        for (id, data, kind, mime, width, height, duration, start) in [
            (
                FIRST,
                audio.as_slice(),
                "audio",
                "audio/mpeg",
                0,
                0,
                78,
                415,
            ),
            (SECOND, WEBM, "video", "video/webm", 32, 16, 100, 4),
        ] {
            // The upload helper deliberately labels both files as original.png.
            file(&state, id, data).await;
            let post = publish_stream(&app, id).await;
            let path = stream_path(&post);
            let media = &post["media"];
            assert_eq!(media["kind"], kind);
            assert_eq!(media["mime"], mime);
            assert_eq!(media["width"], width);
            assert_eq!(media["height"], height);
            assert_eq!(media["duration_ms"], duration);
            assert_eq!(media["size"], data.len());
            let (headers, bytes) = stream(&app, &path, "", None, StatusCode::OK).await;
            assert_eq!(headers[header::CONTENT_TYPE], mime);
            assert_eq!(bytes.as_ref(), data);
            let end = start + 6;
            let request = format!("bytes={start}-{end}");
            let past = format!("bytes={}-", data.len());
            for who in ["", "bob", "alice"] {
                let (headers, bytes) = stream(
                    &app,
                    &path,
                    who,
                    Some(&request),
                    StatusCode::PARTIAL_CONTENT,
                )
                .await;
                assert_eq!(headers[header::CONTENT_TYPE], mime);
                assert_eq!(
                    headers[header::CONTENT_RANGE],
                    format!("bytes {start}-{end}/{}", data.len())
                );
                assert_eq!(headers[header::CONTENT_LENGTH], "7");
                assert_eq!(bytes.as_ref(), &data[start..=end]);
                for endpoint in [format!("/media/{id}"), format!("/media/{id}/where")] {
                    assert_eq!(
                        call(&app, "GET", &endpoint, who, Value::Null).await.0,
                        StatusCode::NOT_FOUND
                    );
                }
            }
            let (headers, bytes) = stream(
                &app,
                &path,
                "",
                Some(&past),
                StatusCode::RANGE_NOT_SATISFIABLE,
            )
            .await;
            assert_eq!(
                headers[header::CONTENT_RANGE],
                format!("bytes */{}", data.len())
            );
            assert!(bytes.is_empty());

            let own = format!("/me/posts/{}", post["id"]);
            let private =
                ok_body(&app, "PATCH", &own, "alice", json!({"audience":"private"})).await;
            assert_eq!(private["media"], *media);
            for who in ["", "bob"] {
                stream(&app, &path, who, Some(&request), StatusCode::NOT_FOUND).await;
                // Even a known revision and unsatisfiable range must not reveal the size.
                stream(&app, &path, who, Some(&past), StatusCode::NOT_FOUND).await;
            }
            let (_, bytes) = stream(&app, &path, "alice", None, StatusCode::OK).await;
            assert_eq!(bytes.as_ref(), data);
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn stream_policy_changes_gate_metadata_bytes_and_replacement_but_allow_removal() {
    use crate::api::test_util::site_sets;

    for (state, temp) in each_db("profile_stream_policy").await {
        let app = setup(&state).await;
        file(&state, FIRST, &mp3()).await;
        file(&state, SECOND, WEBM).await;
        let post = publish_stream(&app, FIRST).await;
        let own = format!("/me/posts/{}", post["id"]);
        let link = format!("/users/alice/posts/{}", post["id"]);
        let first = stream_path(&post);
        let visible = ok_body(&app, "GET", &link, "bob", Value::Null).await;
        assert_eq!(visible["media"], post["media"]);
        no_upload_details(&visible.to_string());

        exception(&state.db, "bob", "post_audio", "false").await;
        let restricted = ok_body(&app, "GET", &link, "bob", Value::Null).await;
        assert!(restricted.get("media").is_none());
        preview(&app, &first, "bob", StatusCode::NOT_FOUND).await;
        stream(&app, &first, "", None, StatusCode::OK).await;
        site_sets(&state, json!({"guest_posts":false})).await;
        preview(&app, &first, "", StatusCode::NOT_FOUND).await;
        stream(&app, &first, "alice", None, StatusCode::OK).await;
        site_sets(&state, json!({"guest_posts":true})).await;

        exception(&state.db, "alice", "post_video", "false").await;
        let replace = json!({"media_upload":SECOND});
        assert_eq!(
            call(&app, "PATCH", &own, "alice", replace.clone()).await.0,
            StatusCode::FORBIDDEN
        );
        stream(&app, &first, "", None, StatusCode::OK).await;
        exception(&state.db, "alice", "post_video", "true").await;
        let changed = ok_body(&app, "PATCH", &own, "alice", replace).await;
        no_upload_details(&changed.to_string());
        let second = stream_path(&changed);
        assert_ne!(first, second);
        assert_eq!(changed["media"]["kind"], "video");
        assert!(changed["media"].get("captions").is_none());
        assert!(changed["media"].get("alt").is_none());
        preview(&app, &first, "alice", StatusCode::NOT_FOUND).await;
        // Bob's audio restriction does not limit video.
        let (_, bytes) = stream(&app, &second, "bob", None, StatusCode::OK).await;
        assert_eq!(bytes.as_ref(), WEBM);
        site_sets(&state, json!({"post_media":false})).await;
        preview(&app, &second, "", StatusCode::NOT_FOUND).await;
        preview(&app, &second, "bob", StatusCode::NOT_FOUND).await;
        let removed = ok_body(&app, "PATCH", &own, "alice", json!({"remove_image":true})).await;
        assert!(removed.get("media").is_none());
        site_sets(&state, json!({"post_media":true})).await;
        preview(&app, &second, "alice", StatusCode::NOT_FOUND).await;
        let restored = ok_body(&app, "GET", &link, "", Value::Null).await;
        assert!(restored.get("media").is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn streams_and_descriptions_expire_at_the_original_upload_deadline() {
    for (state, temp) in each_db("profile_stream_expiry").await {
        let state = state.with_clock(crate::clock::Clock::fixed(crate::db::now()));
        let app = setup(&state).await;
        file(&state, FIRST, WEBM).await;
        let deadline = state.clock.unix() + MEDIA_TTL_SECS;
        state.clock.advance(10);
        let post = publish_stream(&app, FIRST).await;
        assert_eq!(post["media"]["expires_at"], deadline);
        let path = stream_path(&post);
        state.clock.advance(deadline - state.clock.unix() - 1);
        stream(&app, &path, "", None, StatusCode::OK).await;
        state.clock.advance(1);
        preview(&app, &path, "", StatusCode::NOT_FOUND).await;
        let link = format!("/users/alice/posts/{}", post["id"]);
        let expired = ok_body(&app, "GET", &link, "", Value::Null).await;
        assert_eq!(expired["body"], post["body"]);
        assert!(expired.get("media").is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn sealed_stream_descriptions_survive_edits_and_site_unsealing() {
    for (state, temp) in each_db_keyed("profile_stream_seal").await {
        let app = setup(&state).await;
        seal::require_site(&state, SiteAdmin::of(mem_user("root", true)).unwrap(), true)
            .await
            .unwrap();
        let audio = mp3();
        file(&state, FIRST, &audio).await;
        let post = publish_stream(&app, FIRST).await;
        let own = format!("/me/posts/{}", post["id"]);
        let link = format!("/users/alice/posts/{}", post["id"]);
        let path = stream_path(&post);
        let edited = ok_body(&app, "PATCH", &own, "alice", json!({"body":"Updated"})).await;
        assert_eq!(edited["media"], post["media"]);
        for sealed in [true, false] {
            if !sealed {
                seal::require_site(
                    &state,
                    SiteAdmin::of(mem_user("root", true)).unwrap(),
                    false,
                )
                .await
                .unwrap();
                let job = jobs::begin(&state, &Target::All, Direction::Unseal, None)
                    .await
                    .unwrap();
                assert!(jobs::run_job(&state, job.id).await);
            }
            let (plain, record): (Option<String>, Option<Vec<u8>>) =
                sqlx::query_as("SELECT body,body_sealed FROM profile_post_av WHERE id=$1")
                    .bind(post["id"].as_i64().unwrap())
                    .fetch_one(&state.db)
                    .await
                    .unwrap();
            assert_eq!(plain.is_none(), sealed);
            assert_eq!(record.is_some(), sealed);
            let current = ok_body(&app, "GET", &link, "", Value::Null).await;
            assert_eq!(current["media"], post["media"]);
            no_upload_details(&current.to_string());
            let (_, bytes) = stream(
                &app,
                &path,
                "bob",
                Some("bytes=415-421"),
                StatusCode::PARTIAL_CONTENT,
            )
            .await;
            assert_eq!(bytes.as_ref(), &audio[415..=421]);
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn video_and_poster_are_claimed_and_withdrawn_together() {
    for (state, temp) in each_db("profile_stream_poster").await {
        let app = setup(&state).await;
        file(&state, FIRST, WEBM).await;
        file(&state, SECOND, &png(&halves(48, 24))).await;
        for rejected in [
            json!({"body":"video","media_upload":FIRST,"poster_upload":FIRST}),
            json!({"body":"video","media_upload":FIRST,"image_upload":SECOND}),
            json!({"body":"video","media_upload":FIRST,"poster_upload":SECOND,"media_captions":"not WebVTT"}),
        ] {
            assert_eq!(
                call(&app, "POST", "/me/posts", "alice", rejected).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let post = ok_body(
            &app,
            "POST",
            "/me/posts",
            "alice",
            json!({
                "body":"Watch","audience":"public","media_upload":FIRST,"poster_upload":SECOND,
                "media_alt":"A sunrise","media_captions":CAPTIONS
            }),
        )
        .await;
        no_upload_details(&post.to_string());
        let poster = &post["media"]["poster"];
        assert_eq!(poster["width"], 48);
        assert_eq!(poster["height"], 24);
        assert_ne!(poster["revision"], post["media"]["revision"]);
        let thumb = format!(
            "/users/alice/posts/{}/media?revision={}",
            post["id"],
            poster["revision"].as_str().unwrap()
        );
        preview(&app, &thumb, "", StatusCode::OK).await;
        let video = stream_path(&post);
        stream(&app, &video, "", None, StatusCode::OK).await;
        exception(&state.db, "bob", "post_video", "false").await;
        preview(&app, &thumb, "bob", StatusCode::NOT_FOUND).await;
        let own = format!("/me/posts/{}", post["id"]);
        ok_body(&app, "PATCH", &own, "alice", json!({"remove_image":true})).await;
        for path in [thumb, video] {
            preview(&app, &path, "alice", StatusCode::NOT_FOUND).await;
        }
        let retired: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM media WHERE id IN ($1,$2) AND disappear_at=0")
                .bind(FIRST)
                .bind(SECOND)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(retired, 2);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_image_can_have_an_accessible_description_without_changing_its_route() {
    for (state, temp) in each_db("profile_still_description").await {
        let app = setup(&state).await;
        file(&state, FIRST, &png(&halves(48, 24))).await;
        let post = ok_body(
            &app,
            "POST",
            "/me/posts",
            "alice",
            json!({
                "body":"Photo","audience":"public","image_upload":FIRST,"media_alt":"A garden"
            }),
        )
        .await;
        let path = image_path(&post);
        let public = ok_body(
            &app,
            "GET",
            &format!("/users/alice/posts/{}", post["id"]),
            "",
            Value::Null,
        )
        .await;
        assert_eq!(public["image"]["alt"], "A garden");
        assert!(public.get("media").is_none());
        preview(&app, &path, "", StatusCode::OK).await;
        temp.done(state).await;
    }
}
