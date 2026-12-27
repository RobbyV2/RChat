//! Public, signed address cards. The well-known resource serves only this
//! instance. Name lookups are scoped to the operator's gateways.
mod config;
pub(crate) mod ens;
mod names;
mod publish;
mod verify;

pub(crate) use config::Config;

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::header,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::{
    ApiError, ApiErrorBody, MaybeAuthed,
    access::not_found,
    admin::SiteAdmin,
    rare::{self, Rare},
    reauth::AuthedSession,
};
use crate::state::AppState;

const MEDIA_TYPE: &str = "application/vnd.rchat.card";

/// The signed address card currently held by this instance.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub(crate) struct CardInfo {
    /// True for the longer-lived card used in name records.
    pub(crate) anchor: bool,
    /// Increasing sequence number within this kind of card.
    pub(crate) seq: i64,
    /// Time the card was signed, in Unix seconds.
    pub(crate) issued: i64,
    /// Time the card expires, in Unix seconds.
    pub(crate) expires: i64,
    /// Raw CIDv1 of the complete signed card. This does not imply public pinning.
    pub(crate) cid: String,
    /// Thumbprint of the signing instance key.
    pub(crate) kid: String,
    /// CIDv1 supplied by the operator for the web client.
    pub(crate) client_cid: String,
    /// True when the build has no verified official release manifest.
    pub(crate) self_built: bool,
}

/// A name checked by this instance for display. The device must independently
/// verify the name and anchor before trusting a new instance.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ResolvedName {
    /// ArNS name sent to the configured gateways.
    pub(crate) name: String,
    /// Always "instance". The lookup supplies no proof of verification by a device.
    pub(crate) verified_by: String,
    /// Transaction ID on which both gateways agreed.
    pub(crate) transaction_id: String,
    /// Raw CIDv1 of the identical signed anchor returned by both gateways.
    pub(crate) card: String,
    /// Web client CID attested by the instance signing the anchor.
    pub(crate) client: String,
    /// Primary HTTPS origin in the signed card.
    pub(crate) primary: String,
    /// Instance ID in the signed card.
    pub(crate) instance_id: String,
    /// Thumbprint of the instance key that signed the card.
    pub(crate) kid: String,
    /// Sequence number of the anchor.
    pub(crate) seq: u64,
    /// Time the anchor expires, in Unix seconds.
    pub(crate) expires: i64,
}

/// Which of the two independently numbered cards to serve or renew.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CardQuery {
    /// Select the live card (0 or omitted) or the anchor (1).
    anchor: Option<u8>,
}

impl CardQuery {
    fn select(query: Result<Query<Self>, QueryRejection>) -> Result<bool, ApiError> {
        match query.map(|q| q.anchor) {
            Ok(None | Some(0)) => Ok(false),
            Ok(Some(1)) => Ok(true),
            _ => Err(ApiError::invalid("Use 0 or 1 for anchor", "anchor")),
        }
    }
}

/// Get this instance's signed address card
///
/// Returns the exact signed protobuf bytes of the live card or the anchor.
/// Verify the signature and the instance identity before using any route.
/// This request never contacts another instance.
#[utoipa::path(get, path = "/.well-known/rchat-card", tag = "Instance", operation_id = "get_address_card",
    params(("anchor" = Option<u8>, Query, description = "Use 1 for the anchor. The default is 0 for the live card.")),
    responses(
        (status = 200, description = "Signed rchat.net.v1.AddressCard", body = Vec<u8>, content_type = "application/vnd.rchat.card"),
        (status = 400, description = "Invalid anchor selector or malformed query", body = ApiErrorBody),
        (status = 404, description = "This instance does not publish cards", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 503, description = "Card signing or storage is unavailable", body = ApiErrorBody)
    ), security(()))]
pub(crate) async fn address_card(
    State(state): State<AppState>,
    query: Result<Query<CardQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let card = publish::get(&state, CardQuery::select(query)?, None).await?;
    Ok((
        [
            (header::CONTENT_TYPE, MEDIA_TYPE),
            (header::CACHE_CONTROL, "no-store"),
        ],
        card.bytes,
    )
        .into_response())
}

/// Renew a signed address card
///
/// Only a site administrator can issue a new sequence number. Renewing an
/// anchor changes its CID. The operator updates any external name records.
#[utoipa::path(post, path = "/api/v1/admin/networks/card/renew", tag = "Admin", operation_id = "admin_renew_address_card",
    params(("anchor" = Option<u8>, Query, description = "Use 1 to renew the anchor. The default is 0 for the live card.")),
    responses(
        (status = 200, description = "The newly signed card", body = CardInfo),
        (status = 400, description = "Invalid anchor selector or malformed query", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 404, description = "Not a site administrator, or this instance does not publish cards", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 503, description = "Card signing or storage is unavailable", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn renew(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    query: Result<Query<CardQuery>, QueryRejection>,
) -> Result<Json<CardInfo>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let card = publish::get(&state, CardQuery::select(query)?, Some(&session)).await?;
    Ok(Json(card.info))
}

/// Look up an instance by its ArNS name
///
/// For display only. The instance compares two configured HTTPS gateways
/// and checks the signed anchor. Devices verify first contact themselves.
/// Guest lookups are limited by RARE_REQUESTS_PER_HOUR and RARE_REQUESTS_PER_DAY.
/// No ENS record is accepted without a verified ENS resolver.
#[utoipa::path(get, path = "/api/v1/names/{name}", tag = "Instance", operation_id = "resolve_network_name",
    params(("name" = String, Path, description = "Lowercase ArNS name, optionally with an undername, such as chat_ar")),
    responses(
        (status = 200, description = "The instance's verified lookup for display", body = ResolvedName),
        (status = 400, description = "Invalid name", body = ApiErrorBody),
        (status = 401, description = "Invalid bearer token", body = ApiErrorBody),
        (status = 404, description = "Name or verified resolver unavailable", body = ApiErrorBody),
        (status = 429, description = "You've done this too often. Try again later. The retry time is in Retry-After.", body = ApiErrorBody),
        (status = 502, description = "Gateway disagreement, invalid answer or invalid signed anchor", body = ApiErrorBody),
        (status = 503, description = "Gateway unavailable or busy", body = ApiErrorBody)
    ), security((), ("bearer" = [])))]
pub(crate) async fn resolve(
    State(state): State<AppState>,
    MaybeAuthed(caller): MaybeAuthed,
    Path(name): Path<String>,
) -> Result<Json<ResolvedName>, ApiError> {
    let held = caller
        .is_none()
        .then(|| rare::hold(&state, Rare::NameLookup, None))
        .transpose()?;
    let answer = names::resolve(&state, &name).await.map(Json);
    if let Some(held) = held {
        held.answered(answer.as_ref().err());
    }
    answer
}

pub(super) fn primary(state: &AppState) -> Option<String> {
    let primary = state.cards.primary(state.instance.public_url.as_ref())?;
    if state.instance.keys.call_kids().len() > 8 {
        return None;
    }
    Some(primary)
}

pub(crate) fn discovery(state: &AppState) -> Option<String> {
    primary(state).map(|origin| format!("{origin}/.well-known/rchat-card"))
}

/// A transport proof must carry this instance's current, exact signed live
/// card. A replayed, self-signed or expired card cannot identify a mirror.
pub(super) async fn check_mirror(state: &AppState, bytes: &[u8]) -> Result<(), ApiError> {
    let origin = primary(state).ok_or_else(not_found)?;
    let current = publish::get(state, false, None).await?;
    let invalid = || {
        ApiError::unavailable_at(
            axum::http::StatusCode::BAD_GATEWAY,
            "The mirror did not return this site's current signed address card.",
        )
    };
    let (body, signer) = verify::local(&origin, bytes, state.clock.unix()).ok_or_else(invalid)?;
    if bytes != current.bytes.as_ref()
        || body.anchor
        || body.instance_id != state.instance.id
        || signer != state.instance.keys.active().kid
    {
        return Err(invalid());
    }
    if body.routes.len() >= 12 {
        return Err(ApiError::unavailable(
            "The address card is full. Remove a route first.",
            None,
        ));
    }
    Ok(())
}

pub(super) async fn refresh_live(state: &AppState) -> Result<(), ApiError> {
    publish::get(state, false, None).await.map(|_| ())
}

pub(crate) async fn status(state: &AppState) -> Result<Option<CardInfo>, ApiError> {
    publish::status(state).await
}

/// Periodic local renewal, also performed lazily on reads when no job copy runs.
pub(crate) async fn maintain(state: AppState) {
    if discovery(&state).is_none() {
        return;
    }
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        for anchor in [false, true] {
            if let Err(e) = publish::get(&state, anchor, None).await {
                tracing::warn!("could not renew address card (anchor={anchor}): {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
