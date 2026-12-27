//! A separate, explicit IPFS destination for copies of a live hosted attachment.
//! No upload, default, preview, saved choice or background job publishes anything.
//! Kubo gets only padded ciphertext. The owner keeps the ring-sealed receipt.
//! Neither a public CID nor a restored database contains the file key.

mod block;
mod kubo;
mod pins;
#[cfg(test)]
mod tests;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, post};
use axum::{Json, Router};
use rchat_placement::{Class, Exposure, KeyHome, Level, Placement, Store, decide};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::destinations::{self, MAX_BLOCK, grant};
use super::{Choice, Policy, refused};
use crate::api::access::not_found;
use crate::api::reauth::AuthedSession;
use crate::api::{ApiError, ApiErrorBody, OkResp, ok};
use crate::state::AppState;

use block::Ciphertext;
pub(crate) use kubo::Kubo;
pub(crate) use pins::sweep;

/// Validate an existing pin without contacting any node. The staging
/// caller also rechecks the live message and destination before each use.
pub(super) async fn staging_message(
    state: &AppState,
    session: &crate::api::reauth::Session,
    id: &str,
    pin: &str,
    receipt: &str,
) -> Result<i64, ApiError> {
    Ok(pins::find(state, session, id, pin, receipt).await?.message)
}

/// Only the existing padded, CID-verified block can leave for a staging
/// check. Neither a decryption key nor a new IPFS write is needed.
pub(super) async fn staging_source(
    state: &AppState,
    session: &crate::api::reauth::Session,
    id: &str,
    pin: &str,
    receipt: &str,
) -> Result<(Vec<u8>, i64), ApiError> {
    let ticket = pins::find(state, session, id, pin, receipt).await?;
    if state.ipfs.identity().await? != ticket.node {
        return Err(unavailable());
    }
    let bytes = state.ipfs.get(&ticket.cid, ticket.size).await?;
    if pins::find(state, session, id, pin, receipt).await? != ticket {
        return Err(not_found());
    }
    Ok((bytes, ticket.message))
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/media/{id}/ipfs", post(pin_ipfs_media))
        .route("/media/{id}/ipfs/{pin}/open", post(open_ipfs_media))
        .route("/media/{id}/ipfs/{pin}", delete(unpin_ipfs_media))
        .layer(DefaultBodyLimit::max(2048))
}

fn unavailable() -> ApiError {
    ApiError::unavailable("The site's IPFS node could not verify this operation", None)
}

fn disabled() -> ApiError {
    ApiError::unavailable_at(StatusCode::FORBIDDEN, "IPFS copies are off for this file")
}

/// Run the shared placement model with IPFS enabled only for this explicit
/// operation. A site force never substitutes for a manager's permission to
/// publish. No remote pins, paid tiers, clear uploads or direct messages.
pub(super) fn plan(
    state: &AppState,
    policy: &Policy,
    class: Class,
    level: Level,
    size: usize,
) -> Result<Placement, ApiError> {
    if state.ipfs.target().is_none()
        || !state.crypt.ready()
        || !matches!(class, Class::Attachment | Class::VoiceMessage)
        || level == Level::EndToEnd
        || !policy.place.as_ref().is_some_and(|rows| {
            rows.iter().any(|(kind, row)| {
                *kind == class
                    && row.allowed.contains(&Store::Ipfs)
                    && row.forced.is_none_or(|s| s == Store::Ipfs)
            })
        })
    {
        return Err(disabled());
    }
    let mut site = policy.site.clone();
    site.ready.insert(Store::Ipfs);
    let mut ask = policy.ask(
        class,
        level,
        size as u64,
        Choice {
            store: Some(Store::Ipfs),
            saved: None,
        },
    );
    ask.site = Some(&site);
    let placement = decide(&ask).map_err(refused)?;
    if placement.store() != Store::Ipfs
        || placement.exposure() != Exposure::Ciphertext(KeyHome::Instance)
        || !placement.pad()
        || placement.pin_remote()
    {
        return Err(disabled());
    }
    Ok(placement)
}

/// Approval for one public-network copy. Both confirmations are required.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IpfsPinRequest {
    /// Original server message written by the uploader.
    message: i64,
    /// The uploader chose to pin this specific attachment on public IPFS.
    consent: bool,
    /// The uploader understands that other nodes can retain encrypted copies after unpinning.
    acknowledge_copies: bool,
}

/// Keep this response private on the device that requested the copy.
#[derive(Serialize, ToSchema)]
pub(crate) struct IpfsPin {
    /// Random handle for opening and revoking this pin.
    pin: String,
    /// CIDv1 of the padded ciphertext, never a digest of the original file.
    cid: String,
    /// Opaque server-sealed file key, usable only with the original session and file.
    receipt: String,
    /// Latest possible opening time in Unix seconds. Losing access ends it sooner.
    expires_at: i64,
    /// Number of ciphertext bytes pinned on IPFS, including padding.
    padded_size: u64,
}

/// Proof that the signed-in owner retained the original pin response.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IpfsRead {
    /// The private receipt from the pin response, sent only to this site.
    receipt: String,
}

/// Pin an encrypted attachment on public IPFS
///
/// The signed-in uploader must explicitly confirm this file and acknowledge
/// that other nodes can keep encrypted copies after removal. The site and
/// server must both allow IPFS. The original stays on this site. Only the
/// uploader's own non-disappearing server attachments and voice messages
/// in the database or a named site bucket qualify, up to 960 KiB. End-to-end messages are
/// excluded. A pin expires at sign-out, loss of access, the original deadline
/// or after 12 hours. Keep the private receipt to open the pin in this session.
#[utoipa::path(post, path = "/api/v1/media/{id}/ipfs", tag = "Media",
    params(("id" = String, Path, description = "Media id of the attachment")),
    request_body = IpfsPinRequest,
    responses(
        (status = 200, description = "Verified pin and private receipt", body = IpfsPin),
        (status = 400, description = "Both confirmations are required", body = ApiErrorBody),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 403, description = "The site or server does not permit a public copy", body = ApiErrorBody),
        (status = 404, description = "No eligible attachment you own and can read", body = ApiErrorBody),
        (status = 409, description = "A pin is already being written or the file changed", body = ApiErrorBody),
        (status = 413, description = "The padded copy exceeds one MiB or the account limit", body = ApiErrorBody),
        (status = 429, description = "Too many requests or the upload budget is full", body = ApiErrorBody),
        (status = 503, description = "IPFS could not verify this pin", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn pin_ipfs_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(request): Json<IpfsPinRequest>,
) -> Result<Json<IpfsPin>, ApiError> {
    if !request.consent || !request.acknowledge_copies {
        return Err(ApiError::invalid(
            "Confirm that encrypted copies may remain on IPFS",
            "consent",
        ));
    }
    let message = request.message;
    let original = grant::permit_copy(&state, &session, &id, message, Store::Ipfs).await?;
    let input = destinations::room(&state, &session).await?;
    let _output = destinations::room(&state, &session).await?;
    let _transfer = destinations::room(&state, &session).await?;
    let sealer = destinations::block::sealer(&state).await?;
    let source = if original.store.is_some() {
        let bytes = destinations::read_original(&state, &session, &id, &original).await?;
        zeroize::Zeroizing::new(bytes.to_vec())
    } else {
        block::source(&state, &id, original.size).await?
    };
    let until = original.until;
    let binding = original.binding(&id, session.user.uid, until);
    let initial = binding.clone();
    let (object, pin) = tokio::task::spawn_blocking(move || {
        let _input = input;
        block::seal(&original.placement, &source, &sealer, &initial, until)
    })
    .await
    .map_err(ApiError::internal)??;
    let check = || async {
        let current = grant::permit_copy(&state, &session, &id, message, Store::Ipfs).await?;
        if current.until < until || current.binding(&id, session.user.uid, until) != binding {
            return Err(not_found());
        }
        Ok(current)
    };
    let current = check().await?;
    let node = state.ipfs.identity().await?;
    // Staging commits a cleanup entry before the first external byte. Abort,
    // timeout and crash leave no readable key and an unpin for the jobs role.
    // Bound the entire operation including slow database acquisition so that
    // an abandoned reservation cannot start a put after the cleanup lease.
    let result = tokio::time::timeout(std::time::Duration::from_secs(25), async {
        pins::stage(&state, &session, &id, message, &current, &pin, &node).await?;
        check().await?;
        if state.clock.unix() >= until {
            return Err(not_found());
        }
        state.ipfs.put(&object).await?;
        state.ipfs.get(&object.cid, object.bytes.len()).await?;
        check().await?;
        pins::activate(&state, &session, &id, &pin).await
    })
    .await
    .unwrap_or_else(|_| Err(unavailable()));
    if let Err(error) = result {
        pins::discard(&state, &session, &id, &pin.pin).await?;
        return Err(error);
    }
    Ok(Json(pin))
}

/// Open an encrypted IPFS pin
///
/// Only the original uploader in the same live session can use the private
/// receipt. The site verifies the original message, placement, expiry, CID
/// and every encrypted chunk. A failure never downloads a replacement from
/// the ordinary media store or asks an outside gateway.
#[utoipa::path(post, path = "/api/v1/media/{id}/ipfs/{pin}/open", tag = "Media",
    params(("id" = String, Path, description = "Original media id"),
        ("pin" = String, Path, description = "Pin handle returned to this session")),
    request_body = IpfsRead,
    responses(
        (status = 200, description = "Verified original file", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 403, description = "IPFS copies are disabled here", body = ApiErrorBody),
        (status = 404, description = "Missing, expired, revoked or inaccessible pin", body = ApiErrorBody),
        (status = 429, description = "Too many transfers", body = ApiErrorBody),
        (status = 503, description = "The public block could not be verified", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn open_ipfs_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, pin)): Path<(String, String)>,
    Json(request): Json<IpfsRead>,
) -> Result<Response, ApiError> {
    let ticket = pins::find(&state, &session, &id, &pin, &request.receipt).await?;
    let original = grant::permit_copy(&state, &session, &id, ticket.message, Store::Ipfs).await?;
    let binding = original.binding(&id, session.user.uid, ticket.until);
    let held = destinations::room(&state, &session).await?;
    let input = destinations::room(&state, &session).await?;
    if state.ipfs.identity().await? != ticket.node {
        return Err(unavailable());
    }
    let verified = state.ipfs.get(&ticket.cid, ticket.size).await?;
    let key = block::key(&state, &request.receipt, &binding, &pin, &ticket.cid).await?;
    let opened = tokio::task::spawn_blocking(move || {
        let _input = input;
        destinations::block::open_chunks(&key, original.size, &verified)
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|_| unavailable())?;
    let current = grant::permit_copy(&state, &session, &id, ticket.message, Store::Ipfs).await?;
    if current.binding(&id, session.user.uid, ticket.until) != binding
        || pins::find(&state, &session, &id, &pin, &request.receipt).await? != ticket
    {
        return Err(not_found());
    }
    destinations::send(&state, opened, held, current.until.min(ticket.until))
}

/// Unpin an encrypted IPFS copy
///
/// Revocation takes effect on this site immediately, even when the node
/// is offline. The jobs service retries removal from the configured node.
/// Other IPFS nodes can retain ciphertext. This leaves the hosted original
/// untouched. Missing and already removed pins have the same answer.
#[utoipa::path(delete, path = "/api/v1/media/{id}/ipfs/{pin}", tag = "Media",
    params(("id" = String, Path, description = "Original media id"),
        ("pin" = String, Path, description = "Pin handle returned to this session")),
    responses(
        (status = 200, description = "This session has no such active pin", body = OkResp),
        (status = 401, description = "A live account session is required", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn unpin_ipfs_media(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, pin)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    pins::discard(&state, &session, &id, &pin).await?;
    Ok(ok())
}

#[cfg(test)]
pub(super) fn isolated_staging_node() -> Kubo {
    Kubo::isolated(tests::Node::default())
}
