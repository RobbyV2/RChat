//! Record-scoped privileges. All handlers enter through the place
//! gate and work inside the same locked transaction as the record projection.
use super::{Actor, App, bump, not_found, open_primary as open, records, rules};
use crate::api::{ApiError, Authed, OkResp, audit, ok};
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use std::collections::{HashMap, HashSet};
use utoipa::{IntoParams, ToSchema};

mod authority;
mod links;
mod revoke;
#[cfg(test)]
mod sharing_tests;
mod store;
#[cfg(test)]
mod tests;
pub(crate) mod triggers;

const MAX_GRANTS: i64 = 4096;
const MAX_DURATION: i64 = 365 * 86_400_000;
const MAX_DEPTH: i64 = 64;
const MAX_LINKS: i64 = 1000;

#[derive(Clone, Debug, Default)]
pub(super) struct Grants(HashMap<String, HashSet<String>>);

impl Grants {
    pub(super) fn allows(&self, record: Option<&str>, name: &str) -> bool {
        record
            .and_then(|id| self.0.get(id))
            .is_some_and(|names| names.contains(name))
    }
}

/// Resolve once per request after the member gate, under its server lock.
/// The calling record code supplies a fresh record binding for every row.
pub(super) async fn held(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
) -> Result<Grants, ApiError> {
    if app.dm.is_some()
        || uid <= 0
        || app.state != "on"
        || app.definition["privileges"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        return Ok(Grants::default());
    }
    store::held(conn, app, actor, uid).await
}

/// A direct member grant on one record. The username is resolved at read time.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppGrant {
    /// Installation-local grant handle to pass to revoke.
    id: i64,
    /// Record id.
    scope: String,
    /// Member written as u:username.
    who: String,
    /// Declared privilege name.
    #[serde(rename = "priv")]
    privilege: String,
    /// Expiry in Unix milliseconds, omitted for a grant with no end date.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<i64>,
    /// Only true when this grant can be passed on.
    #[serde(skip_serializing_if = "is_false")]
    can_regrant: bool,
    /// Delegation depth, omitted at depth one.
    #[serde(skip_serializing_if = "direct")]
    depth: i64,
}

fn is_false(value: &bool) -> bool {
    !value
}
fn direct(depth: &i64) -> bool {
    *depth == 1
}

/// Direct grants on a record, in ascending grant id order.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppGrantList {
    /// At most 50 grants. Pass the last id as after to read the next page.
    grants: Vec<AppGrant>,
}

/// The record and optional continuation for listing grants or share links.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AppGrantQuery {
    /// The record whose grants or share links to list.
    scope: String,
    /// Read entries after this grant or link id.
    after: Option<i64>,
}

/// One privilege for a current member on a visible record.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAppGrant {
    /// Record id.
    scope: String,
    /// Member written as u:username.
    who: String,
    /// Declared privilege name.
    #[serde(rename = "priv")]
    privilege: String,
    /// Optional future expiry in Unix milliseconds, at most 365 days ahead.
    expires: Option<i64>,
    /// Permit passing on this exact privilege on this record. Defaults to false.
    #[serde(default)]
    can_regrant: bool,
}

/// Options for revoking a record grant.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AppRevokeQuery {
    /// Also revoke grants issued through this grant. Defaults to false.
    #[serde(default)]
    cascade: bool,
}

fn server_only(app: &App) -> Result<(), ApiError> {
    if app.dm.is_some() || app.state != "on" {
        return Err(not_found());
    }
    Ok(())
}

async fn changed(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    id: i64,
    change: &str,
) -> Result<(), ApiError> {
    bump(conn, app.id).await?;
    // Keep record ids, privilege names and recipients out of server-wide logs.
    let handle = match change {
        "share_link" | "end_share_link" => "app_link_id",
        _ => "app_grant_id",
    };
    let entry = audit::Entry::new(
        &app.server,
        &audit::Actor::recorded(&actor.name, false),
        audit::Action::ServerUpdate,
    )
    .details(
        audit::Details::new()
            .set("app_id", app.id)
            .set("app_change", change)
            .set(handle, id),
    );
    audit::record(conn, entry).await?;
    Ok(())
}

/// List direct grants on a visible record.
///
/// Managers see active grants. Members see their own and those they can pass on.
#[utoipa::path(get,path="/api/v1/apps/{app}/grants",tag="Servers",
    params(("app"=i64,Path,description="Installation number"),AppGrantQuery),
    responses((status=200,description="Visible record grants",body=AppGrantList),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_grants(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<AppGrantQuery>,
) -> Result<Json<AppGrantList>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let after = query.after.unwrap_or(0);
    let grants = store::list(&mut tx, &app, &actor, user.uid, &query.scope, after).await?;
    tx.commit().await?;
    Ok(Json(AppGrantList { grants }))
}

/// Grant one privilege on a visible record.
///
/// Requires Manage Apps or the exact privilege with permission to pass it on.
#[utoipa::path(post,path="/api/v1/apps/{app}/grants",tag="Servers",request_body=NewAppGrant,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Issued record grant",body=AppGrant),(status=404,description="Not found",body=crate::api::ApiErrorBody),(status=409,description="Already granted",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_grant(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(request): Json<NewAppGrant>,
) -> Result<Json<AppGrant>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let grant = store::issue(&mut tx, &app, &actor, user.uid, request).await?;
    changed(&mut tx, &app, &actor, grant.id, "grant").await?;
    tx.commit().await?;
    Ok(Json(grant))
}

/// Revoke a direct grant.
///
/// A member may relinquish a grant, withdraw one they issued, or revoke one
/// below their own authority. Only managers can revoke at any depth.
#[utoipa::path(delete,path="/api/v1/apps/{app}/grants/{id}",tag="Servers",
    params(("app"=i64,Path,description="Installation number"),("id"=i64,Path,description="Grant id"),AppRevokeQuery),
    responses((status=200,description="Grant revoked",body=OkResp),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_revoke(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app_id, id)): Path<(i64, i64)>,
    Query(query): Query<AppRevokeQuery>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, app_id).await?;
    revoke::grant(&mut tx, &app, &actor, user.uid, id, query.cascade).await?;
    changed(&mut tx, &app, &actor, id, "revoke").await?;
    tx.commit().await?;
    Ok(ok())
}

/// Create a link for one privilege on a visible record.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAppShareLink {
    /// Record to share.
    scope: String,
    /// Declared privilege available to the maker.
    #[serde(rename = "priv")]
    privilege: String,
    /// Unix milliseconds. Inherits the maker's grant expiry if omitted.
    expires: Option<i64>,
    /// Optional successful claim limit, from 1 through 4096.
    max_uses: Option<i64>,
}

/// Safe-to-list link metadata. The code is returned only at creation.
#[derive(Serialize, ToSchema)]
pub struct AppShareLink {
    /// Link number, used to end the link.
    id: i64,
    /// Record id.
    scope: String,
    /// Granted privilege.
    #[serde(rename = "priv")]
    privilege: String,
    /// Maker's username.
    maker: String,
    /// Unix milliseconds, omitted when there is no expiry.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<i64>,
    /// Optional limit on successful claims.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_uses: Option<i64>,
    /// Number of successful claims.
    uses: i64,
}

/// A new share link with the invitation code shown once to its maker.
#[derive(Serialize, ToSchema)]
pub struct CreatedAppShareLink {
    /// The same public metadata returned when listing this link.
    #[serde(flatten)]
    link: AppShareLink,
    /// Private invitation code. It cannot be retrieved again.
    code: String,
}

/// A page of active share links on one visible record, without invitation codes.
#[derive(Serialize, ToSchema)]
pub struct AppShareLinks {
    /// Up to 50 links. Pass the last link id as after for the next page.
    links: Vec<AppShareLink>,
}

/// A member's request to use an invitation to one record.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimAppShareLink {
    /// Invitation code supplied by the maker.
    code: String,
}

/// Make a revocable share link.
///
/// A claim gives only this privilege on this record to an existing server member.
#[utoipa::path(post,path="/api/v1/apps/{app}/share-links",tag="Servers",request_body=NewAppShareLink,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="New share link and private code",body=CreatedAppShareLink),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_share_link(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(request): Json<NewAppShareLink>,
) -> Result<Json<CreatedAppShareLink>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let result = links::create(&mut tx, &app, &actor, user.uid, request).await?;
    changed(&mut tx, &app, &actor, result.link.id, "share_link").await?;
    tx.commit().await?;
    Ok(Json(result))
}

/// List active share links on a visible record.
///
/// Includes only links the member made or has authority to make. Never returns codes.
#[utoipa::path(get,path="/api/v1/apps/{app}/share-links",tag="Servers",
    params(("app"=i64,Path,description="Installation number"),AppGrantQuery),
    responses((status=200,description="Share links",body=AppShareLinks),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_share_links(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<AppGrantQuery>,
) -> Result<Json<AppShareLinks>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let links = links::list(
        &mut tx,
        &app,
        &actor,
        user.uid,
        &query.scope,
        query.after.unwrap_or(0),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(AppShareLinks { links }))
}

/// End a share link.
///
/// Grants already claimed remain until revoked or expired.
#[utoipa::path(delete,path="/api/v1/apps/{app}/share-links/{id}",tag="Servers",
    params(("app"=i64,Path,description="Installation number"),("id"=i64,Path,description="Link id")),
    responses((status=200,description="Link ended",body=OkResp),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_end_share_link(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app_id, id)): Path<(i64, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, app_id).await?;
    links::end(&mut tx, &app, &actor, user.uid, id).await?;
    changed(&mut tx, &app, &actor, id, "end_share_link").await?;
    tx.commit().await?;
    Ok(ok())
}

/// Claim a share link.
///
/// Checks both members and the maker's current authority. A claim cannot be passed on.
#[utoipa::path(post,path="/api/v1/apps/{app}/share-links:claim",tag="Servers",request_body=ClaimAppShareLink,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Claimed grant",body=AppGrant),(status=404,description="Not found",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_claim_share_link(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(request): Json<ClaimAppShareLink>,
) -> Result<Json<AppGrant>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let Some(grant) = links::claim(&mut tx, &app, &actor, user.uid, &request.code).await? else {
        // Only the stale invitation was removed. Keep it retired even though
        // the caller receives the same answer as for an unknown link.
        tx.commit().await?;
        return Err(not_found());
    };
    changed(&mut tx, &app, &actor, grant.id, "claim_share_link").await?;
    tx.commit().await?;
    Ok(Json(grant))
}
