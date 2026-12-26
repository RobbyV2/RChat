//! Authenticated instance-to-instance transport for the Letters service.
//!
//! The first Letters integration keeps the durable outbox in the existing
//! database module and uses the federation call framing from `rchat-fed`.
//! Objects remain content-addressed bytes on the wire. A delivery is landed
//! separately for each local recipient.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use axum::{
    Router,
    body::Bytes,
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use prost::Message;
use rchat_crypto::random;
use rchat_fed::{
    call::{CALL_TAG, Call, Origin, Signer, sign_call},
    keys::{Jwk, key_set, verified},
    pb::{self, CallHead, DeliverRequest, DeliverResponse, Delivery, LetterObject},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::{db, state::AppState};

const METHOD: &str = "/rchat.fed.v1.LettersService/Deliver";
const PUT_OBJECTS_METHOD: &str = "/rchat.fed.v1.LettersService/PutObjects";
const PULL_METHOD: &str = "/rchat.fed.v1.LettersService/Pull";
const PULL_FILE_METHOD: &str = "/rchat.fed.v1.LettersService/PullFile";
const GET_KEY_METHOD: &str = "/rchat.fed.v1.LettersService/GetKey";
const MAX_BODY: usize = 2 * 1024 * 1024;
const RETRY_BASE: i64 = 60;
const RETRY_MAX: i64 = 3600;
const RESPONSE_MAX: usize = 64 * 1024;
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Default)]
struct ReplayCache {
    rows: std::collections::HashMap<(String, String), i64>,
}

static REPLAY: OnceLock<Mutex<ReplayCache>> = OnceLock::new();

#[derive(Clone)]
struct PendingUpload {
    origin: String,
    expires: i64,
    request: DeliverRequest,
}

fn request_size(request: &DeliverRequest) -> usize {
    request.bundle.len()
        + request
            .rcpt
            .iter()
            .map(|delivery| {
                delivery.to.len()
                    + delivery.object.len()
                    + delivery
                        .wraps
                        .iter()
                        .map(|wrap| wrap.object.len() + wrap.key.len() + wrap.wrap.len())
                        .sum::<usize>()
            })
            .sum::<usize>()
        + request
            .objects
            .iter()
            .map(|object| {
                object.id.len()
                    + object.core.len()
                    + object.seal.len()
                    + object.certs.len()
                    + object.binding.len()
            })
            .chain(
                request
                    .anns
                    .iter()
                    .map(|ann| ann.aid.len() + ann.core.len() + ann.seal.len()),
            )
            .chain(
                request
                    .snapshots
                    .iter()
                    .map(|snapshot| snapshot.id.len() + snapshot.core.len() + snapshot.seal.len()),
            )
            .chain(request.leave.iter().map(|leave| {
                leave.core.len()
                    + leave.seal.len()
                    + leave.to.iter().map(String::len).sum::<usize>()
            }))
            .sum::<usize>()
}

static UPLOADS: OnceLock<Mutex<HashMap<Vec<u8>, PendingUpload>>> = OnceLock::new();

fn replay_cache() -> &'static Mutex<ReplayCache> {
    REPLAY.get_or_init(|| Mutex::new(ReplayCache::default()))
}

fn uploads() -> &'static Mutex<HashMap<Vec<u8>, PendingUpload>> {
    UPLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn routes(state: AppState) -> Router {
    Router::new()
        .route("/fed/rchat.fed.v1.LettersService/Deliver", post(deliver))
        .route(
            "/fed/rchat.fed.v1.LettersService/PutObjects",
            post(put_objects),
        )
        .route("/fed/rchat.fed.v1.LettersService/Pull", post(pull))
        .route("/fed/rchat.fed.v1.LettersService/PullFile", post(pull_file))
        .route("/fed/rchat.fed.v1.LettersService/GetKey", post(get_key))
        .with_state(state)
}

fn response(status: StatusCode, body: &'static str) -> Response {
    (status, body).into_response()
}

async fn bounded_response(mut response: reqwest::Response) -> Result<Vec<u8>, ()> {
    if response
        .content_length()
        .is_some_and(|length| length > RESPONSE_MAX as u64)
    {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len().saturating_add(chunk.len()) > RESPONSE_MAX {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn call_parts(headers: &HeaderMap) -> Option<(CallHead, Vec<u8>)> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = value.strip_prefix("RChat-Fed ")?;
    let (head, sig) = encoded.split_once('.')?;
    let head = URL_SAFE_NO_PAD.decode(head).ok()?;
    let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
    let call = CallHead::decode(head.as_slice()).ok()?;
    Some((call, sig))
}

async fn caller_keys(state: &AppState, origin: &Origin) -> Option<rchat_fed::keys::KeySet> {
    let set = state.instance.verifier.keys(origin.as_str()).await.ok()?;
    let keys = set
        .keys
        .into_iter()
        .map(|key| Jwk {
            kid: key.kid,
            public: key.public,
        })
        .collect::<Vec<_>>();
    key_set(&keys)
}

async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Origin, StatusCode> {
    authorize_method(state, headers, body, METHOD).await
}

async fn authorize_method(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    method: &str,
) -> Result<Origin, StatusCode> {
    let (head, sig) = call_parts(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let issuer = Origin::accept(&head.iss, &rchat_fed::call::Ports::Any)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let keys = caller_keys(state, &issuer)
        .await
        .ok_or(StatusCode::UNAUTHORIZED)?;
    authorize_with_keys(state, body, &head, &sig, keys, method)
}

fn authorize_with_keys(
    state: &AppState,
    body: &[u8],
    head: &CallHead,
    sig: &[u8],
    keys: rchat_fed::keys::KeySet,
    method: &str,
) -> Result<Origin, StatusCode> {
    let issuer = Origin::accept(&head.iss, &rchat_fed::call::Ports::Any)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    if head.method != method || head.jti.len() != 16 || head.body_len != body.len() as u64 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let audience = state
        .instance
        .public_url
        .as_ref()
        .map(|url| url.origin().ascii_serialization())
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    if head.aud != audience
        || head.body_sha256 != Sha256::digest(body).as_slice()
        || head.exp <= head.iat
        || head.exp - head.iat > 60
        || (head.iat - state.clock.unix()).abs() > 30
        || state.clock.unix() > head.exp + 30
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let key = keys.get(&head.kid).ok_or(StatusCode::UNAUTHORIZED)?;
    if !verified(key, &[CALL_TAG, &head.encode_to_vec()].concat(), sig) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut replay = replay_cache()
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    replay
        .rows
        .retain(|_, exp| *exp + 330 >= state.clock.unix());
    let jti = URL_SAFE_NO_PAD.encode(&head.jti);
    if replay
        .rows
        .insert((issuer.as_str().to_string(), jti), head.exp)
        .is_some()
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(issuer)
}

fn core_fields(core: &[u8]) -> Option<(String, String, String, String, i64)> {
    let value: Value = serde_json::from_slice(core).ok()?;
    let cid = value.get("cid")?.as_str()?.to_string();
    let author = value.get("author")?.as_str()?.to_string();
    let subject = value.get("subject")?.as_str()?.to_string();
    let body = value.get("body")?.as_str()?.to_string();
    let ts = value.get("ts")?.as_i64()?;
    Some((cid, author, subject, body, ts))
}

async fn deliver(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return response(StatusCode::BAD_REQUEST, "invalid request body");
    };
    if body.len() > MAX_BODY {
        return response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let Ok(origin) = authorize(&state, &headers, &body).await else {
        return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
    };
    let Ok(request) = pb::decode::<DeliverRequest>(&body, MAX_BODY) else {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    };
    if request.bundle.len() != 16
        || request.objects.len() > 200
        || request.rcpt.len() > 200
        || request_size(&request) > MAX_BODY.saturating_mul(16)
    {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    }
    if request.more {
        let token = match random::array::<16>() {
            Ok(token) => token.to_vec(),
            Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR, "random failure"),
        };
        let expires = state.clock.unix() + 300;
        let pending = PendingUpload {
            origin: origin.as_str().to_owned(),
            expires,
            request: DeliverRequest {
                more: false,
                ..request
            },
        };
        let Ok(mut uploads) = uploads().lock() else {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "upload state unavailable",
            );
        };
        uploads.retain(|_, pending| pending.expires > state.clock.unix());
        uploads.insert(token.clone(), pending);
        let payload = DeliverResponse {
            accepted: true,
            upload: token,
            upload_expires: expires,
        }
        .encode_to_vec();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/proto")
            .body(axum::body::Body::from(payload))
            .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"));
    }
    deliver_objects(&state, &origin, &request).await
}

async fn put_objects(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return response(StatusCode::BAD_REQUEST, "invalid request body");
    };
    if body.len() > MAX_BODY {
        return response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let Ok(origin) = authorize_method(&state, &headers, &body, PUT_OBJECTS_METHOD).await else {
        return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
    };
    let Ok(chunk) = pb::decode::<pb::PutObjectsRequest>(&body, MAX_BODY) else {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    };
    if chunk.upload.len() != 16 || chunk.objects.len() > 200 || chunk.snapshots.len() > 200 {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    }
    let last = chunk.last;
    let pending = {
        let Ok(mut uploads) = uploads().lock() else {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "upload state unavailable",
            );
        };
        let Some(mut pending) = uploads.remove(&chunk.upload) else {
            return response(StatusCode::NOT_FOUND, "unknown upload");
        };
        if pending.expires <= state.clock.unix() || pending.origin != origin.as_str() {
            return response(StatusCode::NOT_FOUND, "unknown upload");
        }
        pending.request.objects.extend(chunk.objects);
        pending.request.snapshots.extend(chunk.snapshots);
        pending.request.anns.extend(chunk.anns);
        if pending.request.objects.len() > 200
            || pending.request.snapshots.len() > 200
            || pending.request.anns.len() > 200
            || request_size(&pending.request) > MAX_BODY.saturating_mul(16)
        {
            return response(StatusCode::BAD_REQUEST, "invalid federation request");
        }
        if !last {
            let token = chunk.upload.clone();
            uploads.insert(token, pending);
            let payload = pb::PutObjectsResponse { accepted: true }.encode_to_vec();
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/proto")
                .body(axum::body::Body::from(payload))
                .unwrap_or_else(|_| {
                    response(StatusCode::INTERNAL_SERVER_ERROR, "response failure")
                });
        }
        pending
    };
    let reply = deliver_objects(&state, &origin, &pending.request).await;
    if !reply.status().is_success() {
        return reply;
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(axum::body::Body::from(
            pb::PutObjectsResponse { accepted: true }.encode_to_vec(),
        ))
        .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"))
}

async fn get_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return response(StatusCode::BAD_REQUEST, "invalid request body");
    };
    if body.len() > MAX_BODY {
        return response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let Ok(_origin) = authorize_method(&state, &headers, &body, GET_KEY_METHOD).await else {
        return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
    };
    let Ok(request) = pb::decode::<pb::GetKeyRequest>(&body, MAX_BODY) else {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    };
    if request.username.len() > 64
        || request.username.chars().any(char::is_whitespace)
        || request.username.contains('@')
    {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    }
    let payload = pb::GetKeyResponse { letter_key: None }.encode_to_vec();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(axum::body::Body::from(payload))
        .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"))
}

async fn pull(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return response(StatusCode::BAD_REQUEST, "invalid request body");
    };
    if body.len() > MAX_BODY {
        return response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let Ok(origin) = authorize_method(&state, &headers, &body, PULL_METHOD).await else {
        return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
    };
    let Ok(request) = pb::decode::<pb::PullRequest>(&body, MAX_BODY) else {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    };
    let payload = pull_objects(&state, &origin, &request).await;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(axum::body::Body::from(payload.encode_to_vec()))
        .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"))
}

async fn pull_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return response(StatusCode::BAD_REQUEST, "invalid request body");
    };
    if body.len() > MAX_BODY {
        return response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let Ok(origin) = authorize_method(&state, &headers, &body, PULL_FILE_METHOD).await else {
        return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
    };
    let Ok(request) = pb::decode::<pb::PullFileRequest>(&body, MAX_BODY) else {
        return response(StatusCode::BAD_REQUEST, "invalid federation request");
    };
    let payload = pull_file_data(&state, &origin, &request).await;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(axum::body::Body::from(payload.encode_to_vec()))
        .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"))
}

fn recipient_scope(origin: &Origin, recipient: &str) -> Option<String> {
    let (username, host) = db::letters::address_parts(recipient)?;
    let host = host?;
    (host == origin.authority()).then_some(username)
}

async fn pull_objects(
    state: &AppState,
    origin: &Origin,
    request: &pb::PullRequest,
) -> pb::PullResponse {
    let Some(username) = recipient_scope(origin, &request.recipient) else {
        return pb::PullResponse {
            missing: request.objects.clone(),
            ..Default::default()
        };
    };
    if request.objects.len() > 200 || request.via.is_empty() || request.letter.is_empty() {
        return pb::PullResponse {
            missing: request.objects.clone(),
            ..Default::default()
        };
    }
    let authorized =
        sqlx::query("SELECT 1 FROM letter_delivered WHERE id=$1 AND host=$2 AND username=$3")
            .bind(&request.via)
            .bind(origin.authority())
            .bind(&username)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
            .is_some();
    if !authorized {
        return pb::PullResponse {
            missing: request.objects.clone(),
            ..Default::default()
        };
    }

    let via_core = sqlx::query_scalar::<_, Vec<u8>>("SELECT core FROM letter_objects WHERE id=$1")
        .bind(&request.via)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten();
    let shared = via_core
        .as_deref()
        .and_then(|core| serde_json::from_slice::<Value>(core).ok())
        .and_then(|value| value.get("share").cloned())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let shared = shared
        .iter()
        .filter_map(Value::as_str)
        .collect::<std::collections::HashSet<_>>();

    let mut objects = Vec::new();
    let mut missing = Vec::new();
    for id in &request.objects {
        if id != &request.via && !shared.contains(id.as_str()) {
            missing.push(id.clone());
            continue;
        }
        let row = sqlx::query("SELECT o.id,o.core,o.seal,o.certs,o.binding FROM letter_objects o WHERE o.id=$1 AND o.cid=$2")
            .bind(id)
            .bind(&request.letter)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
        let Some(row) = row else {
            missing.push(id.clone());
            continue;
        };
        let Ok(core) = row.try_get::<Vec<u8>, _>("core") else {
            missing.push(id.clone());
            continue;
        };
        objects.push(pb::LetterObject {
            id: row.try_get("id").unwrap_or_else(|_| id.clone()),
            core,
            seal: row.try_get("seal").unwrap_or_default(),
            certs: row
                .try_get::<Option<Vec<u8>>, _>("certs")
                .ok()
                .flatten()
                .unwrap_or_default(),
            binding: row
                .try_get::<Option<String>, _>("binding")
                .ok()
                .flatten()
                .unwrap_or_default(),
        });
    }
    pb::PullResponse {
        objects,
        missing,
        ..Default::default()
    }
}

async fn pull_file_data(
    state: &AppState,
    origin: &Origin,
    request: &pb::PullFileRequest,
) -> pb::PullFileResponse {
    let Some(username) = recipient_scope(origin, &request.recipient) else {
        return pb::PullFileResponse {
            missing: true,
            ..Default::default()
        };
    };
    let max = if request.max == 0 {
        2 * 1024 * 1024
    } else {
        usize::try_from(request.max)
            .unwrap_or(0)
            .min(2 * 1024 * 1024)
    };
    if request.sha256.len() != 32 || max == 0 || request.via.is_empty() {
        return pb::PullFileResponse {
            missing: true,
            ..Default::default()
        };
    }
    let authorized =
        sqlx::query("SELECT 1 FROM letter_delivered WHERE id=$1 AND host=$2 AND username=$3")
            .bind(&request.via)
            .bind(origin.authority())
            .bind(&username)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
            .is_some();
    if !authorized {
        return pb::PullFileResponse {
            missing: true,
            ..Default::default()
        };
    }
    let sha = hex::encode(&request.sha256);
    let Some(row) = sqlx::query("SELECT media_id,size FROM letter_files WHERE id=$1 AND sha256=$2")
        .bind(&request.via)
        .bind(sha)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return pb::PullFileResponse {
            missing: true,
            ..Default::default()
        };
    };
    let size: i64 = row.try_get("size").unwrap_or(0);
    let Some(media_id) = row.try_get::<Option<String>, _>("media_id").ok().flatten() else {
        return pb::PullFileResponse {
            size: size.max(0) as u64,
            missing: true,
            ..Default::default()
        };
    };
    let Some(media) = sqlx::query("SELECT data FROM media WHERE id=$1")
        .bind(&media_id)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
    else {
        return pb::PullFileResponse {
            size: size.max(0) as u64,
            missing: true,
            ..Default::default()
        };
    };
    let mut data: Vec<u8> = media.try_get("data").unwrap_or_default();
    if data.is_empty()
        && size > 0
        && let Ok(chunks) =
            sqlx::query("SELECT data FROM media_chunks WHERE media_id=$1 ORDER BY seq")
                .bind(&media_id)
                .fetch_all(&state.db)
                .await
    {
        for chunk in chunks {
            if let Ok(bytes) = chunk.try_get::<Vec<u8>, _>("data") {
                data.extend_from_slice(&bytes);
            }
        }
    }
    let start = usize::try_from(request.offset).unwrap_or(usize::MAX);
    if start > data.len() {
        return pb::PullFileResponse {
            size: data.len() as u64,
            missing: true,
            ..Default::default()
        };
    }
    if start == data.len() {
        return pb::PullFileResponse {
            size: data.len() as u64,
            ..Default::default()
        };
    }
    let end = start.saturating_add(max).min(data.len());
    pb::PullFileResponse {
        data: data[start..end].to_vec(),
        size: data.len() as u64,
        ..Default::default()
    }
}

async fn deliver_objects(state: &AppState, origin: &Origin, request: &DeliverRequest) -> Response {
    for delivery in &request.rcpt {
        let Some(object) = request
            .objects
            .iter()
            .find(|object| object.id == delivery.object)
        else {
            continue;
        };
        let Some((cid, author, subject, text, ts)) = core_fields(&object.core) else {
            continue;
        };
        let host = origin.authority();
        let recipient = delivery.to.trim().to_ascii_lowercase();
        if recipient.is_empty() {
            continue;
        }
        if db::letters::land_remote(
            &state.db,
            &recipient,
            host,
            &object.id,
            if cid.is_empty() { &object.id } else { &cid },
            &author,
            delivery.via(),
            &subject,
            &text,
            &object.core,
            ts,
        )
        .await
        .is_err()
        {
            continue;
        }
    }
    let payload = DeliverResponse {
        accepted: true,
        upload: Vec::new(),
        upload_expires: 0,
    }
    .encode_to_vec();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(axum::body::Body::from(payload))
        .unwrap_or_else(|_| response(StatusCode::INTERNAL_SERVER_ERROR, "response failure"))
}

fn make_request(bundle: &db::letters::RemoteBundle) -> Option<DeliverRequest> {
    let object = LetterObject {
        id: bundle.id.clone(),
        core: bundle.core.clone(),
        seal: Vec::new(),
        certs: Vec::new(),
        binding: String::new(),
    };
    let mut rcpt = Vec::new();
    for recipient in &bundle.recipients {
        let (to, _) = db::letters::address_parts(recipient)?;
        rcpt.push(Delivery {
            to,
            via: bundle.via(recipient) as i32,
            object: bundle.id.clone(),
            wraps: Vec::new(),
        });
    }
    let bundle_id = random::array::<16>().ok()?.to_vec();
    Some(DeliverRequest {
        objects: vec![object],
        rcpt,
        anns: Vec::new(),
        leave: None,
        snapshots: Vec::new(),
        bundle: bundle_id,
        more: false,
    })
}

async fn record_delivery(
    state: &AppState,
    bundle: &db::letters::RemoteBundle,
    at: i64,
) -> sqlx::Result<()> {
    let share = serde_json::from_slice::<Value>(&bundle.core)
        .ok()
        .and_then(|value| value.get("share").cloned())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let mut ids = Vec::with_capacity(share.len() + 1);
    ids.push(bundle.id.clone());
    ids.extend(share.iter().filter_map(Value::as_str).map(str::to_owned));
    for recipient in &bundle.recipients {
        let Some((username, Some(host))) = db::letters::address_parts(recipient) else {
            continue;
        };
        for id in &ids {
            db::letters::mark_delivered(&state.db, id, &host, &username, at).await?;
        }
    }
    Ok(())
}

pub(crate) async fn deliver_due(state: &AppState) -> sqlx::Result<bool> {
    let worker = format!("fed-{}", state.instance.id);
    let Some(row) = db::letters::claim_due(&state.db, &worker, state.clock.unix()).await? else {
        return Ok(false);
    };
    let id: i64 = row.try_get("id")?;
    let host: String = row.try_get("host")?;
    let body: Vec<u8> = row.try_get("body")?;
    let bundle: db::letters::RemoteBundle = match serde_json::from_slice(&body) {
        Ok(bundle) => bundle,
        Err(_) => {
            db::letters::finish_job(
                &state.db,
                id,
                false,
                Some("invalid stored Letter bundle"),
                state.clock.unix(),
            )
            .await?;
            return Ok(true);
        }
    };
    let Some(request) = make_request(&bundle) else {
        db::letters::finish_job(
            &state.db,
            id,
            false,
            Some("invalid Letter recipients"),
            state.clock.unix(),
        )
        .await?;
        return Ok(true);
    };
    let Some(public_url) = state.instance.public_url.as_ref() else {
        db::letters::hold_job(&state.db, id, db::letters::REMOTE_TRANSPORT_UNAVAILABLE).await?;
        return Ok(true);
    };
    let peer = Origin::accept(&format!("https://{host}"), &rchat_fed::call::Ports::Any)
        .map_err(|_| sqlx::Error::Protocol("invalid remote Letter host".into()))?;
    let origin = public_url.origin().ascii_serialization();
    let signer = Signer {
        key: state.instance.keys.active().federation_signing_key(),
        kid: state.instance.keys.active().kid.clone(),
        origin,
        instance_id: state.instance.id.clone(),
        hello_rev: 0,
    };
    let payload = request.encode_to_vec();
    let jti = random::array().map_err(|_| sqlx::Error::Protocol("random failure".into()))?;
    let signed = sign_call(
        &signer,
        &Call {
            aud: peer.as_str(),
            method: METHOD,
            body: &payload,
            now: state.clock.unix(),
            jti,
            stamp: &[],
        },
    );
    let url = format!("{}/fed/rchat.fed.v1.LettersService/Deliver", peer.as_str());
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            let attempts: i64 = row.try_get("attempts").unwrap_or(1);
            let delay = RETRY_BASE.saturating_mul(1_i64 << attempts.min(6));
            let next = state.clock.unix() + delay.min(RETRY_MAX);
            db::letters::retry_job(&state.db, id, &error.to_string(), next).await?;
            return Ok(true);
        }
    };
    let result = client
        .post(url)
        .header(header::AUTHORIZATION, signed.authorization)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(payload)
        .send()
        .await;
    match result {
        Ok(reply) if reply.status().is_success() => {
            let accepted = bounded_response(reply)
                .await
                .ok()
                .and_then(|body| pb::decode::<DeliverResponse>(&body, RESPONSE_MAX).ok())
                .is_some_and(|reply| reply.accepted);
            if accepted {
                record_delivery(state, &bundle, state.clock.unix()).await?;
                db::letters::finish_job(&state.db, id, true, None, state.clock.unix()).await?;
            } else {
                let attempts: i64 = row.try_get("attempts").unwrap_or(1);
                let delay = RETRY_BASE.saturating_mul(1_i64 << attempts.min(6));
                let next = state.clock.unix() + delay.min(RETRY_MAX);
                db::letters::retry_job(&state.db, id, "invalid federation response", next).await?;
            }
        }
        Ok(reply) => {
            let attempts: i64 = row.try_get("attempts").unwrap_or(1);
            let delay = RETRY_BASE.saturating_mul(1_i64 << attempts.min(6));
            let next = state.clock.unix() + delay.min(RETRY_MAX);
            db::letters::retry_job(
                &state.db,
                id,
                &format!("remote returned {}", reply.status()),
                next,
            )
            .await?;
        }
        Err(error) => {
            let attempts: i64 = row.try_get("attempts").unwrap_or(1);
            let delay = RETRY_BASE.saturating_mul(1_i64 << attempts.min(6));
            let next = state.clock.unix() + delay.min(RETRY_MAX);
            db::letters::retry_job(&state.db, id, &error.to_string(), next).await?;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use axum::{
        Router,
        body::{Body, to_bytes},
        extract::State,
        routing::post,
    };
    use tower::util::ServiceExt;

    async fn test_deliver_route(
        State((state, keys)): State<(AppState, rchat_fed::keys::KeySet)>,
        headers: HeaderMap,
        body: Result<Bytes, BytesRejection>,
    ) -> Response {
        let Ok(body) = body else {
            return response(StatusCode::BAD_REQUEST, "invalid request body");
        };
        let Ok((head, sig)) = call_parts(&headers).ok_or(StatusCode::UNAUTHORIZED) else {
            return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
        };
        let Ok(origin) = authorize_with_keys(&state, &body, &head, &sig, keys, METHOD) else {
            return response(StatusCode::UNAUTHORIZED, "unauthorized federation call");
        };
        let Ok(request) = pb::decode::<DeliverRequest>(&body, MAX_BODY) else {
            return response(StatusCode::BAD_REQUEST, "invalid federation request");
        };
        deliver_objects(&state, &origin, &request).await
    }

    #[tokio::test]
    async fn a_remote_outbox_bundle_lands_on_the_recipient_instance() {
        let (sender, sender_path) = temp_state("fed_letters_sender").await;
        let (receiver, receiver_path) = temp_state("fed_letters_receiver").await;
        let receiver = receiver.with_instance(crate::instance::Instance::ephemeral_at(
            "https://receiver.example",
        ));
        crate::db::NewUser::plain("alice").add(&sender.db).await;
        crate::db::NewUser::plain("eve").add(&sender.db).await;
        for name in ["bob", "carol", "dave"] {
            crate::db::NewUser::plain(name).add(&receiver.db).await;
        }

        let input = db::letters::SendInput {
            to: vec!["bob@receiver.example".into(), "eve".into()],
            cc: vec!["carol@receiver.example".into()],
            bcc: vec!["dave@receiver.example".into()],
            subject: "Cross-instance hello".into(),
            body: "Delivered through the signed bundle path".into(),
            files: Vec::new(),
        };
        let created = db::letters::create(&sender.db, "alice", &input, None, 100)
            .await
            .unwrap();
        let row = sqlx::query("SELECT body FROM letter_outbox ORDER BY id LIMIT 1")
            .fetch_one(&sender.db)
            .await
            .unwrap();
        let body: Vec<u8> = row.try_get(0).unwrap();
        let bundle: db::letters::RemoteBundle = serde_json::from_slice(&body).unwrap();
        let request = make_request(&bundle).unwrap();
        assert_eq!(request.rcpt.len(), 3);
        assert_eq!(request.rcpt[0].to, "bob");
        assert_eq!(created.remote[0].host, "receiver.example");

        let payload = request.encode_to_vec();
        let signer = Signer {
            key: sender.instance.keys.active().federation_signing_key(),
            kid: sender.instance.keys.active().kid.clone(),
            origin: "https://sender.example".into(),
            instance_id: sender.instance.id.clone(),
            hello_rev: 0,
        };
        let signed = sign_call(
            &signer,
            &Call {
                aud: "https://receiver.example",
                method: METHOD,
                body: &payload,
                now: receiver.clock.unix(),
                jti: random::array::<16>().unwrap(),
                stamp: &[],
            },
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            signed.authorization.parse().expect("authorization header"),
        );
        let jwks = sender.instance.keys.jwks();
        let keys = key_set(
            &jwks
                .keys
                .iter()
                .map(|key| Jwk {
                    kid: key.kid.clone(),
                    public: key.public.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let (head, sig) = call_parts(&headers).unwrap();
        let origin = authorize_with_keys(&receiver, &payload, &head, &sig, keys, METHOD).unwrap();
        let response = deliver_objects(
            &receiver,
            &origin,
            &DeliverRequest::decode(payload.as_slice()).unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rows = db::letters::list(&receiver.db, "bob", Some("requests"), 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "Cross-instance hello");
        assert_eq!(rows[0].author, "alice@sender.example");
        for (user, via) in [("bob", "to"), ("carol", "cc"), ("dave", "bcc")] {
            let view = db::letters::thread(&receiver.db, user, &created.cid)
                .await
                .unwrap()
                .unwrap();
            let msg = &view.messages[0];
            assert_eq!(msg.author, "alice@sender.example");
            assert_eq!(msg.reasons, via);
            assert_eq!(msg.to, ["bob@receiver.example", "eve@sender.example"]);
            assert_eq!(msg.cc, ["carol@receiver.example"]);
        }

        done(sender, sender_path).await;
        done(receiver, receiver_path).await;
    }

    #[tokio::test]
    async fn signed_router_delivery_binds_recipients_and_transitions_outbox() {
        let (sender, sender_path) = temp_state("fed_router_sender").await;
        let (receiver, receiver_path) = temp_state("fed_router_receiver").await;
        let receiver = receiver.with_instance(crate::instance::Instance::ephemeral_at(
            "https://receiver.example",
        ));
        crate::db::NewUser::plain("alice").add(&sender.db).await;
        crate::db::NewUser::plain("bob").add(&receiver.db).await;

        let input = db::letters::SendInput {
            to: vec![
                "bob@receiver.example".into(),
                "missing@receiver.example".into(),
            ],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Router delivery".into(),
            body: "The signed router path is recipient-scoped".into(),
            files: Vec::new(),
        };
        db::letters::create(&sender.db, "alice", &input, None, 100)
            .await
            .unwrap();
        let outbox = sqlx::query("SELECT id,state,attempts FROM letter_outbox")
            .fetch_one(&sender.db)
            .await
            .unwrap();
        let outbox_id: i64 = outbox.try_get("id").unwrap();
        assert_eq!(outbox.try_get::<String, _>("state").unwrap(), "pending");
        assert_eq!(outbox.try_get::<i64, _>("attempts").unwrap(), 0);
        let leased = db::letters::claim_due(&sender.db, "fed-test", 100)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(leased.try_get::<String, _>("state").unwrap(), "leased");
        assert_eq!(leased.try_get::<i64, _>("attempts").unwrap(), 1);
        db::letters::retry_job(&sender.db, outbox_id, "temporary remote failure", 160)
            .await
            .unwrap();
        let pending = sqlx::query("SELECT state,last_error,next_at FROM letter_outbox WHERE id=$1")
            .bind(outbox_id)
            .fetch_one(&sender.db)
            .await
            .unwrap();
        assert_eq!(pending.try_get::<String, _>("state").unwrap(), "pending");
        assert_eq!(
            pending.try_get::<String, _>("last_error").unwrap(),
            "temporary remote failure"
        );
        assert_eq!(pending.try_get::<i64, _>("next_at").unwrap(), 160);

        let row = sqlx::query("SELECT body FROM letter_outbox WHERE id=$1")
            .bind(outbox_id)
            .fetch_one(&sender.db)
            .await
            .unwrap();
        let bundle: db::letters::RemoteBundle =
            serde_json::from_slice(&row.try_get::<Vec<u8>, _>("body").unwrap()).unwrap();
        let request = make_request(&bundle).unwrap();
        let payload = request.encode_to_vec();
        let signer = Signer {
            key: sender.instance.keys.active().federation_signing_key(),
            kid: sender.instance.keys.active().kid.clone(),
            origin: "https://sender.example".into(),
            instance_id: sender.instance.id.clone(),
            hello_rev: 0,
        };
        let signed = sign_call(
            &signer,
            &Call {
                aud: "https://receiver.example",
                method: METHOD,
                body: &payload,
                now: receiver.clock.unix(),
                jti: random::array::<16>().unwrap(),
                stamp: &[],
            },
        );
        let keys = key_set(
            &sender
                .instance
                .keys
                .jwks()
                .keys
                .iter()
                .map(|key| Jwk {
                    kid: key.kid.clone(),
                    public: key.public.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let app = Router::new()
            .route(METHOD, post(test_deliver_route))
            .with_state((receiver.clone(), keys));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(METHOD)
                    .header(header::AUTHORIZATION, signed.authorization)
                    .header(header::CONTENT_TYPE, "application/proto")
                    .body(Body::from(payload.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response_body = to_bytes(response.into_body(), MAX_BODY).await.unwrap();
        let reply = DeliverResponse::decode(response_body).unwrap();
        assert!(reply.accepted);
        let rows = db::letters::list(&receiver.db, "bob", Some("requests"), 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "Router delivery");
        assert!(
            db::letters::list(&receiver.db, "missing", Some("requests"), 10, 0)
                .await
                .unwrap()
                .is_empty()
        );

        let expired = sign_call(
            &signer,
            &Call {
                aud: "https://receiver.example",
                method: METHOD,
                body: &payload,
                now: receiver.clock.unix() - 100,
                jti: random::array::<16>().unwrap(),
                stamp: &[],
            },
        );
        let expired_app = Router::new()
            .route(METHOD, post(test_deliver_route))
            .with_state((receiver.clone(), key_set(&signer_keys(&sender)).unwrap()));
        let expired_response = expired_app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(METHOD)
                    .header(header::AUTHORIZATION, expired.authorization)
                    .body(Body::from(payload))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(expired_response.status(), StatusCode::UNAUTHORIZED);

        let leased_again = db::letters::claim_due(&sender.db, "fed-test", 160)
            .await
            .unwrap()
            .unwrap();
        db::letters::finish_job(&sender.db, outbox_id, true, None, 160)
            .await
            .unwrap();
        assert_eq!(
            leased_again.try_get::<String, _>("state").unwrap(),
            "leased"
        );
        let final_state: String = sqlx::query_scalar("SELECT state FROM letter_outbox WHERE id=$1")
            .bind(outbox_id)
            .fetch_one(&sender.db)
            .await
            .unwrap();
        assert_eq!(final_state, "done");

        done(sender, sender_path).await;
        done(receiver, receiver_path).await;
    }

    fn signer_keys(state: &AppState) -> Vec<Jwk> {
        state
            .instance
            .keys
            .jwks()
            .keys
            .iter()
            .map(|key| Jwk {
                kid: key.kid.clone(),
                public: key.public.clone(),
            })
            .collect()
    }

    #[test]
    fn pull_recipient_scope_requires_the_authenticated_host() {
        let caller =
            Origin::accept("https://caller.example", &rchat_fed::call::Ports::Any).expect("origin");
        assert_eq!(
            recipient_scope(&caller, "bob@caller.example"),
            Some("bob".into())
        );
        assert_eq!(recipient_scope(&caller, "bob@other.example"), None);
        assert_eq!(recipient_scope(&caller, "bob"), None);
    }

    #[tokio::test]
    async fn pull_only_returns_the_via_object_or_its_declared_path() {
        let (state, path) = temp_state("fed_pull_scope").await;
        let state = state.with_instance(crate::instance::Instance::ephemeral_at(
            "https://caller.example",
        ));
        let via_core = serde_json::json!({
            "v": 1,
            "kind": "msg",
            "cid": "root",
            "parent": null,
            "author": "alice@origin.example",
            "subject": "subject",
            "body": "via",
            "ts": 100,
            "share": ["ancestor"]
        });
        for (id, core) in [
            ("via", via_core),
            (
                "ancestor",
                serde_json::json!({"v":1,"kind":"msg","cid":"root","author":"alice@origin.example","subject":"old","body":"old","ts":99}),
            ),
            (
                "unlisted",
                serde_json::json!({"v":1,"kind":"msg","cid":"root","author":"alice@origin.example","subject":"no","body":"no","ts":98}),
            ),
        ] {
            let bytes = serde_json::to_vec(&core).expect("core");
            sqlx::query("INSERT INTO letter_objects(id,cid,parent,author,local_author,core,seal,subject,body,size,ts,received_at) VALUES($1,'root',NULL,'alice@origin.example',NULL,$2,$3,$4,$5,$6,100,100)")
                .bind(id)
                .bind(&bytes)
                .bind(Vec::<u8>::new())
                .bind(core.get("subject").and_then(Value::as_str).unwrap_or(""))
                .bind(core.get("body").and_then(Value::as_str).unwrap_or(""))
                .bind(bytes.len() as i64)
                .execute(&state.db)
                .await
                .expect("object");
        }
        sqlx::query("INSERT INTO letter_delivered(id,host,username,at) VALUES('via','caller.example','bob',100)")
            .execute(&state.db)
            .await
            .expect("delivery");
        let origin =
            Origin::accept("https://caller.example", &rchat_fed::call::Ports::Any).expect("origin");
        let reply = pull_objects(
            &state,
            &origin,
            &pb::PullRequest {
                recipient: "bob@caller.example".into(),
                letter: "root".into(),
                objects: vec!["via".into(), "ancestor".into(), "unlisted".into()],
                via: "via".into(),
            },
        )
        .await;
        assert_eq!(
            reply
                .objects
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["via", "ancestor"]
        );
        assert_eq!(reply.missing, ["unlisted"]);
        let foreign = pull_objects(
            &state,
            &Origin::accept("https://other.example", &rchat_fed::call::Ports::Any).unwrap(),
            &pb::PullRequest {
                recipient: "bob@caller.example".into(),
                letter: "root".into(),
                objects: vec!["via".into()],
                via: "via".into(),
            },
        )
        .await;
        assert!(foreign.objects.is_empty());
        assert_eq!(foreign.missing, ["via"]);
        done(state, path).await;
    }
}
