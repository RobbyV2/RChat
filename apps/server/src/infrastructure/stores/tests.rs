//! Exercise the real handlers in memory. No listener or outside service is used.

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use axum::routing::post;
use rchat_placement::{Exposure, KeyHome};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::api::media::{self as uploads, stored::Details};
use crate::api::test_util::{add_member, done, temp_state};

#[test]
fn only_the_absent_and_explicit_defaults_inherit_shipped_rules() {
    validate_site("default").expect("reset");
    let implicit = configured(None, 17).expect("initial site");
    let explicit = configured(Some("default"), 17).expect("reset site");
    assert_eq!(implicit, explicit);
    assert_eq!(explicit.rows, shipped_site(17).rows);
    assert_eq!(
        explicit.ready,
        std::collections::BTreeSet::from([Store::Instance])
    );
    for raw in ["", "{}", r#"{"v":1,"rows":[]}"#, "broken"] {
        assert!(validate_site(raw).is_err());
        assert!(configured(Some(raw), 17).is_err());
    }
}

#[test]
fn an_explicit_destination_cannot_fall_back_and_size_is_bound() {
    let policy = Policy {
        site: configured(None, 7).expect("default"),
        place: None,
    };
    for store in [Store::Arweave, Store::Ipfs, Store::Own, Store::Peers] {
        let decide = |choice| policy.placement(Class::Attachment, Level::Plain, 7, choice);
        assert!(
            decide(Choice {
                store: Some(store),
                saved: Some(Store::Instance)
            })
            .is_err()
        );
        let allowed = decide(Choice {
            store: None,
            saved: Some(store),
        })
        .expect("saved preference");
        assert_eq!(allowed.store(), Store::Instance);
        assert!(require_instance(&allowed, 6).is_err());
        assert!(require_instance(&allowed, 8).is_err());
    }
    let large = policy
        .placement(Class::Attachment, Level::Plain, 8, Choice::default())
        .expect_err("cap");
    assert_eq!(large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let mut ask = policy.ask(Class::Attachment, Level::Plain, 7, Choice::default());
    let other = shipped_site(7);
    ask.site = Some(&other);
    ask.this_upload = Some(Store::Ipfs);
    let outside = decide(&ask).expect("a model with IPFS enabled");
    assert!(require_instance(&outside, 7).is_err());
}

async fn setup(state: &AppState) {
    for (name, admin) in [("alice", 1), ("bob", 0)] {
        db::NewUser::plain(name).hash("x").add(&state.db).await;
        add_member(&state.db, "rchat", name, admin, 0, 1).await;
        sqlx::query(
            "INSERT INTO tokens(token, username, created_at, last_used_at) VALUES ($1, $2, $3, $3)",
        )
        .bind(db::secret_key(&format!("tok-{name}")))
        .bind(name)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .expect("session");
    }
}

async fn call(
    state: &AppState,
    who: &str,
    method: Method,
    path: &str,
    data: Option<Value>,
) -> (StatusCode, Value) {
    let (kind, body) = match data {
        Some(value) => ("application/json", Body::from(value.to_string())),
        None if method == Method::POST => (
            "multipart/form-data; boundary=x",
            Body::from(
                "--x\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.ogg\"\r\nContent-Type: audio/ogg\r\n\r\nhello\r\n--x--\r\n",
            ),
        ),
        None => ("application/json", Body::empty()),
    };
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer tok-{who}"))
        .header(header::CONTENT_TYPE, kind)
        .body(body)
        .expect("request");
    let answer = routes()
        .merge(crate::infrastructure::media_routes())
        .route("/media", post(uploads::upload_media))
        .with_state(state.clone())
        .oneshot(request)
        .await
        .expect("handler");
    if path != "/media" && !path.starts_with("/media?") {
        assert_eq!(answer.headers()[header::CACHE_CONTROL], "private, no-store");
    }
    let status = answer.status();
    let bytes = to_bytes(answer.into_body(), 65536).await.expect("body");
    let value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    (status, value)
}

async fn write_site(state: &AppState, value: &str) {
    sqlx::query("INSERT INTO settings(key, value) VALUES ($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(CONTROL).bind(value).execute(&state.db).await.expect("site setting");
}

#[tokio::test]
async fn upload_and_where_agree_and_the_metadata_follows_the_reader_gate() {
    let (state, path) = temp_state("stores_upload").await;
    setup(&state).await;
    let (code, menu) = call(
        &state,
        "alice",
        Method::GET,
        "/storage/offer?class=voice_message&own_node=true",
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{menu}");
    assert_eq!(menu["selected"], "instance");
    for item in menu["stores"].as_array().expect("destinations") {
        assert_eq!(item["available"], item["store"] == "instance");
        if item["available"] == false {
            assert!(item["reason"].is_string());
        }
    }
    for (query, expected) in [
        ("store=arweave", StatusCode::FORBIDDEN),
        ("store=own", StatusCode::FORBIDDEN),
        ("store=ipfs", StatusCode::FORBIDDEN),
        ("class=client_build", StatusCode::BAD_REQUEST),
        ("store=other", StatusCode::BAD_REQUEST),
    ] {
        let (code, answer) = call(
            &state,
            "alice",
            Method::POST,
            &format!("/media?{query}"),
            None,
        )
        .await;
        assert_eq!(code, expected, "{answer}");
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media")
        .fetch_one(&state.db)
        .await
        .expect("count");
    assert_eq!(count, 0);
    let (code, uploaded) = call(
        &state,
        "alice",
        Method::POST,
        "/media?class=voice_message&saved=ipfs",
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{uploaded}");
    let id = uploaded["id"].as_str().expect("media reference");
    let url = format!("/media/{id}/where");
    let (code, info) = call(&state, "alice", Method::GET, &url, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(info, uploaded["placement"]);
    assert_eq!(
        info,
        json!({"class":"voice_message","store":"instance","exposure":"clear","tier":null,"cid":null,"padded_size":5})
    );
    let hidden = call(&state, "bob", Method::GET, &url, None).await;
    assert_eq!(hidden.0, StatusCode::NOT_FOUND);
    assert_eq!(
        hidden,
        call(&state, "bob", Method::GET, "/media/unknown/where", None).await
    );
    sqlx::query("UPDATE media SET disappear_at=1 WHERE id=$1")
        .bind(id)
        .execute(&state.db)
        .await
        .expect("expire");
    assert_eq!(
        call(&state, "alice", Method::GET, &url, None).await.0,
        StatusCode::NOT_FOUND
    );
    done(state, path).await;
}

#[tokio::test]
async fn managers_can_repair_stale_rules_and_a_later_site_force_wins() {
    let (state, path) = temp_state("stores_rules").await;
    setup(&state).await;
    let channel: i64 =
        sqlx::query_scalar("SELECT id FROM channels WHERE server='rchat' ORDER BY id LIMIT 1")
            .fetch_one(&state.db)
            .await
            .expect("channel");
    let url = "/servers/rchat/storage";
    let mismatch = format!("/storage/offer?class=attachment&server=another&channel={channel}");
    assert_eq!(
        call(&state, "alice", Method::GET, &mismatch, None).await.0,
        StatusCode::NOT_FOUND
    );
    let (code, file) = call(&state, "alice", Method::POST, "/media", None).await;
    assert_eq!(code, StatusCode::OK, "{file}");
    let id = file["id"].as_str().expect("earlier upload");
    let table = json!({"v":1,"rows":[{"class":"attachment","allowed":["ipfs"],"default":"ipfs","forced":"ipfs","clear_when_public":false}]});
    let hidden = call(&state, "bob", Method::PUT, url, Some(table.clone())).await;
    assert_eq!(hidden.0, StatusCode::NOT_FOUND);
    assert_eq!(
        hidden,
        call(
            &state,
            "bob",
            Method::PUT,
            "/servers/unknown/storage",
            Some(table.clone())
        )
        .await
    );
    let (code, saved) = call(&state, "alice", Method::PUT, url, Some(table.clone())).await;
    assert_eq!(code, StatusCode::OK, "{saved}");
    assert_eq!(saved, table);
    let bad =
        json!({"v":1,"rows":[{"class":"attachment","allowed":["arweave"],"default":"arweave"}]});
    assert_eq!(
        call(&state, "alice", Method::PUT, url, Some(bad)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(call(&state, "alice", Method::GET, url, None).await.1, table);
    let upload = format!("/media?place=c:{channel}");
    let menu = format!("/storage/offer?class=attachment&channel={channel}");
    let (code, options) = call(&state, "alice", Method::GET, &menu, None).await;
    assert_eq!(code, StatusCode::OK, "{options}");
    assert!(options["selected"].is_null());
    let (code, refusal) = call(&state, "alice", Method::POST, &upload, None).await;
    assert_eq!(options["reason"], refusal["error"]);
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{refusal}");
    assert!(
        refusal["error"]
            .as_str()
            .is_some_and(|s| s.contains("paused"))
    );
    assert!(
        at_send(
            &mut state.db.acquire().await.expect("connection"),
            Some(channel),
            id
        )
        .await
        .is_err()
    );
    let mut policy =
        serde_json::to_value(status(&state).await.expect("status").placement).expect("rows");
    let rule = policy["rows"]
        .as_array_mut()
        .expect("rows")
        .iter_mut()
        .find(|row| row["class"] == "attachment")
        .expect("attachments");
    rule["forced"] = json!("instance");
    let raw = policy.to_string();
    validate_site(&raw).expect("round trip");
    write_site(&state, &raw).await;
    assert_eq!(status(&state).await.expect("status").overridden_servers, 1);
    assert_eq!(
        call(&state, "alice", Method::POST, &upload, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&state, "alice", Method::PUT, url, Some(table)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &state,
            "alice",
            Method::PUT,
            url,
            Some(json!({"v":1,"rows":[]}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(status(&state).await.expect("status").overridden_servers, 0);
    write_site(&state, "default").await;
    assert_eq!(
        status(&state).await.expect("reset").ready,
        [Store::Instance]
    );
    done(state, path).await;
}

#[tokio::test]
async fn envelope_placement_refuses_plain_bytes_and_preserves_device_ciphertext() {
    use crate::api::access::switches::On;
    let (state, path) = temp_state("stores_envelope").await;
    setup(&state).await;
    let body = b"opaque bytes";
    let encrypted = Details::Sealed.stored_bytes(body).await.expect("body");
    let (plan, body_bytes) = prepare(
        &state.db,
        None,
        Class::Attachment,
        Choice::default(),
        false,
        100,
        encrypted,
    )
    .await
    .expect("plan");
    assert_eq!(plan.exposure(), Exposure::Ciphertext(KeyHome::Envelope));
    let plain = Details::Keep.stored_bytes(body).await.expect("plain");
    let on = On::fixture();
    let write = |data| {
        uploads::save_within(
            &state,
            &on,
            &plan,
            None,
            "file",
            "application/octet-stream",
            data,
            "alice",
            uploads::Charge::own("alice"),
            0,
            None,
        )
    };
    assert!(write(&plain).await.is_err());
    let (id, _) = write(&body_bytes).await.expect("stored");
    let record: (i64, Option<String>, Vec<u8>) = sqlx::query_as(
        "SELECT m.e2ee, m.thumbhash, c.data FROM media m JOIN media_chunks c ON c.media_id=m.id WHERE m.id=$1",
    ).bind(id).fetch_one(&state.db).await.expect("file");
    assert_eq!(record, (1, None, body.to_vec()));
    done(state, path).await;
}

#[tokio::test]
async fn a_denied_picture_replacement_keeps_the_previous_image() {
    use crate::api::{Authed, avatars, test_util::mem_user};
    use axum::extract::{Query, State};
    use axum::http::HeaderMap;
    use rchat_avatar::samples::{halves, png};

    let (state, path) = temp_state("stores_picture").await;
    setup(&state).await;
    let upload = |options| {
        avatars::put_my_avatar(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Query(serde_json::from_value(options).expect("options")),
            HeaderMap::new(),
            Body::from(png(&halves(64, 64))),
        )
    };
    let first = upload(json!({}))
        .await
        .expect("first picture")
        .0
        .user
        .avatar_image;
    assert!(first.is_some());
    let denied = upload(json!({"store":"ipfs"}))
        .await
        .err()
        .expect("no external write");
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    write_site(&state, "broken").await;
    let denied = upload(json!({}))
        .await
        .err()
        .expect("invalid policy must fail closed");
    assert_eq!(denied.status(), StatusCode::SERVICE_UNAVAILABLE);
    let user = db::get_user(&state.db, "alice")
        .await
        .expect("user")
        .expect("alice");
    assert_eq!(user.avatar_image, first);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM avatar_images")
        .fetch_one(&state.db)
        .await
        .expect("pictures");
    assert_eq!(count, 1);
    done(state, path).await;
}
