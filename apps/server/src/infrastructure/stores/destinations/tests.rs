//! In-process requests and local database fixtures only.
use super::*;
use crate::api::test_util::{add_member, each_db_keyed};
use crate::db::{self, Db};
use axum::http::Request;
use serde_json::json;
use tower::ServiceExt as _;

const ID: &str = "9f86d081884c7d659a2feaa0c55ad015";

async fn setup(state: &AppState, bytes: &[u8]) -> i64 {
    let db = &state.db;
    let now = state.clock.unix();
    for name in ["alice", "bob"] {
        db::NewUser::plain(name).hash("x").add(db).await;
        add_member(db, "rchat", name, 0, 0, 1).await;
    }
    for (name, token) in [("alice", "one"), ("alice", "two"), ("bob", "other")] {
        sqlx::query(
            "INSERT INTO tokens(token, username, created_at, last_used_at) VALUES ($1,$2,$3,$3)",
        )
        .bind(db::secret_key(token))
        .bind(name)
        .bind(now)
        .execute(db)
        .await
        .expect("token");
    }
    let channel: i64 = sqlx::query_scalar(
        "SELECT id FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1",
    )
    .fetch_one(db)
    .await
    .expect("channel");
    media::store_media(
        db,
        ID,
        "personal-name.txt",
        "text/plain",
        bytes.len() as i64,
        Some(bytes),
        "alice",
        now,
    )
    .await
    .expect("uploaded file");
    sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,media_id,media_filename,created_at)
        VALUES($1,'alice','',$2,'personal-name.txt',$3) RETURNING id",
    )
    .bind(channel)
    .bind(ID)
    .bind(now)
    .fetch_one(db)
    .await
    .expect("message")
}

async fn request(
    state: &AppState,
    token: &str,
    path: &str,
    data: Option<Vec<u8>>,
) -> (StatusCode, Vec<u8>) {
    let kind = if path.ends_with("/open") {
        BINARY
    } else {
        "application/json"
    };
    let req = Request::builder()
        .method(if data.is_some() {
            Method::POST
        } else {
            Method::DELETE
        })
        .uri(format!("/media/{ID}/device-pins{path}"))
        .header(header::CONTENT_TYPE, kind)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(data.unwrap_or_default()))
        .unwrap();
    let response = crate::infrastructure::strict_media_routes()
        .with_state(state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let status = response.status();
    let bytes = to_bytes(response.into_body(), MAX_BLOCK)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

fn consent(message: i64, allowed: bool) -> Option<Vec<u8>> {
    Some(
        json!({"message":message, "consent":allowed})
            .to_string()
            .into_bytes(),
    )
}

async fn create(state: &AppState, message: i64) -> (String, Vec<u8>) {
    let (status, bytes) = request(state, "one", "", consent(message, true)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    (format!("/{}", hex::encode(&bytes[..16])), bytes)
}

async fn grants(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM media_device_pins")
        .fetch_one(db)
        .await
        .expect("grants")
}

#[test]
fn padding_and_the_wrapped_key_count_against_the_block_limit() {
    assert!(block::length(15 * 65536).unwrap() <= MAX_BLOCK);
    assert!(block::length(15 * 65536 + 1).is_err());
    assert!(block::length(usize::MAX).is_err());
}

#[tokio::test]
async fn a_device_pin_is_private_authenticated_and_revocable() {
    for (state, tmp) in each_db_keyed("device_pin_roundtrip").await {
        let plain = b"private attachment data".repeat(5000);
        let msg = setup(&state, &plain).await;
        assert_eq!(
            request(&state, "one", "", consent(msg, false)).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            request(&state, "other", "", consent(msg, true)).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(grants(&state.db).await, 0);
        let (path, block) = create(&state, msg).await;
        assert_eq!(block.len(), block::length(plain.len()).unwrap());
        for hidden in ["personal-name.txt", "private attachment data", "alice", ID] {
            assert!(
                !block
                    .windows(hidden.len())
                    .any(|part| part == hidden.as_bytes())
            );
        }
        let open = format!("{path}/open");
        for who in ["other", "two"] {
            assert_eq!(
                request(&state, who, &open, Some(block.clone())).await.0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(request(&state, who, &path, None).await.0, StatusCode::OK);
        }
        for at in [0, 20, block.len() / 2, block.len() - 1] {
            let mut bad = block.clone();
            bad[at] ^= 1;
            assert_eq!(
                request(&state, "one", &open, Some(bad)).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            request(&state, "one", &open, Some(block.clone())).await,
            (StatusCode::OK, plain)
        );
        sqlx::query("INSERT INTO server_placement(server,class,allowed,dflt,clear) VALUES ('rchat','attachment',$1,'instance',0)")
            .bind(r#"["instance"]"#).execute(&state.db).await.unwrap();
        assert_eq!(
            request(&state, "one", &open, Some(block.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(request(&state, "one", &path, None).await.0, StatusCode::OK);
        assert_eq!(grants(&state.db).await, 0);
        assert_eq!(
            request(&state, "one", &open, Some(block)).await.0,
            StatusCode::NOT_FOUND
        );
        assert!(db::media::exists(&state.db, ID).await.unwrap());
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn changed_access_expiry_and_sign_out_revoke_device_reads() {
    for (state, tmp) in each_db_keyed("device_pin_deadline").await {
        let msg = setup(&state, b"old copy").await;
        let (path, bytes) = create(&state, msg).await;
        let open = format!("{path}/open");
        sqlx::query("UPDATE messages SET media_removed=1 WHERE id=$1")
            .bind(msg)
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            request(&state, "one", &open, Some(bytes.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        sqlx::query("UPDATE messages SET media_removed=0 WHERE id=$1")
            .bind(msg)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE media_device_pins SET expires_at=1")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            request(&state, "one", &open, Some(bytes)).await.0,
            StatusCode::NOT_FOUND
        );
        sweep(&state).await.unwrap();
        assert_eq!(grants(&state.db).await, 0);
        let _ = create(&state, msg).await;
        sweep(&state).await.unwrap();
        assert_eq!(grants(&state.db).await, 1);
        sqlx::query("DELETE FROM tokens WHERE token=$1")
            .bind(db::secret_key("one"))
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(grants(&state.db).await, 0);
        tmp.done(state).await;
    }
}
