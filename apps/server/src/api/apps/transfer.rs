//! Data exchange for an installed app. Neither direction confers any rights
//! beyond the caller's ordinary record reads and creates.

use super::{Actor, App, bump, open, records, rules, screen};
use crate::api::{ApiError, Authed, Settings, SettingsExt as _};
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::AnyConnection;
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};

mod remap;
#[cfg(test)]
mod tests;

/// One page of a collection's data export.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AppExportQuery {
    /// Name of the collection to export.
    pub collection: String,
    /// Continuation from the previous page, valid for one hour.
    pub cursor: Option<String>,
    /// From 1 to 200 records per page. Defaults to 100.
    pub limit: Option<i64>,
}

/// Data visible to this member under one installed definition.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppExportPage {
    /// The format 1 definition describing the exported fields.
    #[schema(value_type = Object)]
    pub definition: Value,
    /// Installation revision. This does not count record changes.
    pub revision: i64,
    /// Masked records, newest first. Author is empty, times are zero and
    /// version is one. Only id, collection and values carry exported data.
    pub records: Vec<records::AppRecord>,
    /// Opaque continuation bound to this caller, installation, revision and collection.
    #[schema(required)]
    pub cursor: Option<String>,
    /// Continue even if this page has no visible rows.
    pub more: bool,
}

/// One create in a data import. Ownership and times come from the destination.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppImportRow {
    /// Name of the destination collection.
    pub collection: String,
    /// Typed fields to create, subject to the caller's ordinary write permissions.
    #[schema(value_type = Object)]
    pub values: Value,
    /// Optional unique client id. Use the exported id to remap references between rows.
    pub cid: Option<String>,
}

/// One atomic data import into an existing installation.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppImport {
    /// Current revision of the destination installation.
    pub revision: i64,
    /// Between 1 and 500 rows. References may point to later rows by client id.
    pub rows: Vec<AppImportRow>,
    /// Run all write checks and roll back the batch. Defaults to false.
    #[serde(default)]
    pub dry_run: bool,
}

/// Outcome of an import or its preview.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppImportResult {
    /// Rows created, or rows that passed all checks during a dry run.
    pub imported: usize,
    /// Whether the changes were rolled back after validation.
    pub dry_run: bool,
    /// Submitted client ids mapped to saved ids. Empty for a dry run.
    pub ids: BTreeMap<String, String>,
}

async fn export_page(
    conn: &mut AnyConnection,
    app: App,
    actor: &Actor,
    query: AppExportQuery,
) -> Result<AppExportPage, ApiError> {
    rules::validate(&app.definition)?;
    // The record query verifies the sealed position and applies the same
    // scan, byte and page bounds as the interactive list.
    let mut page = records::query(
        conn,
        &app,
        actor,
        records::Query {
            collection: query.collection,
            cursor: query.cursor,
            limit: Some(query.limit.unwrap_or(100)),
            q: None,
        },
    )
    .await?;
    for record in &mut page.records {
        record.author.clear();
        record.created_at = 0;
        record.updated_at = 0;
        record.version = 1;
    }
    Ok(AppExportPage {
        definition: app.definition,
        revision: app.revision,
        records: page.records,
        cursor: page.cursor,
        more: page.more,
    })
}

/// Export the caller's visible data from one collection.
///
/// Each page uses current read permissions and field masks, including for managers.
#[utoipa::path(get, path = "/api/v1/apps/{app}/export", operation_id = "app_export", tag = "Servers",
    params(("app" = i64, Path, description = "Installation number"), AppExportQuery),
    responses((status = 200, description = "Visible collection data", body = AppExportPage),
        (status = 400, description = "Invalid limit or cursor", body = crate::api::ApiErrorBody),
        (status = 404, description = "App or collection unavailable", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn app_export(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<AppExportQuery>,
) -> Result<Json<AppExportPage>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let page = export_page(&mut tx, app, &actor, query).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn import_rows(
    mut tx: super::placement::DataTransaction<'_>,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    req: AppImport,
) -> Result<AppImportResult, ApiError> {
    app.match_revision(req.revision)?;
    let imported = req.rows.len();
    if !(1..=500).contains(&imported) {
        return Err(ApiError::invalid("Import 1 to 500 rows at once.", "rows"));
    }
    rules::validate(&app.definition)?;
    for row in &req.rows {
        screen(settings, &row.values)?;
    }
    let writes = remap::writes(&app.definition, req.rows)?;
    let written = records::write(&mut tx, app, actor, records::WriteRequest { writes }).await?;
    let ids = if req.dry_run {
        tx.rollback().await?;
        BTreeMap::new()
    } else {
        if !tx.external() {
            bump(&mut tx, app.id).await?;
        }
        tx.commit().await?;
        written.ids
    };
    Ok(AppImportResult {
        imported,
        dry_run: req.dry_run,
        ids,
    })
}

/// Import collection data as the signed-in member.
///
/// Every row goes through the normal create rules. A failed row rolls back the
/// whole batch. A dry run checks the same references, quotas and unique keys.
#[utoipa::path(post, path = "/api/v1/apps/{app}/import", operation_id = "app_import", tag = "Servers",
    params(("app" = i64, Path, description = "Installation number")),
    request_body = AppImport,
    responses((status = 200, description = "Saved or validated batch", body = AppImportResult),
        (status = 400, description = "Invalid rows or references", body = crate::api::ApiErrorBody),
        (status = 403, description = "Refused by a rule", body = crate::api::ApiErrorBody),
        (status = 404, description = "App or collection unavailable", body = crate::api::ApiErrorBody),
        (status = 409, description = "Stale revision or duplicate record", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn app_import(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<AppImport>,
) -> Result<Json<AppImportResult>, ApiError> {
    // Load settings before acquiring the writer, including on single-connection sites.
    let settings = Settings::cached(&state.db).await;
    let (tx, app, actor) = open(&state, &user, id).await?;
    import_rows(tx, &app, &actor, &settings, req)
        .await
        .map(Json)
}
