//! A single, explicitly requested Filecoin store phase on a local calibration provider.
//! A successful read-back is a temporary copy, never a data-set commitment,
//! a proof of continued possession or a reason to release an IPFS pin.

mod piece;
mod provider;
#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::post,
};
use rchat_placement::{Placement, Store};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::super::{
    destinations::{self, MAX_BLOCK, grant},
    public,
};
use crate::api::{
    ApiError, ApiErrorBody,
    access::not_found,
    reauth::{AuthedSession, Session},
};
use crate::state::AppState;
use piece::Piece;
pub(crate) use provider::Provider;

static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/media/{id}/ipfs/{pin}/filecoin",
            post(stage_filecoin_piece),
        )
        .layer(DefaultBodyLimit::max(1024))
}

fn unavailable() -> ApiError {
    ApiError::unavailable(
        "The Filecoin calibration provider could not verify this temporary piece",
        None,
    )
}

fn disabled() -> ApiError {
    ApiError::unavailable_at(
        StatusCode::FORBIDDEN,
        "Filecoin staging is off for this file",
    )
}

/// Session pins last at most 12 hours and have no durable last-read
/// history. Only an explicit immediate policy can apply to this operation.
pub(in crate::infrastructure::stores) async fn offered(
    state: &AppState,
    placement: &Placement,
    original_bytes: usize,
) -> Result<bool, ApiError> {
    if !state.filecoin.configured_locally()
        || placement.store() != Store::Ipfs
        || placement.tiers().is_none_or(|t| t.warm_after_days != 0)
    {
        return Ok(false);
    }
    let limits = super::limits(&mut *state.db.acquire().await?).await?;
    Ok(limits.enabled
        && limits.spend_cap_month > 0
        && original_bytes as u64 >= u64::from(limits.min_mib) * 1_048_576)
}

/// One staging request for a currently active IPFS pin.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilecoinStageRequest {
    /// Private IPFS receipt returned to this device when the pin was made.
    receipt: String,
    /// Separate approval to copy this ciphertext to the site's local calibration provider.
    consent: bool,
    /// Acknowledge this is temporary and ciphertext may remain after unpinning.
    acknowledge_temporary: bool,
}

/// Verification of a temporary calibration provider copy, with no on-chain commitment.
#[derive(Serialize, ToSchema)]
pub(crate) struct FilecoinStage {
    /// Filecoin v2 PieceCID of the complete encrypted CAR.
    piece_cid: String,
    /// Number of bytes verified in the CAR, including the header and framing.
    car_bytes: i64,
    /// Time of the successful read-back in Unix seconds.
    verified_at: i64,
}

struct Source<'a> {
    state: &'a AppState,
    session: &'a Session,
    id: &'a str,
    pin: &'a str,
    receipt: &'a str,
    message: i64,
}

impl Source<'_> {
    async fn check(&self, bytes: usize) -> Result<(), ApiError> {
        let Self {
            state,
            session,
            id,
            pin,
            receipt,
            message,
        } = *self;
        if public::staging_message(state, session, id, pin, receipt).await? != message {
            return Err(not_found());
        }
        let original = grant::permit_copy(state, session, id, message, Store::Ipfs).await?;
        if !offered(state, &original.placement, original.size).await? {
            return Err(disabled());
        }
        // Check the full ciphertext and framing against the account's
        // remaining budget. No new durable object is charged to the site.
        if bytes != 0 && original.budget != 0 {
            let used: i64 = sqlx::query_scalar(crate::db::media::ACCOUNT_USED)
                .bind(&session.user.username)
                .bind(state.clock.unix())
                .bind(crate::api::media::MEDIA_TTL_SECS)
                .fetch_one(&state.db)
                .await?;
            let pinned: i64 = sqlx::query_scalar(
                "SELECT CAST(COALESCE(SUM(padded_size),0) AS BIGINT) FROM media_ipfs_pins WHERE uid=$1",
            )
            .bind(session.user.uid)
            .fetch_one(&state.db)
            .await?;
            let occupied = used.max(0).saturating_add(pinned.max(0)) as u64;
            if occupied.saturating_add(bytes as u64) > original.budget {
                return Err(ApiError::limit(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Your storage budget has no room for this temporary copy",
                    &rchat_settings::items::UPLOAD_BUDGET_MIB,
                ));
            }
        }
        Ok(())
    }

    async fn stage(&self) -> Result<Json<FilecoinStage>, ApiError> {
        self.check(0).await?;
        let _transfer = TRANSFERS.try_acquire().map_err(|_| unavailable())?;
        let input = destinations::room(self.state, self.session).await?;
        let _car = destinations::room(self.state, self.session).await?;
        let _readback = destinations::room(self.state, self.session).await?;
        let (bytes, message) =
            public::staging_source(self.state, self.session, self.id, self.pin, self.receipt)
                .await?;
        if message != self.message {
            return Err(not_found());
        }
        let piece = tokio::task::spawn_blocking(move || {
            let _held = input;
            Piece::from_block(&bytes)
        })
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(unavailable)?;
        let len = piece.bytes.len();
        self.check(len).await?;
        self.state.filecoin.store(&piece, self.check(len)).await?;
        self.check(len).await?;
        Ok(Json(FilecoinStage {
            piece_cid: piece.cid,
            car_bytes: len as i64,
            verified_at: self.state.clock.unix(),
        }))
    }
}

/// Verify a temporary Filecoin piece on the site's local calibration provider
///
/// Requires the uploader's original direct session and private IPFS receipt.
/// Sends only the encrypted CAR to a configured loopback calibration provider. The site
/// must opt in to immediate staging and permit this file size with a positive
/// cap. No payment, commitment, IPFS publication or unpin is performed.
#[utoipa::path(post, path = "/api/v1/media/{id}/ipfs/{pin}/filecoin", tag = "Media",
    params(("id" = String, Path, description = "Original media id"),
           ("pin" = String, Path, description = "Active IPFS pin owned by this session")),
    request_body = FilecoinStageRequest,
    responses(
        (status = 200, description = "Temporary piece verified by read-back", body = FilecoinStage),
        (status = 400, description = "Consent and acknowledgment required", body = ApiErrorBody),
        (status = 401, description = "Sign in for this operation", body = ApiErrorBody),
        (status = 403, description = "Policy or calibration provider unavailable", body = ApiErrorBody),
        (status = 404, description = "No eligible live pin for this session", body = ApiErrorBody),
        (status = 413, description = "Request or file too large", body = String, content_type = "text/plain"),
        (status = 422, description = "Invalid request", body = String, content_type = "text/plain"),
        (status = 429, description = "Storage or transfer limit reached", body = ApiErrorBody),
        (status = 503, description = "Staging or verification failed", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn stage_filecoin_piece(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, pin)): Path<(String, String)>,
    Json(request): Json<FilecoinStageRequest>,
) -> Result<Json<FilecoinStage>, ApiError> {
    if !request.consent || !request.acknowledge_temporary {
        return Err(ApiError::invalid(
            "Confirm temporary staging of the encrypted piece",
            "consent",
        ));
    }
    if !state.filecoin.configured_locally() {
        return Err(disabled());
    }
    let message = public::staging_message(&state, &session, &id, &pin, &request.receipt).await?;
    let source = Source {
        state: &state,
        session: &session,
        id: &id,
        pin: &pin,
        receipt: &request.receipt,
        message,
    };
    tokio::time::timeout(std::time::Duration::from_secs(24), source.stage())
        .await
        .map_err(|_| unavailable())?
}
