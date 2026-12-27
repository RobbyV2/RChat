//! A private secondary copy on the uploader's own device. The caller stores
//! the sealed block and must present that block on every open. The instance
//! keeps only a revocable grant and the CID of the opaque block. Nothing
//! here publishes, dials a node, accepts an address or changes upload defaults.

pub(super) mod block;
pub(super) mod grant;
#[cfg(test)]
mod tests;

use std::time::{Duration, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::api::access::not_found;
use crate::api::media::{self, Held};
use crate::api::reauth::{AuthedSession, Session};
use crate::api::{ApiError, ApiErrorBody, OkResp, ok};
use crate::state::AppState;

pub(super) const MAX_BLOCK: usize = 1024 * 1024;
const BINARY: &str = "application/octet-stream";
// No key is stored in the grant table. Device key records can never outlive
// the grace period of the content key that sealed them, even across rotation.
const LIFETIME: i64 = 12 * 3600;
const _: () = assert!(LIFETIME < crate::api::seal::rotate::DESTROY_AFTER);

/// Remove a bounded batch of expired grants even when nobody is making new pins.
pub(crate) async fn sweep(state: &AppState) -> sqlx::Result<()> {
    grant::expire(&mut *state.db.acquire().await?, state.clock.unix(), 512).await
}

/// Device copies use the strict request bucket and direct account sessions.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/media/{id}/device-pins",
            post(pin_device_media).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/media/{id}/device-pins/{pin}/open",
            post(open_device_media),
        )
        .route("/media/{id}/device-pins/{pin}", delete(remove_device_media))
}

/// Consent to keep one particular attachment on this device.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DevicePinRequest {
    /// The original hosted message, authored by the signed-in uploader.
    message: i64,
    /// Must be true for this request. No standing or implied consent is accepted.
    consent: bool,
}

fn too_large() -> ApiError {
    ApiError::invalid_at(
        StatusCode::PAYLOAD_TOO_LARGE,
        "A device copy must fit in 1 MiB including encryption and padding",
        "file",
    )
}

fn invalid() -> ApiError {
    ApiError::invalid("This device copy could not be verified", "file")
}

pub(super) async fn room(state: &AppState, session: &Session) -> Result<Held, ApiError> {
    let slot = media::reading_slot(&state.db, &session.user.username)?;
    media::reserve(slot, None, MAX_BLOCK, false).await
}

/// Both ciphertext and the explicitly downloaded file are opaque attachments.
/// Stop an in-progress read at the earlier of the grant and original deadlines.
pub(super) fn send(
    state: &AppState,
    bytes: Vec<u8>,
    held: Held,
    until: i64,
) -> Result<Response, ApiError> {
    let clock = state.clock.clone();
    if until <= clock.unix() {
        return Err(not_found());
    }
    let length = bytes.len();
    let expires = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(until as u64));
    let stream = media::send_held(bytes, held)
        .into_data_stream()
        .take_while(move |_| std::future::ready(clock.unix() < until));
    Response::builder()
        .header(header::CONTENT_TYPE, BINARY)
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(header::CONTENT_SECURITY_POLICY, media::MEDIA_CSP)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::EXPIRES, expires)
        .header(header::CONTENT_LENGTH, length)
        .body(Body::from_stream(stream))
        .map_err(ApiError::internal)
}

/// Use the same authorization, body stream, size and seal checks as a normal
/// download, with access only to the named bucket approved by the grant.
/// Neither a lost route nor a concurrent move can choose the default bucket.
pub(super) async fn read_original(
    state: &AppState,
    session: &Session,
    id: &str,
    original: &grant::Original,
) -> Result<axum::body::Bytes, ApiError> {
    let mut local = state.clone();
    local.s3 = None;
    local.named_stores = match &original.store {
        Some(label) => {
            let store = state.named_stores.get(label).ok_or_else(not_found)?;
            std::sync::Arc::new(std::collections::BTreeMap::from([(
                label.clone(),
                store.clone(),
            )]))
        }
        None => Default::default(),
    };
    let response = media::download_for(
        &local,
        state.db.clone(),
        Method::GET,
        HeaderMap::new(),
        id.to_owned(),
        Some(&session.user.plain()),
    )
    .await?;
    if response.status() != StatusCode::OK {
        return Err(not_found());
    }
    let bytes = to_bytes(response.into_body(), original.size)
        .await
        .map_err(|_| invalid())?;
    if bytes.len() != original.size {
        return Err(invalid());
    }
    Ok(bytes)
}

/// Keep an encrypted copy of your attachment on this device
///
/// Explicitly creates a private copy of your own hosted attachment or voice message.
/// Save the entire binary response on this device. Its first 16 bytes, encoded as
/// lowercase hex, are the pin for opening or removing it. Requires an active session,
/// site encryption keys, downloads and uploads, and a storage rule allowing your own
/// node. The original stays on the site. Only files in its database or a named
/// site bucket up to 960 KiB qualify. This never publishes a copy. Disappearing
/// and end-to-end messages do not qualify.
/// Replacing a copy revokes the previous grant for that file and session. A copy
/// expires with the original, at sign-out, or after 12 hours, whichever comes first.
#[utoipa::path(post, path = "/api/v1/media/{id}/device-pins", tag = "Media",
    params(("id" = String, Path, description = "Media id of the original file")),
    request_body = DevicePinRequest,
    responses(
        (status = 200, description = "Opaque encrypted block for this device", content_type = "application/octet-stream", body = Vec<u8>,
            headers(("Expires" = String, description = "Latest time the site will open this block, in HTTP date format"))),
        (status = 400, description = "Explicit consent is required", body = ApiErrorBody),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 403, description = "The current storage or account policy forbids this copy", body = ApiErrorBody),
        (status = 404, description = "No eligible original attachment you own and can read", body = ApiErrorBody),
        (status = 409, description = "The site cannot protect the copy without encryption keys", body = ApiErrorBody),
        (status = 413, description = "The file or device block is too large", body = ApiErrorBody),
        (status = 429, description = "Too many requests or transfers", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn pin_device_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(request): Json<DevicePinRequest>,
) -> Result<Response, ApiError> {
    if !request.consent {
        return Err(ApiError::invalid("Confirm this device copy", "consent"));
    }
    let original = grant::permit(&state, &session, &id, request.message).await?;
    let input = room(&state, &session).await?;
    let output = room(&state, &session).await?;
    let sealer = block::sealer(&state).await?;
    let source = read_original(&state, &session, &id, &original).await?;
    let until = original.until;
    let binding = original.binding(&id, session.user.uid, until);
    let initial = binding.clone();
    let sealed = tokio::task::spawn_blocking(move || {
        let _held = input;
        block::seal(&original.placement, &source, &sealer, &initial)
    })
    .await
    .map_err(ApiError::internal)??;
    let current = grant::permit(&state, &session, &id, request.message).await?;
    if current.until < until || current.binding(&id, session.user.uid, until) != binding {
        return Err(not_found());
    }
    grant::save(&state, &session, &id, request.message, until, &sealed).await?;
    send(&state, sealed.bytes, output, until)
}

/// Open your encrypted device copy
///
/// Send the complete unmodified block as an octet stream using the same session.
/// Only the original uploader can open it. The site checks the current message,
/// permission, storage rules, expiry, content identifier and every authenticated
/// chunk before it returns any file bytes. A failed check never downloads a
/// replacement from the site or another network.
#[utoipa::path(post, path = "/api/v1/media/{id}/device-pins/{pin}/open", tag = "Media",
    params(("id" = String, Path, description = "Original media id"),
           ("pin" = String, Path, description = "First 16 block bytes as 32 lowercase hex characters")),
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The exact local block returned when pinning"),
    responses(
        (status = 200, description = "Verified original file bytes", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "The local copy failed verification", body = ApiErrorBody),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 403, description = "Policy no longer permits this copy", body = ApiErrorBody),
        (status = 404, description = "Missing, expired, revoked or inaccessible copy", body = ApiErrorBody),
        (status = 408, description = "The upload stopped sending bytes", body = ApiErrorBody),
        (status = 413, description = "The block is too large", body = ApiErrorBody),
        (status = 415, description = "An octet stream is required", body = ApiErrorBody),
        (status = 429, description = "Too many requests or transfers", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn open_device_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, pin)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        != Some(BINARY)
    {
        return Err(ApiError::invalid_at(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Send the stored device block",
            "file",
        ));
    }
    let before = grant::find(&state, &session, &id, &pin).await?;
    let source = grant::permit(&state, &session, &id, before.message).await?;
    let length = block::length(source.size)?;
    if media::declared_length(&headers).is_some_and(|n| n > length as u64) {
        return Err(too_large());
    }
    let input = media::read_raw(body, length, room(&state, &session).await?, too_large).await?;
    // A request may have stalled. Verify the session, original and current
    // destination rules again, then check revocation after opening the block.
    let current = grant::find(&state, &session, &id, &pin).await?;
    if current != before {
        return Err(not_found());
    }
    let original = grant::permit(&state, &session, &id, current.message).await?;
    let binding = original.binding(&id, session.user.uid, current.until);
    let held = room(&state, &session).await?;
    let opened = block::open(&state, &current, &binding, original.size, input).await?;
    if grant::find(&state, &session, &id, &pin).await? != current {
        return Err(not_found());
    }
    send(&state, opened, held, original.until.min(current.until))
}

/// Remove your device copy
///
/// Revokes the pin in this session. Remove the device's local block as well.
/// This works after a storage rule changes and does not change the original
/// message or its attachment. Missing or already removed pins have the same answer.
#[utoipa::path(delete, path = "/api/v1/media/{id}/device-pins/{pin}", tag = "Media",
    params(("id" = String, Path, description = "Original media id"),
           ("pin" = String, Path, description = "First 16 block bytes as 32 lowercase hex characters")),
    responses(
        (status = 200, description = "The caller has no such active pin", body = OkResp),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn remove_device_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, pin)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    grant::remove(&state, &session, &id, &pin).await?;
    Ok(ok())
}
