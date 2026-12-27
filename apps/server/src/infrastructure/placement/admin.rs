//! Placement keys, copy addresses and pool details stay in the hidden admin API.
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};

use super::copies::PlacementCopy;
use super::groups::{self, PlacementEntry, PlacementGroup, PlacementRealtime};
use super::{DEFAULT, GROUPS_MAX, OWN_STREAMS_MAX};
use crate::api::access::{self, Proof, not_found};
use crate::api::admin::SiteAdmin;
use crate::api::admin_users::protections::check_admin;
use crate::api::reauth::{AuthedSession, Session};
use crate::api::{ApiError, ApiErrorBody, OkResp, allowed, decode_cursor, encode_cursor, ok};
use crate::state::AppState;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/admin/placement/groups",
            get(placement_groups).post(create_placement_group),
        )
        .route(
            "/admin/placement/groups/{key}",
            get(placement_group)
                .patch(patch_placement_group)
                .delete(delete_placement_group),
        )
        .route(
            "/admin/placement/groups/{key}/servers",
            get(placement_servers),
        )
        .route("/admin/placement/servers/{name}", put(place_server))
        .route("/admin/copies", get(list_copies))
        .route("/admin/copies/{id}", get(get_copy))
}

/// Authorize before parsing a body or query, so even a malformed request from
/// a non-administrator learns nothing about hidden routes.
pub(crate) struct Operator {
    pub(super) admin: SiteAdmin,
    pub(super) session: Session,
}

impl FromRequestParts<AppState> for Operator {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let AuthedSession(session) = AuthedSession::from_request_parts(parts, state).await?;
        let admin = SiteAdmin::of(session.user.clone())?;
        check_admin(&mut *state.db.acquire().await?, &session).await?;
        Ok(Self { admin, session })
    }
}

/// Configured groups and the site's group limits.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlacementGroups {
    /// Configured groups. Unassigned servers use the implicit default.
    groups: Vec<PlacementEntry>,
    /// Named file stores available on every running copy.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    stores: Vec<String>,
    /// Configured labels for new app allocations.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    app_labels: Vec<String>,
    /// Maximum number of named groups.
    group_limit: usize,
    /// Maximum number of separate realtime streams.
    own_limit: usize,
}

/// Optional changes to one group's routing policy.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlacementEdit {
    /// Updated display name for administrators.
    name: Option<String>,
    /// Requested realtime mode.
    realtime: Option<PlacementRealtime>,
    /// Replacement list of required tags.
    require: Option<Vec<String>>,
    /// Replacement list of preferred tags.
    prefer: Option<Vec<String>>,
    /// Optional named store for new files.
    #[serde(default, deserialize_with = "destination")]
    #[schema(value_type=Option<String>)]
    store: Option<Option<String>>,
    /// Optional database label for new apps.
    #[serde(default, deserialize_with = "destination")]
    #[schema(value_type=Option<String>)]
    apps_db: Option<Option<String>>,
    /// Replacement administrative note.
    note: Option<String>,
}

// A missing PATCH field keeps the old assignment. An explicit null restores
// the site default, even when other group fields are omitted.
fn destination<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(d).map(Some)
}

impl PlacementEdit {
    fn apply(self, mut group: PlacementGroup) -> PlacementGroup {
        if let Some(name) = self.name {
            group.name = name
        }
        if let Some(mode) = self.realtime {
            group.realtime = mode
        }
        if let Some(require) = self.require {
            group.require = require
        }
        if let Some(prefer) = self.prefer {
            group.prefer = prefer
        }
        if let Some(note) = self.note {
            group.note = note
        }
        if let Some(store) = self.store {
            group.store = store;
        }
        if let Some(label) = self.apps_db {
            group.apps_db = label;
        }
        group
    }
}

/// Destination for a single server.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlacementMove {
    /// Group key, or an explicit null to restore default placement.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required = true)]
    pub(super) group: Option<String>,
}

#[derive(Deserialize, IntoParams, Default)]
#[into_params(parameter_in = Query)]
pub(crate) struct PlacementCursor {
    /// Opaque cursor from the preceding page.
    pub(super) cursor: Option<String>,
}

impl PlacementCursor {
    fn after(&self) -> Result<String, ApiError> {
        match &self.cursor {
            None => Ok(String::new()),
            Some(raw) => Ok(decode_cursor(raw, 1)?.remove(0)),
        }
    }
}

/// Page of server names visible to the current administrator.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlacementServers {
    /// Visible servers in name order.
    pub(super) servers: Vec<String>,
    /// Continuation cursor, null on the last page.
    pub(super) cursor: Option<String>,
}

/// List placement groups
///
/// Site administrators can see which roles currently have a matching pool.
#[utoipa::path(get, path="/api/v1/admin/placement/groups", tag="Admin", security(("bearer"=[])),
    responses((status=200,description="Groups and placement limits",body=PlacementGroups),(status=404,description="Not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn placement_groups(
    State(state): State<AppState>,
    _operator: Operator,
) -> Result<Json<PlacementGroups>, ApiError> {
    let mut groups = groups::read_groups(&mut *state.db.acquire().await?).await?;
    for entry in &mut groups {
        groups::describe(&state, entry);
    }
    let (stores, app_labels) = state.hub.placement().shared_destinations();
    Ok(Json(PlacementGroups {
        groups,
        stores,
        app_labels,
        group_limit: GROUPS_MAX,
        own_limit: OWN_STREAMS_MAX,
    }))
}

/// Read one placement group
///
/// Includes the current server count and eligible workers for each role.
#[utoipa::path(get, path="/api/v1/admin/placement/groups/{key}", tag="Admin", security(("bearer"=[])),
    params(("key"=String,Path,description="Group key")),
    responses((status=200,description="Requested group",body=PlacementEntry),(status=404,description="Unknown group or not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn placement_group(
    State(state): State<AppState>,
    _operator: Operator,
    Path(key): Path<String>,
) -> Result<Json<PlacementEntry>, ApiError> {
    let mut entry = groups::read_groups(&mut *state.db.acquire().await?)
        .await?
        .into_iter()
        .find(|e| e.group.key == key)
        .ok_or_else(not_found)?;
    groups::describe(&state, &mut entry);
    Ok(Json(entry))
}

/// Add a placement group
///
/// Choose a stable key and required or preferred worker tags. Group keys can be visible to members.
#[utoipa::path(post, path="/api/v1/admin/placement/groups", tag="Admin", security(("bearer"=[])), request_body=PlacementGroup,
    responses((status=200,description="Created group",body=PlacementEntry),(status=400,description="Invalid group or limit reached",body=ApiErrorBody),(status=404,description="Not a site administrator",body=ApiErrorBody),(status=409,description="Group key already in use",body=ApiErrorBody)))]
pub(crate) async fn create_placement_group(
    State(state): State<AppState>,
    operator: Operator,
    Json(group): Json<PlacementGroup>,
) -> Result<Json<PlacementEntry>, ApiError> {
    let admin = &operator.admin;
    let mut tx = groups::begin(&state.db, &operator.session).await?;
    let existing = groups::read_groups(&mut tx).await?;
    let mut entry = groups::save(&state, &mut tx, group, &existing, true).await?;
    groups::commit(&state, tx, admin, groups::Mutation::Create(&entry.group)).await?;
    groups::describe(&state, &mut entry);
    Ok(Json(entry))
}

/// Edit a placement group
///
/// Change placement rules without moving existing files or changing server membership.
#[utoipa::path(patch, path="/api/v1/admin/placement/groups/{key}", tag="Admin", security(("bearer"=[])), request_body=PlacementEdit,
    params(("key"=String,Path,description="Group key")),
    responses((status=200,description="Updated group",body=PlacementEntry),(status=400,description="Invalid setting, limit reached or group managed by the config file",body=ApiErrorBody),(status=404,description="Unknown group or not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn patch_placement_group(
    State(state): State<AppState>,
    operator: Operator,
    Path(key): Path<String>,
    Json(edit): Json<PlacementEdit>,
) -> Result<Json<PlacementEntry>, ApiError> {
    let admin = &operator.admin;
    let mut tx = groups::begin(&state.db, &operator.session).await?;
    super::live::check_group(&mut tx, &key).await?;
    let existing = groups::read_groups(&mut tx).await?;
    let old = existing
        .iter()
        .find(|e| e.group.key == key)
        .ok_or_else(not_found)?;
    let group = edit.apply(old.group.clone());
    let mut entry = groups::save(&state, &mut tx, group, &existing, false).await?;
    groups::commit(
        &state,
        tx,
        admin,
        groups::Mutation::Update(&old.group, &entry.group),
    )
    .await?;
    groups::describe(&state, &mut entry);
    Ok(Json(entry))
}

/// Delete a placement group
///
/// All servers in this group resume default placement in the same transaction.
#[utoipa::path(delete, path="/api/v1/admin/placement/groups/{key}", tag="Admin", security(("bearer"=[])),
    params(("key"=String,Path,description="Group key")),
    responses((status=200,description="Removed",body=OkResp),(status=400,description="Group managed by the config file",body=ApiErrorBody),(status=404,description="Unknown group or not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn delete_placement_group(
    State(state): State<AppState>,
    operator: Operator,
    Path(key): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = &operator.admin;
    let mut tx = groups::begin(&state.db, &operator.session).await?;
    super::live::check_group(&mut tx, &key).await?;
    let mode: String =
        sqlx::query_scalar("DELETE FROM placement_groups WHERE key=$1 RETURNING realtime")
            .bind(&key)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(not_found)?;
    groups::commit(
        &state,
        tx,
        admin,
        groups::Mutation::Delete {
            key: &key,
            own: mode == "own",
        },
    )
    .await?;
    Ok(ok())
}

/// Move a server
///
/// Place a server visible to the administrator in a named group or return it to default placement.
#[utoipa::path(put, path="/api/v1/admin/placement/servers/{name}", tag="Admin", security(("bearer"=[])), request_body=PlacementMove,
    params(("name"=String,Path,description="Server name")),
    responses((status=200,description="Placement saved",body=OkResp),(status=400,description="Source or destination membership managed by the config file",body=ApiErrorBody),(status=404,description="Server or group unavailable",body=ApiErrorBody)))]
pub(crate) async fn place_server(
    State(state): State<AppState>,
    operator: Operator,
    Path(name): Path<String>,
    Json(input): Json<PlacementMove>,
) -> Result<Json<OkResp>, ApiError> {
    groups::move_server(&state, &operator, &name, input.group).await?;
    Ok(ok())
}

/// List a group's servers
///
/// Returns up to 50 server names visible to this site administrator.
#[utoipa::path(get, path="/api/v1/admin/placement/groups/{key}/servers", tag="Admin", security(("bearer"=[])),
    params(("key"=String,Path,description="Group key or default"),PlacementCursor),
    responses((status=200,description="Server page",body=PlacementServers),(status=400,description="Invalid cursor",body=ApiErrorBody),(status=404,description="Unknown group or not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn placement_servers(
    State(state): State<AppState>,
    operator: Operator,
    Path(key): Path<String>,
    Query(query): Query<PlacementCursor>,
) -> Result<Json<PlacementServers>, ApiError> {
    let admin = &operator.admin;
    let mut after = query.after()?;
    if key != DEFAULT {
        sqlx::query("SELECT key FROM placement_groups WHERE key=$1")
            .bind(&key)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(not_found)?;
    }
    let mut servers = Vec::new();
    // The cursor is reversible. Never use a hidden server's name for it.
    while servers.len() < 51 {
        let rows: Vec<String> = if key == DEFAULT {
            sqlx::query_scalar("SELECT s.name FROM servers s WHERE s.name>$1 AND NOT EXISTS(SELECT 1 FROM placement_servers p WHERE p.server=s.name) ORDER BY s.name LIMIT 51")
                .bind(&after).fetch_all(&state.db).await?
        } else {
            sqlx::query_scalar("SELECT server FROM placement_servers WHERE group_key=$1 AND server>$2 ORDER BY server LIMIT 51")
                .bind(&key).bind(&after).fetch_all(&state.db).await?
        };
        let more = rows.len() == 51;
        for name in rows {
            after.clone_from(&name);
            if let Some(server) = allowed(
                access::resolve_server(&state.db, &name, Some(admin.user()), &Proof::none()).await,
            )? && allowed(server.entered())?.is_some()
            {
                servers.push(name);
                if servers.len() == 51 {
                    break;
                }
            }
        }
        if !more {
            break;
        }
    }
    let cursor = (servers.len() > 50).then(|| encode_cursor(&[&servers[49]]));
    servers.truncate(50);
    Ok(Json(PlacementServers { servers, cursor }))
}

/// Database demand from the copies in one cluster.
#[derive(Default, Serialize, ToSchema)]
pub(crate) struct PlacementCluster {
    /// Cluster tag, or the empty string for an untagged copy.
    cluster: String,
    /// Number of live copies.
    copies: usize,
    /// Sum of configured primary database pools.
    connections: i64,
}

/// Current copies and combined primary database pool sizes.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlacementCopies {
    /// Live copies in stable id order.
    copies: Vec<PlacementCopy>,
    /// Continuation cursor for sites with more than 500 copies.
    cursor: Option<String>,
    /// Total primary database connections configured across all known live copies.
    pool_total: i64,
    /// Usable Postgres connections after reserved slots, null on SQLite.
    pool_limit: Option<i64>,
    /// Per-cluster count and primary connection totals.
    clusters: Vec<PlacementCluster>,
}

/// List active server copies
///
/// Includes older origins without tags and compares known pool totals with the database budget.
#[utoipa::path(get, path="/api/v1/admin/copies", tag="Admin", security(("bearer"=[])), params(PlacementCursor),
    responses((status=200,description="Live copies and database pool totals",body=PlacementCopies),(status=400,description="Invalid cursor",body=ApiErrorBody),(status=404,description="Not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn list_copies(
    State(state): State<AppState>,
    _operator: Operator,
    Query(query): Query<PlacementCursor>,
) -> Result<Json<PlacementCopies>, ApiError> {
    let runtime = state.hub.placement();
    let mut copies = runtime.list(&state.hub);
    let mut clusters = BTreeMap::new();
    let mut pool_total = 0;
    for copy in &copies {
        let cluster = copy
            .tags
            .iter()
            .find_map(|tag| tag.strip_prefix("cluster="))
            .unwrap_or_default();
        let row = clusters.entry(cluster).or_insert_with(|| PlacementCluster {
            cluster: cluster.into(),
            ..Default::default()
        });
        row.connections += i64::from(copy.pool);
        row.copies += 1;
        pool_total += i64::from(copy.pool);
    }
    let clusters = clusters.into_values().collect();
    let large = copies.len() > 500 || query.cursor.is_some();
    let after = query.after()?;
    copies.retain(|c| c.id > after);
    let cursor = (large && copies.len() > 50).then(|| encode_cursor(&[&copies[49].id]));
    if large {
        copies.truncate(50);
    }
    let pool_limit = runtime.view.read().unwrap().pool_limit;
    Ok(Json(PlacementCopies {
        copies,
        cursor,
        pool_total,
        pool_limit,
        clusters,
    }))
}

/// Inspect a server copy
///
/// Shows the latest details announced by a live process, including its roles and streams.
#[utoipa::path(get, path="/api/v1/admin/copies/{id}", tag="Admin", security(("bearer"=[])),
    params(("id"=String,Path,description="Copy id from the live list")),
    responses((status=200,description="Current copy details",body=PlacementCopy),(status=404,description="Unknown copy or not a site administrator",body=ApiErrorBody)))]
pub(crate) async fn get_copy(
    State(state): State<AppState>,
    _operator: Operator,
    Path(id): Path<String>,
) -> Result<Json<PlacementCopy>, ApiError> {
    state
        .hub
        .placement()
        .list(&state.hub)
        .into_iter()
        .find(|c| c.id == id)
        .map(Json)
        .ok_or_else(not_found)
}

#[cfg(test)]
mod destination_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn omitted_destinations_survive_and_null_restores_the_default() {
        let pinned: PlacementGroup = serde_json::from_value(
            json!({"key":"town","name":"Town","store":"archive","apps_db":"west"}),
        )
        .unwrap();
        let edit: PlacementEdit = serde_json::from_value(json!({"name":"New name"})).unwrap();
        let kept = edit.apply(pinned);
        assert_eq!(kept.store.as_deref(), Some("archive"));
        assert_eq!(kept.apps_db.as_deref(), Some("west"));
        let clear: PlacementEdit =
            serde_json::from_value(json!({"store":null,"apps_db":null})).unwrap();
        let default = clear.apply(kept);
        assert!(default.store.is_none());
        assert!(default.apps_db.is_none());
    }
}
