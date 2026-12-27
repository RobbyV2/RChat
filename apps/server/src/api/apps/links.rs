//! Bilateral contracts between installed server apps. Offers are
//! private until reciprocal. Sending additionally requires both owners to have
//! approved each other's current offer and both installation revisions.
use super::{
    Actor, ApiError, App, AppState, Authed, OkResp, Settings, Switches, Tx, User, log, not_found,
    ok, open_primary, records,
};
use crate::api::SettingsExt as _;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

mod contract;
mod delivery;
mod relay;
pub(crate) mod remote;
mod review;
mod statements;
mod store;
#[cfg(test)]
mod tests;

pub(super) use delivery::after_write;
pub(crate) use relay::dispatch;
pub(super) use relay::enqueue;

pub(super) fn validate(def: &Value) -> Result<(), ApiError> {
    contract::validate(def)
}

/// Optionally ask only for the destinations of a visible record.
#[derive(Deserialize, IntoParams, ToSchema)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AppLinksQuery {
    /// A record visible to this member.
    record: Option<String>,
}

/// Offer to exchange descriptions with another local server app.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppLinkOffer {
    /// Local installation number supplied by its owner.
    peer: i64,
    /// The contract name in both definitions.
    name: String,
}

/// A response to the review of one specific pair of installations.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppLinkDecision {
    /// approve, pause or end.
    decision: String,
    /// Revision of the installation being managed.
    revision: i64,
    /// Revision of the reviewed peer.
    peer_revision: i64,
    /// Counterpart of the reviewed offer. Changes after either side pauses.
    generation: i64,
}

/// One explicit source to destination mapping. Counts are withheld from members.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppLinkRoute {
    /// Source collection.
    collection: String,
    /// Ceiling after intersecting both declarations. Both projections may remove more fields.
    fields: Vec<String>,
    /// Destination collection.
    into: String,
    /// Source read rule evaluated as the named link.
    see: String,
    /// Destination collection's read rule.
    readers: String,
    /// Current link-readable records, null if the bounded review cannot count them.
    #[schema(required)]
    records: Option<i64>,
    /// Current eligible readers, null for a dynamic audience or an incomplete count.
    #[schema(required)]
    members: Option<i64>,
}

/// One owner offer or active member disclosure.
#[derive(Serialize, ToSchema, Default)]
pub struct AppLink {
    /// The local offer number.
    id: i64,
    /// Name in both definitions.
    name: String,
    /// HTTPS origin for a remote consent review, absent for a local link.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    /// Other installation.
    peer: i64,
    /// offered, incompatible, review, paused, unavailable or active.
    state: String,
    /// This installation's revision.
    revision: i64,
    /// Other revision, or zero until paired.
    peer_revision: i64,
    /// Pass this value back with the review.
    generation: i64,
    /// This owner approved these revisions and offers.
    approved: bool,
    /// The other owner approved these revisions and offers.
    peer_approved: bool,
    /// Other server name, empty until paired.
    server: String,
    /// Other app's display name, empty until paired.
    title: String,
    /// Outgoing routes for review.
    sends: Vec<AppLinkRoute>,
    /// Incoming routes for review.
    receives: Vec<AppLinkRoute>,
}

/// A local review, a list of active destinations, or record-specific labels.
#[derive(Serialize, ToSchema, Default)]
pub struct AppLinks {
    /// Only the actual server owner may consent.
    owner: bool,
    /// Remote delivery is available with a fresh signed permit.
    remote: bool,
    /// This owner can exchange signed descriptions. This does not authorize sending data.
    remote_review: bool,
    /// Offers and contracts visible to this caller.
    links: Vec<AppLink>,
    /// Destinations that received or could receive the selected record.
    shared_with: Vec<String>,
}

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "Reload the app link and review it again.",
    )
}

async fn access(
    state: &AppState,
    user: &User,
    id: i64,
) -> Result<(Tx, App, Actor, Settings), ApiError> {
    let settings = Settings::cached(&state.db).await;
    Switches::site(&settings).on::<rchat_settings::features::AppLinks>()?;
    let (tx, app, actor) = open_primary(state, user, id).await?;
    if app.dm.is_some() {
        return Err(not_found());
    }
    Ok((tx, app, actor, settings))
}

/// Review app links or read the sharing line of a visible record.
///
/// Owners can review offers. For a record, members see only the destinations
/// shared with them by its current visibility rules and transfer history.
#[utoipa::path(get, path="/api/v1/apps/{app}/links", tag="Apps",
    params(("app"=i64,Path,description="Installation number"), AppLinksQuery),
    responses((status=200,description="Visible app links",body=AppLinks),(status=404,description="Not available",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_links(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<AppLinksQuery>,
) -> Result<Json<AppLinks>, ApiError> {
    let (mut tx, app, actor, settings) = access(&state, &user, id).await?;
    let mut result = AppLinks {
        owner: actor.owner,
        remote: crate::fed::apps::available(&state, &settings),
        ..Default::default()
    };
    if let Some(record) = query.record {
        result.shared_with =
            delivery::shared_with(&state, &mut tx, &app, &actor, &settings, &record).await?;
    } else {
        result.remote_review = actor.owner && result.remote;
        if actor.owner || result.remote {
            result.links = remote::list(&state, &mut tx, &app, &actor, &settings, user.uid).await?;
        }
        for offer in store::offers(&mut tx, id).await? {
            if !actor.owner && !offer.approved_here(&app) {
                continue;
            }
            let Some(mut pair) = store::pair(&state, &mut tx, &app, &offer, actor.now).await?
            else {
                if actor.owner {
                    result.links.push(offer.pending(&app));
                }
                continue;
            };
            if actor.owner {
                review::describe(
                    &mut tx,
                    &app,
                    &mut pair,
                    actor.now,
                    settings.on(crate::api::features::Feature::ServerOnboarding),
                )
                .await?;
            } else if pair.active() {
                pair.link.generation = 0;
                pair.link.peer_revision = 0;
                pair.link.sends.clear();
                pair.link.receives.clear();
            } else {
                continue;
            }
            result.links.push(pair.link);
        }
    }
    tx.commit().await?;
    Ok(Json(result))
}

/// Offer a local app link. Neither owner can send records at this step.
///
/// The other installation must make a matching offer before either owner
/// can review the exact fields and approve a transfer.
#[utoipa::path(post, path="/api/v1/apps/{app}/links", tag="Apps", request_body=AppLinkOffer,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Offer recorded",body=OkResp),(status=404,description="Not available",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_link_offer(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(input): Json<AppLinkOffer>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, app, actor, _) = access(&state, &user, id).await?;
    if !actor.owner {
        return Err(not_found());
    }
    store::offer(&mut tx, &app, user.uid, &input).await?;
    log(&mut tx, &app, &actor, "link_offered").await?;
    tx.commit().await?;
    Ok(ok())
}

/// Approve the reviewed revisions, pause both directions or end a link.
///
/// Rejects stale reviews. A new offer or app revision requires fresh approval
/// from both owners before records can cross again.
#[utoipa::path(post, path="/api/v1/apps/{app}/links/{link}", tag="Apps", request_body=AppLinkDecision,
    params(("app"=i64,Path,description="Installation number"),("link"=i64,Path,description="Local offer number")),
    responses((status=200,description="Decision recorded",body=OkResp),(status=404,description="Not available",body=crate::api::ApiErrorBody),(status=409,description="Review changed",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_link_decide(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, link)): Path<(i64, i64)>,
    Json(input): Json<AppLinkDecision>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, app, actor, settings) = access(&state, &user, id).await?;
    if !actor.owner {
        return Err(not_found());
    }
    let offer = store::offers(&mut tx, id)
        .await?
        .into_iter()
        .find(|o| o.id == link)
        .ok_or_else(not_found)?;
    let change = match input.decision.as_str() {
        "approve" => {
            let mut pair = store::pair(&state, &mut tx, &app, &offer, actor.now)
                .await?
                .ok_or_else(conflict)?;
            if pair.link.revision != input.revision
                || pair.link.peer_revision != input.peer_revision
                || pair.link.generation != input.generation
                || pair.link.state == "incompatible"
            {
                return Err(conflict());
            }
            review::describe(
                &mut tx,
                &app,
                &mut pair,
                actor.now,
                settings.on(crate::api::features::Feature::ServerOnboarding),
            )
            .await?;
            if pair.link.state == "unavailable" {
                return Err(conflict());
            }
            store::approve(&mut tx, &pair).await?;
            "link_approved"
        }
        "pause" | "end" => {
            let end = input.decision == "end";
            store::stop(&mut tx, &app, &offer, end).await?;
            if end { "link_ended" } else { "link_paused" }
        }
        _ => {
            return Err(ApiError::invalid(
                "Approve, pause or end the link.",
                "decision",
            ));
        }
    };
    log(&mut tx, &app, &actor, change).await?;
    tx.commit().await?;
    Ok(ok())
}

/// Owner decision about a link on another allowlisted instance.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppLinkRemote {
    /// Local id of an existing remote offer. Omit when making a new one.
    id: Option<i64>,
    /// HTTPS origin of the other instance.
    origin: String,
    /// Installation number on that instance.
    peer: i64,
    /// Agreed contract name.
    name: String,
    /// offer, describe, approve, pause or end.
    decision: String,
    /// Current local revision.
    revision: i64,
    /// Reviewed remote revision or zero for a first offer.
    peer_revision: i64,
    /// Reviewed remote offer or zero for a first offer.
    generation: i64,
}

/// Exchange signed offers, descriptions, approvals or revocations. Delivery requires a fresh permit.
///
/// An owner may approach an allowed instance with a matching contract.
/// Only signed decisions can approve the other installation and its audience.
#[utoipa::path(post, path="/api/v1/apps/{app}/links/remote", tag="Apps", request_body=AppLinkRemote,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Local decision recorded",body=OkResp),(status=404,description="Not available",body=crate::api::ApiErrorBody),(status=409,description="Review changed",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_link_remote(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(input): Json<AppLinkRemote>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, app, actor, settings) = access(&state, &user, id).await?;
    if !actor.owner {
        return Err(not_found());
    }
    let pending =
        remote::decide(&state, &mut tx, &app, &actor, &settings, user.uid, &input).await?;
    log(&mut tx, &app, &actor, "link_remote_decision").await?;
    tx.commit().await?;
    if let Some(call) = pending {
        call.send(&state).await?;
    }
    Ok(ok())
}
