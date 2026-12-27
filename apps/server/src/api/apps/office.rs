//! Document fields and version history use record visibility and write rules.
//! A sheet is one visible field. No other records enter a calculation.
use super::{Actor, App, bump, open, placement::DataTx as Tx, records, screen};
use crate::api::{
    ApiError, ApiErrorBody, Authed, ProfanityTarget, Settings, SettingsExt, access::not_found,
    access_profiles, media,
};
use crate::{db::User, state::AppState};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::AnyConnection;
use utoipa::{IntoParams, ToSchema};

mod content;
mod edit;
mod history;
mod merge;
mod plain;
mod structured;
#[cfg(test)]
mod tests;
mod worker;

use edit::{Change, document};
use worker::Job;
pub(crate) use worker::worker_entry;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Sheet,
    Slides,
    Scene,
}

struct Field {
    app: i64,
    revision: i64,
    rec: String,
    key: String,
    version: i64,
    created_at: i64,
    updated_at: i64,
    value: Value,
    show_author: bool,
    kind: Kind,
    max_state: usize,
}

/// A document projected into a visible record field.
#[derive(Serialize, ToSchema)]
pub struct AppDocState {
    /// The current record version, required on writes.
    version: i64,
    /// Text, a workbook with tabs, a slide deck or a scene.
    value: Value,
    /// Opaque base for concurrent edits. Keep it with this version and
    /// the draft for this account. If null, use a strict version check.
    #[schema(required)]
    base: Option<String>,
    /// SHA-256 of the full compacted state, in hexadecimal.
    state: String,
    /// Yjs v1 state vector in unpadded base64url.
    vector: String,
    /// Yjs v1 update in unpadded base64url. Structured fields use JSON text in body.
    update: String,
    /// Discard the local Yjs state before applying a full replacement.
    reset: bool,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct DocSince {
    /// An earlier unpadded base64url state vector. Omit to read the full state.
    since: Option<String>,
}

/// Edit exactly one visible field. Send either value or update.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppDocEdit {
    /// The record version originally read. Without base it must still be current.
    version: i64,
    /// Complete document value in the field's declared format.
    value: Option<Value>,
    /// The unmodified base returned with that version. Send only with value.
    base: Option<String>,
    /// A plain text Yjs v1 update for body, unpadded base64url, at most 1 MiB decoded.
    update: Option<String>,
}

impl AppDocEdit {
    fn change(self) -> Result<(i64, Change), ApiError> {
        let change = match (self.value, self.update, self.base) {
            (Some(draft), None, Some(base)) => Change::Merge { base, draft },
            (_, _, Some(_)) => {
                return Err(ApiError::invalid(
                    "Send base with value and without update.",
                    "base",
                ));
            }
            (Some(value), None, None) => Change::Replace(value),
            (None, Some(update), None) => Change::Text(update),
            _ => return Err(ApiError::invalid("Send either value or update.", "value")),
        };
        Ok((self.version, change))
    }
}

// The caller owns the installation lock, data connection and commit. All
// visibility and write checks use actor. Only draft authentication uses
// binding, which can be scoped to a remote session without a local account.
pub(super) struct Viewer<'a> {
    pub(super) app: &'a App,
    pub(super) actor: &'a Actor,
    pub(super) binding: (&'a Actor, i64),
}

impl Viewer<'_> {
    async fn field(
        &self,
        conn: &mut AnyConnection,
        rec: &str,
        key: &str,
    ) -> Result<Field, ApiError> {
        let row = records::read(conn, self.app, self.actor, rec).await?;
        Field::visible(self.app, row, key)
    }

    pub(super) async fn state(
        &self,
        conn: &mut AnyConnection,
        rec: &str,
        key: &str,
        since: Option<&str>,
    ) -> Result<AppDocState, ApiError> {
        let field = self.field(conn, rec, key).await?;
        let live = field.live(conn).await?;
        let reset = since.is_some() && !live.synchronized;
        let (proof, uid) = self.binding;
        field.response(proof, uid, &live.state, since, reset)
    }

    pub(super) async fn edit(
        &self,
        conn: &mut AnyConnection,
        settings: &Settings,
        rec: &str,
        key: &str,
        req: AppDocEdit,
    ) -> Result<(AppDocState, Option<String>), ApiError> {
        let (version, change) = req.change()?;
        let field = self.field(conn, rec, key).await?;
        edit::apply_in(conn, self, settings, field, version, change).await
    }
}

/// A saved version, independent of the live record's version.
#[derive(Serialize, ToSchema)]
pub struct AppDocVersion {
    /// Stable number of this saved version.
    n: i64,
    /// Empty for an unnamed checkpoint.
    name: String,
    /// Username of the saver, empty when the author is masked.
    author: String,
    /// Save time in Unix milliseconds.
    created_at: i64,
}

/// Save the current document without replacing its contents.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppDocSave {
    /// The current record version.
    version: i64,
    /// Optional name up to 80 characters. Named versions are kept during compaction.
    name: Option<String>,
}

/// A saved document's contents.
#[derive(Serialize, ToSchema)]
pub struct AppDocSnapshot {
    /// Stable number of this saved version.
    n: i64,
    /// Document value at the time it was saved.
    value: Value,
}

/// Restore a saved version as a new edit.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppDocRestore {
    /// The current record version.
    version: i64,
}

/// Read a document and its synchronization state.
///
/// An earlier vector limits the returned update. The value is always complete.
#[utoipa::path(get, path="/api/v1/apps/{app}/docs/{rec}/{field}", tag="Apps", operation_id="doc_state",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field"), DocSince),
    responses((status=200, description="Current document", body=AppDocState),
        (status=400, description="Invalid state vector", body=ApiErrorBody),
        (status=404, description="No visible document", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_state(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec, key)): Path<(i64, String, String)>,
    Query(query): Query<DocSince>,
) -> Result<Json<AppDocState>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let viewer = Viewer {
        app: &app,
        actor: &actor,
        binding: (&actor, user.uid),
    };
    let result = viewer
        .state(&mut tx, &rec, &key, query.since.as_deref())
        .await?;
    tx.commit().await?;
    Ok(Json(result))
}

/// Edit a document.
///
/// Send the complete value with the base and version from the same read to
/// merge disjoint edits to text, cells, slides or shapes. Use the full returned
/// value after a save. On conflict keep the draft and reload for review.
/// Without a base the version must be current. Every write checks field rules.
#[utoipa::path(post, path="/api/v1/apps/{app}/docs/{rec}/{field}", tag="Apps", operation_id="doc_edit",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field")), request_body=AppDocEdit,
    responses((status=200, description="Updated document", body=AppDocState),
        (status=400, description="Invalid edit", body=ApiErrorBody),
        (status=403, description="Field update refused", body=ApiErrorBody),
        (status=409, description="Stale version, invalid base or overlapping edits", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_edit(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(path): Path<(i64, String, String)>,
    Json(req): Json<AppDocEdit>,
) -> Result<Json<AppDocState>, ApiError> {
    let (version, change) = req.change()?;
    edit::apply(&state, &user, path, version, change)
        .await
        .map(Json)
}

/// List saved document versions.
///
/// The newest version comes first. Reading history requires current field visibility.
#[utoipa::path(get, path="/api/v1/apps/{app}/docs/{rec}/{field}/versions", tag="Apps", operation_id="doc_versions",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field")),
    responses((status=200, description="Saved versions", body=Vec<AppDocVersion>),
        (status=404, description="No visible document", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_versions(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec, key)): Path<(i64, String, String)>,
) -> Result<Json<Vec<AppDocVersion>>, ApiError> {
    let (mut tx, _, _, field) = document(&state, &user, id, &rec, &key).await?;
    let versions = field.versions(&mut tx).await?;
    tx.commit().await?;
    Ok(Json(versions))
}

/// Save a document version.
///
/// Only editors may save. Old unnamed versions are folded into their successors.
#[utoipa::path(post, path="/api/v1/apps/{app}/docs/{rec}/{field}/versions", tag="Apps", operation_id="doc_save",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field")), request_body=AppDocSave,
    responses((status=200, description="Saved version", body=AppDocVersion),
        (status=409, description="Stale record or no room for another version", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_save(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec, key)): Path<(i64, String, String)>,
    Json(req): Json<AppDocSave>,
) -> Result<Json<AppDocVersion>, ApiError> {
    let name = req.name.unwrap_or_default().trim().to_owned();
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(ApiError::invalid("Invalid version name.", "name"));
    }
    Settings::cached(&state.db)
        .await
        .check_profanity(ProfanityTarget::Messages, &name)?;
    let (mut tx, app, actor, field) = document(&state, &user, id, &rec, &key).await?;
    field.expect(req.version)?;
    field.editable(&mut tx, &app, &actor).await?;
    let live = field.live(&mut tx).await?;
    let saved = field.save(&mut tx, &actor, &live, name).await?;
    if !tx.external() {
        bump(&mut tx, id).await?;
    }
    tx.commit().await?;
    Ok(Json(saved))
}

/// Read one saved document version.
///
/// The result uses the same value format as a live read.
#[utoipa::path(get, path="/api/v1/apps/{app}/docs/{rec}/{field}/versions/{n}", tag="Apps", operation_id="doc_version",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field"), ("n"=i64, Path, description="Saved version number")),
    responses((status=200, description="Saved contents", body=AppDocSnapshot),
        (status=404, description="No visible version", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_version(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec, key, n)): Path<(i64, String, String, i64)>,
) -> Result<Json<AppDocSnapshot>, ApiError> {
    let (mut tx, _, _, field) = document(&state, &user, id, &rec, &key).await?;
    let value = field.snapshot(&mut tx, n).await?;
    tx.commit().await?;
    Ok(Json(AppDocSnapshot { n, value }))
}

/// Restore a saved document version.
///
/// The previous live document is saved in the same transaction.
#[utoipa::path(post, path="/api/v1/apps/{app}/docs/{rec}/{field}/versions/{n}", tag="Apps", operation_id="doc_restore",
    params(("app"=i64, Path, description="Installation number"), ("rec"=String, Path, description="Record id"),
        ("field"=String, Path, description="Document field"), ("n"=i64, Path, description="Saved version number")),
    request_body=AppDocRestore, responses((status=200, description="Restored document", body=AppDocState),
        (status=409, description="Stale record or no room for a checkpoint", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn doc_restore(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, rec, key, n)): Path<(i64, String, String, i64)>,
    Json(req): Json<AppDocRestore>,
) -> Result<Json<AppDocState>, ApiError> {
    edit::apply(
        &state,
        &user,
        (id, rec, key),
        req.version,
        Change::Restore(n),
    )
    .await
    .map(Json)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct SheetQuery {
    /// Workbook field name. Defaults to sheet.
    field: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct ExportQuery {
    /// Workbook field name. Defaults to sheet.
    field: Option<String>,
    /// File format. Only xlsx is available.
    format: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct ImportQuery {
    /// Workbook field name. Defaults to sheet.
    field: Option<String>,
    /// The current record version.
    version: i64,
}

/// Formatted cell values, in the same order as the stored tabs and cells.
#[derive(Serialize, ToSchema)]
pub struct AppSheetValues {
    /// Record version the calculation used.
    version: i64,
    /// One array per visible tab and one string per input cell.
    values: Vec<Vec<String>>,
}

async fn sheet(
    state: &AppState,
    user: &User,
    id: i64,
    book: &str,
    key: &str,
    edit: Option<i64>,
) -> Result<Field, ApiError> {
    let (mut tx, app, actor, field) = document(state, user, id, book, key).await?;
    if field.kind != Kind::Sheet {
        return Err(not_found());
    }
    if let Some(version) = edit {
        field.expect(version)?;
        field.editable(&mut tx, &app, &actor).await?;
    }
    tx.commit().await?;
    Ok(field)
}

// The process may take seconds. Do not hold the installation lock, and
// check the record and field again in case access changed in the meantime.
async fn calculate(
    state: &AppState,
    user: &User,
    id: i64,
    book: &str,
    field: Option<String>,
    job: Job,
) -> Result<(i64, Vec<u8>), ApiError> {
    let key = field.as_deref().unwrap_or("sheet");
    let before = sheet(state, user, id, book, key, None).await?;
    let input = serde_json::to_vec(&before.value).map_err(ApiError::internal)?;
    let result = worker::run(job, &input).await?;
    before.same_sheet(&sheet(state, user, id, book, key, None).await?)?;
    Ok((before.version, result))
}

/// Calculate the visible workbook.
///
/// Match the returned version before applying values to local cells.
#[utoipa::path(get, path="/api/v1/apps/{app}/sheets/{book}/values", tag="Apps", operation_id="sheet_values",
    params(("app"=i64, Path, description="Installation number"), ("book"=String, Path, description="Workbook record id"), SheetQuery),
    responses((status=200, description="Calculated cells", body=AppSheetValues),
        (status=409, description="The workbook changed", body=ApiErrorBody),
        (status=503, description="Calculation unavailable or timed out", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn sheet_values(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, book)): Path<(i64, String)>,
    Query(query): Query<SheetQuery>,
) -> Result<Json<AppSheetValues>, ApiError> {
    let (version, output) = calculate(&state, &user, id, &book, query.field, Job::Values).await?;
    let values = serde_json::from_slice(&output).map_err(ApiError::internal)?;
    Ok(Json(AppSheetValues { version, values }))
}

/// Export the visible workbook as XLSX.
///
/// The export contains cell inputs, formulas and their computed values.
#[utoipa::path(get, path="/api/v1/apps/{app}/sheets/{book}/export", tag="Apps", operation_id="sheet_export",
    params(("app"=i64, Path, description="Installation number"), ("book"=String, Path, description="Workbook record id"), ExportQuery),
    responses((status=200, description="XLSX file", content_type="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", body=Vec<u8>),
        (status=409, description="The workbook changed", body=ApiErrorBody),
        (status=503, description="Export unavailable or timed out", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn sheet_export(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, book)): Path<(i64, String)>,
    Query(query): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    if query
        .format
        .as_deref()
        .is_some_and(|format| format != "xlsx")
    {
        return Err(ApiError::invalid("Choose xlsx.", "format"));
    }
    let (_, output) = calculate(&state, &user, id, &book, query.field, Job::Export).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"workbook.xlsx\"",
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        output,
    )
        .into_response())
}

/// Replace one workbook field from an XLSX file.
///
/// Imports tab names, filled cells and formulas. Formatting, comments, charts,
/// macros and images are discarded. The file must fit both the upload limit
/// and 16 MiB. The converted workbook must fit the record.
#[utoipa::path(post, path="/api/v1/apps/{app}/sheets/{book}/import", tag="Apps", operation_id="sheet_import",
    params(("app"=i64, Path, description="Installation number"), ("book"=String, Path, description="Workbook record id"), ImportQuery),
    request_body(content=Vec<u8>,content_type="application/octet-stream",description="The XLSX file"),
    responses((status=200, description="Imported workbook", body=AppDocState),
        (status=400, description="Invalid workbook", body=ApiErrorBody),
        (status=403, description="Uploads or edits disabled", body=ApiErrorBody),
        (status=408, description="The upload stalled", body=ApiErrorBody),
        (status=409, description="The workbook changed", body=ApiErrorBody),
        (status=413, description="The workbook is too large", body=ApiErrorBody),
        (status=429, description="Too many uploads", body=ApiErrorBody),
        (status=503, description="Import unavailable or timed out", body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn sheet_import(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, book)): Path<(i64, String)>,
    Query(query): Query<ImportQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<AppDocState>, ApiError> {
    let key = query.field.unwrap_or_else(|| "sheet".to_owned());
    let before = sheet(&state, &user, id, &book, &key, Some(query.version)).await?;
    let charge = media::Charge::own(&user.username);
    let rules = access_profiles::content::upload(&state, charge, media::budget()).await?;
    let max = worker::INPUT.min(rules.max);
    let declared = media::declared_length(&headers);
    if declared.is_some_and(|n| n > max as u64) {
        return Err(media::too_large(max));
    }
    let slot = media::reading_slot(&state.db, &user.username)?;
    let held = media::reserve(slot, declared, max, true).await?;
    let file = media::read_raw(body, max, held, worker::too_large).await?;
    let output = worker::run(Job::Import, &file.data).await?;
    drop(file);
    // A record patch cannot exceed 1 MiB even before the per-record limit
    // is applied. Avoid materializing a larger cell tree in the server.
    if output.len() > (1 << 20) {
        return Err(worker::too_large());
    }
    let value = serde_json::from_slice(&output).map_err(ApiError::internal)?;
    edit::apply(
        &state,
        &user,
        (id, book, key),
        query.version,
        Change::Import(before, value),
    )
    .await
    .map(Json)
}
