//! In-process Curio protocol fixture. No listener, wallet, chain, or gateway.

use std::sync::{Arc, Mutex};

use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::*;
use crate::api::test_util::{
    add_member, each_db_keyed,
    identity::{call, ok_body},
};

const UPLOAD: &str = "/pdp/piece/upload/f8ed9116-29dc-4607-80ec-0ebc583c36c8";

#[derive(Default)]
struct Parked {
    calls: usize,
    cid: String,
    bytes: Vec<u8>,
    location: Option<&'static str>,
    bad_lookup: bool,
    bad_bytes: bool,
    oversized: bool,
}

type Emulator = Arc<Mutex<Parked>>;

async fn receive(State(parked): State<Emulator>, request: Request<Body>) -> Response {
    let (head, body) = request.into_parts();
    let bytes = to_bytes(body, MAX_BLOCK + 98).await.unwrap();
    let path = head.uri.path_and_query().unwrap().as_str();
    if path.starts_with("/pdp/") {
        assert_eq!(
            head.headers[header::AUTHORIZATION],
            "Bearer isolated-pdp-service"
        );
    } else {
        assert!(!head.headers.contains_key(header::AUTHORIZATION));
    }
    if !bytes.is_empty() {
        assert_eq!(
            head.headers[header::CONTENT_LENGTH],
            bytes.len().to_string()
        );
    }
    let mut stored = parked.lock().unwrap();
    stored.calls += 1;
    match (head.method, path) {
        (Method::POST, "/pdp/piece") => {
            assert_eq!(head.headers[header::CONTENT_TYPE], "application/json");
            let data: Value = serde_json::from_slice(&bytes).unwrap();
            let cid = data["pieceCid"].as_str().unwrap();
            assert!(cid.starts_with("bafkzcib"));
            assert_eq!(data, json!({"pieceCid":cid}));
            if !stored.bytes.is_empty() {
                assert_eq!(cid, stored.cid);
                return Json(data).into_response();
            }
            stored.cid = cid.to_owned();
            (
                StatusCode::CREATED,
                [(header::LOCATION, stored.location.unwrap_or(UPLOAD))],
            )
                .into_response()
        }
        (Method::PUT, UPLOAD) => {
            assert_eq!(
                head.headers[header::CONTENT_TYPE],
                "application/octet-stream"
            );
            assert!(stored.bytes.is_empty());
            assert!(!stored.cid.is_empty());
            for secret in [
                b"local test content".as_slice(),
                b"sample.txt",
                b"private-session",
            ] {
                assert!(!bytes.windows(secret.len()).any(|w| w == secret));
            }
            stored.bytes = bytes.to_vec();
            StatusCode::NO_CONTENT.into_response()
        }
        (Method::GET, path) if path == format!("/pdp/piece/?pieceCid={}", stored.cid) => {
            assert!(!stored.bytes.is_empty());
            let cid = if stored.bad_lookup {
                "wrong"
            } else {
                &stored.cid
            };
            Json(json!({"pieceCid":cid})).into_response()
        }
        (Method::GET, path) if path == format!("/public/{}", stored.cid) => {
            let mut data = stored.bytes.clone();
            if stored.bad_bytes {
                data[0] ^= 1;
            }
            if stored.oversized {
                data.push(0);
            }
            data.into_response()
        }
        (method, _) => panic!("unexpected provider request {method} {path}"),
    }
}

fn emulator() -> (Provider, Emulator) {
    let parked = Emulator::default();
    let router = Router::new().fallback(receive).with_state(parked.clone());
    (Provider::isolated(router), parked)
}

#[test]
fn staging_requires_a_literal_calibration_origin_and_a_service_token() {
    // Structurally valid EdDSA JWT header, no signature or real credential.
    let token = Some("eyJhbGciOiJFZERTQSJ9.e30.AAAA");
    let local = Some("http://127.0.0.1:7777");
    assert!(
        !Provider::configured("mainnet", None, None)
            .unwrap()
            .configured_locally()
    );
    assert!(Provider::configured("mainnet", local, token).is_err());
    assert!(Provider::configured("calibration", local, None).is_err());
    assert!(Provider::configured("calibration", local, Some("invalid")).is_err());
    assert!(Provider::configured("calibration", None, token).is_err());
    for address in [
        "http://127.0.0.1:7777/pdp",
        "http://localhost:7777",
        "http://127.0.0.2:7777",
        "http://127.0.0.1:7777@other",
        "http://[::1]:0",
        "http://[::1]:7777?secret=1",
    ] {
        assert!(Provider::configured("calibration", Some(address), token).is_err());
    }
    for origin in ["http://127.0.0.1:7777", "http://[::1]:7777/"] {
        assert!(
            Provider::configured("calibration", Some(origin), token)
                .unwrap()
                .configured_locally()
        );
    }
}

#[tokio::test]
async fn classic_store_checks_the_receipt_and_the_complete_readback_on_each_attempt() {
    let (provider, record) = emulator();
    let piece = Piece::from_block(&[22; 600]).unwrap();
    let verify = || provider.store(&piece, std::future::ready(Ok(())));
    verify().await.unwrap();
    {
        let stored = record.lock().unwrap();
        assert_eq!(stored.calls, 4);
        assert_eq!(stored.cid, piece.cid);
        assert_eq!(stored.bytes, piece.bytes);
    }
    // The provider already has this piece. No PUT is necessary.
    verify().await.unwrap();
    assert_eq!(record.lock().unwrap().calls, 7);
    record.lock().unwrap().bad_lookup = true;
    assert!(verify().await.is_err());
    record.lock().unwrap().bad_lookup = false;
    record.lock().unwrap().bad_bytes = true;
    assert!(verify().await.is_err());
    record.lock().unwrap().bad_bytes = false;
    record.lock().unwrap().oversized = true;
    assert!(verify().await.is_err());
}

#[tokio::test]
async fn foreign_locations_or_revocation_after_reservation_stop_before_put() {
    let piece = Piece::from_block(&[19; 256]).unwrap();
    for location in [
        "http://example.test/pdp/piece/upload/f8ed9116-29dc-4607-80ec-0ebc583c36c8",
        "/pdp/piece/upload/../../data-sets",
        "/pdp/piece/upload/f8ed9116-29dc-4607-80ec-0ebc583c36c8?extra=1",
    ] {
        let (provider, record) = emulator();
        record.lock().unwrap().location = Some(location);
        assert!(
            provider
                .store(&piece, std::future::ready(Ok(())))
                .await
                .is_err()
        );
        assert_eq!(record.lock().unwrap().calls, 1);
    }
    let (provider, record) = emulator();
    assert!(
        provider
            .store(&piece, std::future::ready(Err(not_found())))
            .await
            .is_err()
    );
    assert_eq!(record.lock().unwrap().calls, 1);
}

const MEDIA: &str = "7d65801e8feaa0c551239f8680884c0a";
const TOKEN: &str = "private-session";

async fn setting(state: &AppState, key: &str, value: &str) {
    sqlx::query(
        "INSERT INTO settings(key,value) VALUES($1,$2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(&state.db)
    .await
    .unwrap();
}

async fn fixture(state: &AppState) -> (i64, i64) {
    let db = &state.db;
    let now = state.clock.unix();
    crate::db::NewUser::plain("alice").hash("x").add(db).await;
    add_member(db, "rchat", "alice", 0, 0, 1).await;
    for token in [TOKEN, "different-session"] {
        sqlx::query(
            "INSERT INTO tokens(token,username,created_at,last_used_at) VALUES ($1,'alice',$2,$2)",
        )
        .bind(crate::db::secret_key(token))
        .bind(now)
        .execute(db)
        .await
        .unwrap();
    }
    let bytes = b"local test content";
    crate::api::media::store_media(
        db,
        MEDIA,
        "sample.txt",
        "text/plain",
        bytes.len() as i64,
        Some(bytes),
        "alice",
        now,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO server_placement(server,class,allowed,dflt)
         VALUES('rchat','attachment',$1,'instance')",
    )
    .bind(r#"["instance","ipfs"]"#)
    .execute(db)
    .await
    .unwrap();
    sqlx::query_as(
        "INSERT INTO messages(channel_id,author,media_id,media_filename,content,created_at)
         SELECT id,'alice',$1,'sample.txt','',$2 FROM channels
         WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1 RETURNING id,channel_id",
    )
    .bind(MEDIA)
    .bind(now)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn staging_needs_fresh_consent_an_active_ipfs_grant_and_an_immediate_site_rule() {
    use crate::infrastructure::{stores, strict_media_routes};
    for (mut state, temp) in each_db_keyed("filecoin_stage").await {
        let (provider, record) = emulator();
        state.filecoin = provider;
        state.ipfs = public::isolated_staging_node();
        let (message, channel) = fixture(&state).await;
        let app = Router::new()
            .nest("/api/v1", strict_media_routes().merge(stores::routes()))
            .with_state(state.clone());
        let base = format!("/media/{MEDIA}/ipfs");
        let pin = ok_body(
            &app,
            "POST",
            &base,
            TOKEN,
            json!({
                "message":message, "consent":true, "acknowledge_copies":true
            }),
        )
        .await;
        let handle = format!("{base}/{}", pin["pin"].as_str().unwrap());
        let stage = format!("{handle}/filecoin");
        let body = json!({"receipt":pin["receipt"],"consent":true,"acknowledge_temporary":true});
        let mut table =
            serde_json::to_value(stores::status(&state).await.unwrap()).unwrap()["placement"]
                .clone();
        for (days, min, cap) in [(1, "0", "1"), (0, "4", "1"), (0, "0", "0"), (0, "0", "1")] {
            let attachment = table["rows"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|row| row["class"] == "attachment")
                .unwrap();
            attachment["tiers"] = json!({"warm_after_days":days,"cold_after_days":null});
            setting(&state, "storage_placement", &table.to_string()).await;
            setting(&state, "filecoin_min_mib", min).await;
            setting(&state, "filecoin_spend_cap_month", cap).await;
            let offer = ok_body(
                &app,
                "GET",
                &format!("/storage/offer?class=attachment&channel={channel}"),
                TOKEN,
                Value::Null,
            )
            .await;
            assert_eq!(offer["ipfs_pins"], true);
            if days != 0 || min != "0" || cap == "0" {
                assert!(offer.get("filecoin_staging").is_none());
                let (code, _) = call(&app, "POST", &stage, TOKEN, body.clone()).await;
                assert_eq!(code, StatusCode::FORBIDDEN);
            } else {
                assert_eq!(offer["filecoin_staging"], true);
            }
        }
        for field in ["consent", "acknowledge_temporary"] {
            let mut denied = body.clone();
            denied[field] = json!(false);
            assert_eq!(
                call(&app, "POST", &stage, TOKEN, denied).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            call(&app, "POST", &stage, "different-session", body.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let mut wrong = body.clone();
        wrong["receipt"] = json!("wrong");
        assert_eq!(
            call(&app, "POST", &stage, TOKEN, wrong).await.0,
            StatusCode::NOT_FOUND
        );
        setting(&state, "filecoin", "0").await;
        assert_eq!(
            call(&app, "POST", &stage, TOKEN, body.clone()).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(record.lock().unwrap().calls, 0);
        setting(&state, "filecoin", "1").await;
        let verified = ok_body(&app, "POST", &stage, TOKEN, body.clone()).await;
        {
            let stored = record.lock().unwrap();
            assert_eq!(stored.calls, 4);
            assert_eq!(verified["piece_cid"], stored.cid);
            assert_eq!(verified["car_bytes"], stored.bytes.len());
            let size = pin["padded_size"].as_u64().unwrap() as usize;
            let block = &stored.bytes[stored.bytes.len() - size..];
            assert_eq!(pin["cid"], rchat_netcard::raw_cid(block));
            assert_eq!(Piece::from_block(block).unwrap().bytes, stored.bytes);
        }
        assert!(verified.get("receipt").is_none());
        assert!(verified.get("tier").is_none());
        let (code, _) = call(
            &app,
            "POST",
            &format!("{handle}/open"),
            TOKEN,
            json!({"receipt":pin["receipt"]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        ok_body(&app, "DELETE", &handle, TOKEN, Value::Null).await;
        assert_eq!(
            call(&app, "POST", &stage, TOKEN, body).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(record.lock().unwrap().calls, 4);
        drop(app);
        temp.done(state).await;
    }
}
