//! Authenticated federation transport. Every protected endpoint uses the same signed
//! envelope and host gate. API endpoints exposing local health run on the API router.

pub(crate) mod api;
pub(crate) mod app_members;
pub(crate) mod apps;
mod budgets;
pub(crate) mod forward;
mod hello;
pub(crate) mod incoming;
pub(crate) mod lookup;
pub(crate) mod mixed;
pub(crate) mod outgoing;
mod peers;

/// Read the same native host policy when screening ActivityPub traffic.
pub(crate) fn activitypub_record(
    host: &str,
    raw: &str,
) -> sqlx::Result<(rchat_fed::health::Host, bool)> {
    let record = peers::Record::decode(host, raw)?;
    Ok((record.health, record.allowed))
}

pub(crate) mod reports;
pub(crate) mod rooms;
pub(crate) mod sealed;
pub(crate) mod servers;
pub(crate) mod social;
pub(crate) use hello::check_own_keys;
pub(crate) use peers::hosts_listed;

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
use prost::Message;
use rchat_crypto::random;
use rchat_fed::{
    call::Origin,
    pb::{self, DeliverRequest, DeliverResponse, Delivery, LetterObject},
};
use serde_json::Value;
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

fn uploads() -> &'static Mutex<HashMap<Vec<u8>, PendingUpload>> {
    UPLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn routes(state: AppState) -> Router {
    Router::new()
        .merge(lookup::protocol_routes())
        .merge(social::protocol_routes())
        .merge(apps::protocol_routes())
        .merge(app_members::protocol_routes())
        .merge(reports::protocol_routes())
        .merge(rooms::protocol_routes())
        .merge(servers::protocol_routes())
        .route(
            "/fed/rchat.fed.v1.InstanceService/Hello",
            post(incoming::handshake),
        )
        .route("/fed/rchat.fed.v1.LettersService/Deliver", post(deliver))
        .route(
            "/fed/rchat.fed.v1.LettersService/PutObjects",
            post(put_objects),
        )
        .route("/fed/rchat.fed.v1.LettersService/Pull", post(pull))
        .route("/fed/rchat.fed.v1.LettersService/PullFile", post(pull_file))
        .route("/fed/rchat.fed.v1.LettersService/GetKey", post(get_key))
        .route("/fed/{*method}", post(incoming::unknown_method))
        .layer(axum::extract::DefaultBodyLimit::max(
            state.limits.fed_body_kib * 1024,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            incoming::transport,
        ))
        .with_state(state)
}

fn response(status: StatusCode, body: &'static str) -> Response {
    (status, body).into_response()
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
    let origin = match incoming::authorize(&state, &headers, &body, METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    let Ok(request) = pb::decode::<DeliverRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, METHOD).await;
    };
    if request.bundle.len() != 16
        || request.objects.len() > 200
        || request.rcpt.len() > 200
        || request_size(&request) > MAX_BODY.saturating_mul(16)
    {
        return incoming::invalid(&state, &origin, &headers, METHOD).await;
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
    if let Err(e) = mixed::validate(&state, &origin, &request).await {
        if matches!(e, sqlx::Error::Protocol(_)) {
            return incoming::invalid(&state, &origin, &headers, METHOD).await;
        }
        return response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Letter verification unavailable",
        );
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
    let origin = match incoming::authorize(&state, &headers, &body, PUT_OBJECTS_METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    let Ok(chunk) = pb::decode::<pb::PutObjectsRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, PUT_OBJECTS_METHOD).await;
    };
    if chunk.upload.len() != 16 || chunk.objects.len() > 200 || chunk.snapshots.len() > 200 {
        return incoming::invalid(&state, &origin, &headers, PUT_OBJECTS_METHOD).await;
    }
    let mut pending = {
        let Ok(mut uploads) = uploads().lock() else {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "upload state unavailable",
            );
        };
        if !uploads.get(&chunk.upload).is_some_and(|entry| {
            entry.expires > state.clock.unix() && entry.origin == origin.as_str()
        }) {
            return response(StatusCode::NOT_FOUND, "unknown upload");
        }
        uploads.remove(&chunk.upload).expect("checked under lock")
    };
    pending.request.objects.extend(chunk.objects);
    pending.request.snapshots.extend(chunk.snapshots);
    pending.request.anns.extend(chunk.anns);
    if pending.request.objects.len() > 200
        || pending.request.snapshots.len() > 200
        || pending.request.anns.len() > 200
        || request_size(&pending.request) > MAX_BODY.saturating_mul(16)
    {
        return incoming::invalid(&state, &origin, &headers, PUT_OBJECTS_METHOD).await;
    }
    if !chunk.last {
        let Ok(mut uploads) = uploads().lock() else {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "upload state unavailable",
            );
        };
        uploads.insert(chunk.upload, pending);
        let payload = pb::PutObjectsResponse { accepted: true }.encode_to_vec();
        return ([(header::CONTENT_TYPE, "application/proto")], payload).into_response();
    }
    if let Err(e) = mixed::validate(&state, &origin, &pending.request).await {
        if matches!(e, sqlx::Error::Protocol(_)) {
            return incoming::invalid(&state, &origin, &headers, PUT_OBJECTS_METHOD).await;
        }
        return response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Letter verification unavailable",
        );
    }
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
    let origin = match incoming::authorize(&state, &headers, &body, GET_KEY_METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    if !sealed::allow_key(origin.authority()) {
        return response(StatusCode::TOO_MANY_REQUESTS, "too many key lookups");
    }
    let Ok(request) = pb::decode::<pb::GetKeyRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, GET_KEY_METHOD).await;
    };
    if request.username.len() > 64
        || request.username.chars().any(char::is_whitespace)
        || request.username.contains('@')
    {
        return incoming::invalid(&state, &origin, &headers, GET_KEY_METHOD).await;
    }
    let letter_key = sealed::local_key(&state, &request.username).await;
    let payload = pb::GetKeyResponse { letter_key }.encode_to_vec();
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
    let origin = match incoming::authorize(&state, &headers, &body, PULL_METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    let Ok(request) = pb::decode::<pb::PullRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, PULL_METHOD).await;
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
    let origin = match incoming::authorize(&state, &headers, &body, PULL_FILE_METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    let Ok(request) = pb::decode::<pb::PullFileRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, PULL_FILE_METHOD).await;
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

    let via_core = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT core FROM letter_objects WHERE id=$1 AND cid=$2 AND verified=1",
    )
    .bind(&request.via)
    .bind(&request.letter)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();
    let signed = via_core.as_deref().and_then(|bytes| {
        pb::decode::<pb::LetterCore>(bytes, 128 * 1024)
            .ok()
            .filter(|core| {
                core.kind() == pb::LetterKind::Message
                    && core.kc.is_empty()
                    && core.sealed.is_empty()
            })
    });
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
        // A signed share can contain gaps or pre-protobuf ids. Only an
        // actual delivery grant for this user permits serving a signed ancestor.
        let listed = if let Some(direct) = &signed {
            direct.share.contains(id) && sqlx::query("SELECT 1 FROM letter_delivered d
              JOIN letter_objects o ON o.id=d.id AND o.cid=$4 AND o.salt IS NOT NULL AND o.verified=1
              WHERE d.id=$1 AND d.host=$2 AND d.username=$3")
              .bind(id).bind(origin.authority()).bind(&username).bind(&request.letter)
              .fetch_optional(&state.db).await.ok().flatten().is_some()
        } else {
            shared.contains(id.as_str())
        };
        if via_core.is_none() || (id != &request.via && !listed) {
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
        // Old JSON cores used to embed local upload tokens. They cannot
        // be redacted without changing the content id, so withhold them.
        if serde_json::from_slice::<Value>(&core)
            .ok()
            .is_some_and(|v| {
                v.get("files")
                    .is_some_and(|f| f.as_array().is_none_or(|a| !a.is_empty()))
            })
        {
            missing.push(id.clone());
            continue;
        }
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
    if let Some(file) = sealed::file_chunk(state, request, max).await {
        return file;
    }
    if let Some(file) = mixed::file_chunk(state, request, max).await {
        return file;
    }
    let sha = hex::encode(&request.sha256);
    let Some(row) = sqlx::query("SELECT media_id,size FROM letter_files WHERE id=$1 AND sha256=$2 AND NOT EXISTS (SELECT 1 FROM letter_objects WHERE id=$1 AND salt IS NOT NULL)")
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
        if !delivery.wraps.is_empty() {
            let _ = sealed::land(state, origin, request, delivery, object).await;
            continue;
        }
        if !object.seal.is_empty() {
            let _ = mixed::land(state, origin, request, delivery, object).await;
            continue;
        }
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
    if bundle.version == 2 {
        return pb::decode::<DeliverRequest>(&bundle.core, MAX_BODY).ok();
    }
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
    reports::hold(state, bundle, at).await?;
    let share = serde_json::from_slice::<Value>(&bundle.core)
        .ok()
        .and_then(|value| value.get("share").cloned())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let mut ids = Vec::with_capacity(share.len() + 1);
    ids.push(bundle.id.clone());
    if bundle.version == 2
        && let Some(request) = make_request(bundle)
    {
        ids.extend(request.objects.into_iter().skip(1).map(|o| o.id));
    }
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
    use crate::api::{Settings, SettingsExt};
    let worker = format!("fed-{}", state.instance.id);
    let transport_ready =
        Settings::cached(&state.db).await.fed && api::discovery(&state.instance).is_some();
    let Some(row) =
        db::letters::claim_due(&state.db, &worker, state.clock.unix(), transport_ready).await?
    else {
        return Ok(false);
    };
    let host: String = row.try_get("host")?;
    let body: Vec<u8> = row.try_get("body")?;
    let bundle: db::letters::RemoteBundle = match serde_json::from_slice(&body) {
        Ok(bundle) => bundle,
        Err(_) => {
            db::letters::finish_job(
                &state.db,
                &row,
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
            &row,
            false,
            Some("invalid Letter recipients"),
            state.clock.unix(),
        )
        .await?;
        return Ok(true);
    };
    let now = state.clock.unix();
    let expires: i64 = row.try_get("expires_at")?;
    if now >= expires {
        db::letters::finish_job(&state.db, &row, false, Some("Letter delivery expired"), now)
            .await?;
        return Ok(true);
    }
    if !transport_ready {
        db::letters::hold_job(&state.db, &row, db::letters::REMOTE_TRANSPORT_UNAVAILABLE).await?;
        return Ok(true);
    }
    let Some(peer) = peers::origin(&host).filter(|_| host == bundle.host) else {
        db::letters::finish_job(&state.db, &row, false, Some("Invalid Letter host"), now).await?;
        return Ok(true);
    };
    match outgoing::call(state, &peer, METHOD, request.encode_to_vec(), RESPONSE_MAX).await {
        Ok(_) => {
            record_delivery(state, &bundle, state.clock.unix()).await?;
            db::letters::finish_job(&state.db, &row, true, None, state.clock.unix()).await?;
        }
        Err(error) if error.permanent => {
            db::letters::finish_job(
                &state.db,
                &row,
                false,
                Some(error.message),
                state.clock.unix(),
            )
            .await?;
        }
        Err(error) => {
            let attempts: i64 = row.try_get("attempts")?;
            let delay = RETRY_BASE.saturating_mul(1_i64 << attempts.clamp(0, 6));
            let next = state
                .clock
                .unix()
                .saturating_add(delay.min(RETRY_MAX))
                .max(error.until.unwrap_or(0))
                .min(expires);
            db::letters::retry_job(&state.db, &row, error.message, next).await?;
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
        routing::post,
    };
    use rchat_fed::{
        call::{Call, Signer, sign_call},
        keys::{Jwk, key_set},
    };
    use tower::util::ServiceExt;

    // Introduce two test instances over their actual signed exchange, supplying
    // their public keys directly so the tests do not resolve any external DNS.
    pub(super) async fn introduce(sender: &AppState, receiver: &AppState) -> Signer {
        let local = hello::local(sender).unwrap();
        let signer = hello::signer(sender, &local);
        let body = pb::HelloRequest {
            caller: Some(local),
        }
        .encode_to_vec();
        let remote = hello::local(receiver).unwrap();
        let jti = random::array().unwrap();
        let signed = sign_call(
            &signer,
            &Call {
                aud: &remote.origin,
                method: rchat_fed::call::HELLO_METHOD,
                body: &body,
                now: receiver.clock.unix(),
                jti,
                stamp: &[],
            },
        );
        let env = rchat_fed::call::Envelope::read(
            Some(&signed.authorization),
            &rchat_fed::call::Ports::Any,
            &remote.origin,
        )
        .unwrap();
        env.check(rchat_fed::call::HELLO_METHOD, &body, receiver.clock.unix())
            .unwrap();
        let result = incoming::receive_hello(
            receiver,
            &env,
            &body,
            &key_set(&signer_keys(sender)).unwrap(),
            remote.clone(),
        )
        .await
        .unwrap();
        let bytes = to_bytes(result.into_body(), rchat_fed::limits::hello::HELLO_BYTES)
            .await
            .unwrap();
        let remote = Origin::accept(&remote.origin, &rchat_fed::call::Ports::Any).unwrap();
        let served = key_set(&signer_keys(receiver)).unwrap();
        let peer = rchat_fed::hello::Peer::callee(&remote, &jti, &bytes, &served).unwrap();
        let now = sender.clock.unix();
        peers::change(&sender.db, &remote, now, |row| {
            row.hello(peer, &served, rchat_fed::health::Dir::Out, now)
        })
        .await
        .unwrap();
        signer
    }

    #[tokio::test]
    async fn a_remote_outbox_bundle_lands_on_the_recipient_instance() {
        let (sender, sender_path) = temp_state("fed_letters_sender").await;
        let (receiver, receiver_path) = temp_state("fed_letters_receiver").await;
        let sender = sender.with_instance(crate::instance::Instance::ephemeral_at(
            "https://sender.example",
        ));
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
        let signer = introduce(&sender, &receiver).await;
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
        let origin = incoming::authorize(&receiver, &headers, &payload, METHOD)
            .await
            .unwrap();
        assert_eq!(
            incoming::authorize(&receiver, &headers, &payload, METHOD)
                .await
                .unwrap_err()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let response = deliver_objects(
            &receiver,
            &origin,
            &DeliverRequest::decode(payload.as_slice()).unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rows = db::letters::list(
            &receiver.db,
            "bob",
            Some("requests"),
            10,
            0,
            receiver.clock.unix(),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "Cross-instance hello");
        assert_eq!(rows[0].author, "alice@sender.example");
        for (user, via) in [("bob", "to"), ("carol", "cc"), ("dave", "bcc")] {
            let view = db::letters::thread(&receiver.db, user, &created.cid, receiver.clock.unix())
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
        let sender = sender.with_instance(crate::instance::Instance::ephemeral_at(
            "https://sender.example",
        ));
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
        let leased = db::letters::claim_due(&sender.db, "fed-test", 100, true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(leased.try_get::<String, _>("state").unwrap(), "leased");
        assert_eq!(leased.try_get::<i64, _>("attempts").unwrap(), 1);
        db::letters::retry_job(&sender.db, &leased, "temporary remote failure", 160)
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
        let signer = introduce(&sender, &receiver).await;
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
        let app = Router::new()
            .route(METHOD, post(deliver))
            .with_state(receiver.clone());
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
        let rows = db::letters::list(
            &receiver.db,
            "bob",
            Some("requests"),
            10,
            0,
            receiver.clock.unix(),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject, "Router delivery");
        assert!(
            db::letters::list(
                &receiver.db,
                "missing",
                Some("requests"),
                10,
                0,
                receiver.clock.unix()
            )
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
            .route(METHOD, post(deliver))
            .with_state(receiver.clone());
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

        let leased_again = db::letters::claim_due(&sender.db, "fed-test", 160, true)
            .await
            .unwrap()
            .unwrap();
        db::letters::finish_job(&sender.db, &leased_again, true, None, 160)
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
