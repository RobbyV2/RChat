//! Only authenticated peers reach the holder. A file's digest can be reused
//! across ranges of an immutable upload, never the authorization to read it.
use super::*;
use axum::http::Method;
use futures_util::StreamExt;
use std::{collections::HashMap, sync::Mutex};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(&format!("/fed{UPLOAD}"), post(receive))
        .route(&format!("/fed{MEDIA}"), post(fetch))
}

async fn receive(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, request) = match authenticate::<UploadRequest>(&state, &headers, &body, UPLOAD).await
    {
        Ok(v) => v,
        Err(response) => return response,
    };
    match Box::pin(upload::save(&state, &peer, request)).await {
        Ok(v) => proto(v),
        Err(e) => e.into_response(),
    }
}

async fn fetch(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, request) = match authenticate::<MediaRequest>(&state, &headers, &body, MEDIA).await {
        Ok(v) => v,
        Err(response) => return response,
    };
    match Box::pin(read(&state, &peer, request)).await {
        Ok(v) => proto(v),
        Err(e) => e.into_response(),
    }
}

pub(super) async fn actor(
    state: &AppState,
    peer: &Peer,
    name: &str,
    method: &str,
) -> Result<User, ApiError> {
    permitted(&state.db, &peer.0, method, Dir::In).await?;
    let user = peer.person(&state.db, name).await?;
    capacity::relay(state, format!("member\n{}", user.username)).await?;
    Ok(user)
}

pub(super) async fn allowed(state: &AppState, peer: &Peer, server: &str) -> Result<(), ApiError> {
    let rules = membership(&mut *state.db.acquire().await?, server, &peer.0).await?;
    rules
        .check(
            &peer.0,
            state.limits.fed_remote_members_per_server,
            0,
            Status::Member,
        )
        .map_err(|_| not_found())?;
    Ok(())
}

static DIGESTS: LazyLock<Mutex<HashMap<String, Vec<u8>>>> = LazyLock::new(Default::default);

async fn read(
    state: &AppState,
    peer: &Peer,
    request: MediaRequest,
) -> Result<MediaResponse, ApiError> {
    let user = actor(state, peer, &request.username, MEDIA).await?;
    let db = &state.db;
    let msg = access::resolve_message(db, request.media, Some(&user), &Proof::none()).await?;
    let channel = msg.channel().ok_or_else(not_found)?;
    allowed(state, peer, channel.server().member()?.name()).await?;
    let id = msg.scope().media_id().ok_or_else(not_found)?;
    let size: i64 = sqlx::query_scalar(
        "SELECT f.size FROM messages m JOIN media f ON f.id=m.media_id
        WHERE m.id=$1 AND m.channel_id=$2 AND m.media_id=$3 AND m.media_kind='server'
        AND m.media_removed=0 AND m.e2ee=0 AND f.e2ee=0",
    )
    .bind(request.media)
    .bind(channel.id())
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let size = u64::try_from(size).map_err(|_| not_found())?;
    if size > state.limits.upload_bytes() as u64 || request.offset > size {
        return Err(not_found());
    }
    let start = request.offset;
    let end = size.min(start + u64::from(request.max).min(chunk(state) as u64));
    let key = format!("{}\n{id}", db::pool_key(db));
    let digest = DIGESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    let mut headers = HeaderMap::new();
    if digest.is_some() {
        if start == end {
            headers.insert(
                header::IF_NONE_MATCH,
                format!("\"{id}\"").parse().map_err(ApiError::internal)?,
            );
        } else {
            headers.insert(
                header::RANGE,
                format!("bytes={start}-{}", end - 1)
                    .parse()
                    .map_err(ApiError::internal)?,
            );
        }
    }
    let response = media::download_for(
        state,
        db.clone(),
        Method::GET,
        headers,
        id.to_owned(),
        Some(&user),
    )
    .await?;
    let (mut at, limit) = match response.status() {
        StatusCode::OK => (0, size),
        StatusCode::PARTIAL_CONTENT if digest.is_some() => (start, end),
        StatusCode::NOT_MODIFIED if digest.is_some() && start == end => (start, start),
        _ => return Err(not_found()),
    };
    let mut data = Vec::with_capacity((end - start) as usize);
    let mut hash = Sha256::new();
    let mut stream = response.into_body().into_data_stream();
    while let Some(piece) = stream.next().await {
        let piece = piece.map_err(ApiError::internal)?;
        let next = at + piece.len() as u64;
        if next > limit {
            return Err(not_found());
        }
        if digest.is_none() {
            hash.update(&piece);
        }
        if next > start && at < end {
            data.extend_from_slice(
                &piece[(start.max(at) - at) as usize..(end.min(next) - at) as usize],
            );
        }
        at = next;
    }
    if at != limit || data.len() as u64 != end - start {
        return Err(not_found());
    }
    let sha256 = digest.unwrap_or_else(|| {
        let digest = hash.finalize().to_vec();
        let mut hashes = DIGESTS.lock().unwrap_or_else(|e| e.into_inner());
        if hashes.len() >= 4096 {
            hashes.clear();
        }
        hashes.insert(key, digest.clone());
        digest
    });
    Ok(MediaResponse {
        data,
        size,
        sha256,
        mime: BINARY.into(),
        eof: end == size,
    })
}
