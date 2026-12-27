//! In-process HTTP handlers, no sockets. Even an accidentally configured
//! operator endpoint has no network implementation in a unit test build.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::kubo::Command;
use super::*;
use crate::api::{
    media,
    test_util::{add_member, each_db_keyed},
};
use crate::db;

const ID: &str = "7d65801e8feaa0c551239f8680884c0a";
const PLAIN: &[u8] = b"private attachment that must never reach a public store unencrypted";

#[derive(Clone, Default)]
pub(super) struct Node(Arc<Mutex<NodeState>>);

#[derive(Default)]
struct NodeState {
    requests: usize,
    objects: HashMap<String, Vec<u8>>,
    wrong_ack: bool,
    wrong_body: bool,
    unavailable: bool,
    other_node: bool,
}

impl Node {
    pub(super) fn request(
        &self,
        command: Command<'_>,
        body: Option<Vec<u8>>,
    ) -> Result<(StatusCode, Vec<u8>), ApiError> {
        let mut node = self.0.lock().unwrap();
        node.requests += 1;
        if node.unavailable {
            return Err(unavailable());
        }
        let response = match command {
            Command::Identity => {
                json!({"ID": if node.other_node { "b".repeat(40) } else { "a".repeat(40) }})
            }
            Command::Put => {
                let request = body.expect("multipart");
                let split = request.windows(4).position(|p| p == b"\r\n\r\n").unwrap() + 4;
                let suffix = request.windows(4).rposition(|p| p == b"\r\n--").unwrap();
                let bytes = &request[split..suffix];
                for forbidden in [
                    PLAIN,
                    b"personal.txt",
                    ID.as_bytes(),
                    b"alice",
                    b"Bearer",
                    b"token-one",
                ] {
                    assert!(!request.windows(forbidden.len()).any(|w| w == forbidden));
                }
                let cid = rchat_netcard::raw_cid(bytes);
                node.objects.insert(cid.clone(), bytes.to_vec());
                json!({"Key": if node.wrong_ack { "wrong".into() } else { cid }, "Size":bytes.len()})
            }
            Command::Get(cid) => {
                let mut block = node.objects.get(cid).unwrap().clone();
                if node.wrong_body {
                    block[10] ^= 1;
                }
                return Ok((StatusCode::OK, block));
            }
            Command::Unpin(cid) => {
                node.objects.remove(cid);
                json!({"Pins":[cid]})
            }
        };
        Ok((StatusCode::OK, response.to_string().into_bytes()))
    }
}

async fn setup(state: &AppState) -> i64 {
    let db = &state.db;
    let now = state.clock.unix();
    db::NewUser::plain("alice").hash("x").add(db).await;
    add_member(db, "rchat", "alice", 0, 0, 1).await;
    for token in ["token-one", "token-two"] {
        sqlx::query(
            "INSERT INTO tokens(token,username,created_at,last_used_at) VALUES ($1,'alice',$2,$2)",
        )
        .bind(db::secret_key(token))
        .bind(now)
        .execute(db)
        .await
        .unwrap();
    }
    media::store_media(
        db,
        ID,
        "personal.txt",
        "text/plain",
        PLAIN.len() as i64,
        Some(PLAIN),
        "alice",
        now,
    )
    .await
    .unwrap();
    sqlx::query_scalar("INSERT INTO messages(channel_id,author,media_id,media_filename,content,created_at)
        SELECT id,'alice',$1,'personal.txt','',$2 FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1 RETURNING id")
        .bind(ID).bind(now).fetch_one(db).await.unwrap()
}

async fn approve(state: &AppState) {
    sqlx::query("INSERT INTO server_placement(server,class,allowed,dflt) VALUES ('rchat','attachment',$1,'instance')")
        .bind(r#"["instance","ipfs"]"#).execute(&state.db).await.unwrap();
}

async fn call(
    state: &AppState,
    token: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let request = Request::builder()
        .method(if body.is_some() {
            Method::POST
        } else {
            Method::DELETE
        })
        .uri(format!("/media/{ID}/ipfs{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
        .unwrap();
    let result = crate::infrastructure::strict_media_routes()
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(result.headers()[header::CACHE_CONTROL], "private, no-store");
    (
        result.status(),
        to_bytes(result.into_body(), MAX_BLOCK)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn consent(message: i64) -> Option<Value> {
    Some(json!({"message":message,"consent":true,"acknowledge_copies":true}))
}

async fn pin(state: &AppState, message: i64) -> Value {
    let (status, body) = call(state, "token-one", "", consent(message)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_pin_reserves_space_against_later_uploads_until_unpinned() {
    for (mut state, tmp) in each_db_keyed("ipfs_budget").await {
        let msg = setup(&state).await;
        approve(&state).await;
        state.ipfs = Kubo::isolated(Node::default());
        let receipt = pin(&state, msg).await;
        let now = state.clock.unix();
        let budget = PLAIN.len() as i64 + receipt["padded_size"].as_i64().unwrap();
        let file = db::media::NewFile {
            id: "00000000000000000000000000000001",
            filename: "later.txt",
            mime: "text/plain",
            size: 1,
            uploader: "alice",
            uploaded_at: now,
            budget,
            charged_to: None,
            charged_server: None,
            account: "alice",
            default_ttl: media::MEDIA_TTL_SECS,
        };
        let check = |adding| {
            media::check_budget(
                &state.db,
                media::Charge::own("alice"),
                adding,
                budget as u64,
                now,
            )
        };
        check(0).await.unwrap();
        assert!(check(1).await.is_err());
        let insert = || async {
            let mut conn = state.db.acquire().await.unwrap();
            db::media::add(&mut conn, &file).await.unwrap()
        };
        assert_eq!(insert().await, 0);
        let path = format!("/{}", receipt["pin"].as_str().unwrap());
        assert_eq!(
            call(&state, "token-one", &path, None).await.0,
            StatusCode::OK
        );
        check(1).await.unwrap();
        assert_eq!(insert().await, 1);
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn explicit_approval_and_a_live_session_are_required_before_any_rpc() {
    for (mut state, tmp) in each_db_keyed("ipfs_permissions").await {
        let msg = setup(&state).await;
        assert_eq!(
            call(&state, "token-one", "", consent(msg)).await.0,
            StatusCode::FORBIDDEN
        );
        let node = Node::default();
        state.ipfs = Kubo::isolated(node.clone());
        assert_eq!(
            call(&state, "token-one", "", consent(msg)).await.0,
            StatusCode::FORBIDDEN
        );
        approve(&state).await;
        for (allow, retain) in [(false, true), (true, false)] {
            let body = json!({"message":msg,"consent":allow,"acknowledge_copies":retain});
            assert_eq!(
                call(&state, "token-one", "", Some(body)).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(node.0.lock().unwrap().requests, 0);
        let receipt = pin(&state, msg).await;
        let cid = receipt["cid"].as_str().unwrap();
        let copy = node.0.lock().unwrap().objects[cid].clone();
        assert_eq!(receipt["padded_size"], copy.len());
        assert_eq!(cid, rchat_netcard::raw_cid(&copy));
        let path = format!("/{}", receipt["pin"].as_str().unwrap());
        let open = format!("{path}/open");
        let proof = Some(json!({"receipt":receipt["receipt"]}));
        let before = node.0.lock().unwrap().requests;
        assert_eq!(
            call(&state, "token-two", &open, proof.clone()).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&state, "token-one", &open, Some(json!({"receipt":"wrong"})))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(node.0.lock().unwrap().requests, before);
        assert_eq!(
            call(&state, "token-one", &open, proof.clone()).await,
            (StatusCode::OK, PLAIN.to_vec())
        );
        node.0.lock().unwrap().wrong_body = true;
        assert_eq!(
            call(&state, "token-one", &open, proof.clone()).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        node.0.lock().unwrap().unavailable = true;
        assert_eq!(
            call(&state, "token-one", &path, None).await.0,
            StatusCode::OK
        );
        assert_eq!(
            call(&state, "token-one", &open, proof).await.0,
            StatusCode::NOT_FOUND
        );
        assert!(!node.0.lock().unwrap().objects.is_empty());
        node.0.lock().unwrap().unavailable = false;
        sqlx::query("UPDATE media_ipfs_blocks SET retry_at=0")
            .execute(&state.db)
            .await
            .unwrap();
        sweep(&state).await.unwrap();
        assert!(node.0.lock().unwrap().objects.is_empty());
        assert!(db::media::exists(&state.db, ID).await.unwrap());
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn interrupted_writes_and_deleted_messages_leave_only_cleanup_work() {
    for (mut state, tmp) in each_db_keyed("ipfs_orphan").await {
        let msg = setup(&state).await;
        approve(&state).await;
        let node = Node::default();
        state.ipfs = Kubo::isolated(node.clone());
        node.0.lock().unwrap().wrong_ack = true;
        assert_eq!(
            call(&state, "token-one", "", consent(msg)).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let active: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_ipfs_pins")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(active, 0);
        sqlx::query("UPDATE media_ipfs_blocks SET retry_at=0")
            .execute(&state.db)
            .await
            .unwrap();
        sweep(&state).await.unwrap();
        assert!(node.0.lock().unwrap().objects.is_empty());
        node.0.lock().unwrap().wrong_ack = false;
        let _ = pin(&state, msg).await;
        sqlx::query("DELETE FROM messages WHERE id=$1")
            .bind(msg)
            .execute(&state.db)
            .await
            .unwrap();
        node.0.lock().unwrap().other_node = true;
        assert!(sweep(&state).await.is_err());
        assert!(!node.0.lock().unwrap().objects.is_empty());
        node.0.lock().unwrap().other_node = false;
        sqlx::query("UPDATE media_ipfs_blocks SET retry_at=0")
            .execute(&state.db)
            .await
            .unwrap();
        sweep(&state).await.unwrap();
        assert!(node.0.lock().unwrap().objects.is_empty());
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn pins_read_the_named_store_only_and_keep_the_original_session_gate() {
    use crate::api::media::s3_stub::Stub;
    use crate::infrastructure::placement::buckets::Stores;
    for (mut state, tmp) in each_db_keyed("ipfs_named_source").await {
        let msg = setup(&state).await;
        approve(&state).await;
        let node = Node::default();
        state.ipfs = Kubo::isolated(node.clone());
        let (other, default_bucket) = Stub::start().await;
        let (correct, bucket) = Stub::start().await;
        state.s3 = Some(default_bucket.into());
        other.put(
            &format!("media/{ID}"),
            ("text/plain".into(), vec![0; PLAIN.len()]),
        );
        correct.put(
            &format!("media/{ID}"),
            ("text/plain".into(), PLAIN.to_vec()),
        );
        sqlx::query("UPDATE media SET data=NULL WHERE id=$1")
            .bind(ID)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM media_chunks WHERE media_id=$1")
            .bind(ID)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO media_store_refs(media_id,store,recorded_at) VALUES($1,'archive',1)",
        )
        .bind(ID)
        .execute(&state.db)
        .await
        .unwrap();
        assert_eq!(
            call(&state, "token-one", "", consent(msg)).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(node.0.lock().unwrap().requests, 0);
        state.named_stores =
            std::sync::Arc::new(Stores::from([("archive".to_string(), bucket.into())]));
        let receipt = pin(&state, msg).await;
        let path = format!("/{}/open", receipt["pin"].as_str().unwrap());
        let body = Some(json!({"receipt":receipt["receipt"]}));
        assert_eq!(
            call(&state, "token-two", &path, body.clone()).await.0,
            StatusCode::NOT_FOUND
        );
        let (code, bytes) = call(&state, "token-one", &path, body).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(bytes, PLAIN);
        tmp.done(state).await;
    }
}
