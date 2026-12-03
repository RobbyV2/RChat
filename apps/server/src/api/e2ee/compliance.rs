//! The compliance archive's export, served by the copy that runs the compliance service.

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use futures_util::stream;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::access::not_found;
use crate::api::admin::SiteAdmin;
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::e2ee::compliance::archive::EXPORT_DAYS_MAX;
use crate::state::AppState;

/// The days an export covers.
#[derive(Deserialize, IntoParams)]
pub struct ExportQuery {
    /// The first day, `YYYY-MM-DD` (UTC).
    pub from: String,
    /// The last day, included, `YYYY-MM-DD` (UTC).
    pub to: String,
}

const BAD_RANGE: &str = "Pick a range of at most 366 days";

fn day(text: &str, field: &str) -> Result<NaiveDate, ApiError> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .map_err(|_| ApiError::invalid("Days are YYYY-MM-DD", field))
}

/// Export the compliance archive
///
/// The archived lines of the days from `from` to `to` (UTC, both included, at most 366 days)
/// as one JSON-lines download, oldest day first. Each line is one message, edit, reaction, vote
/// or poll close the compliance member read: `{at, server?, channel?, dm?, message_id, author,
/// device, kind, inner}`. Only the copy that runs the compliance service (role `compliance`
/// with `E2EE_COMPLIANCE_KEY_FILE` and `E2EE_COMPLIANCE_DIR`) serves it; other copies answer 404.
/// Each export is noted in the instance audit log. Site administrators only. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/admin/e2ee/compliance/export", tag = "Admin", operation_id = "admin_e2ee_compliance_export", params(ExportQuery), responses((status = 200, description = "The lines, as `application/x-ndjson`", content_type = "application/x-ndjson", body = String), (status = 400, description = "`Days are YYYY-MM-DD` or `Pick a range of at most 366 days`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or this copy runs no compliance service", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn export(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let archive = state.compliance.clone().ok_or_else(not_found)?;
    let (from, to) = (day(&q.from, "from")?, day(&q.to, "to")?);
    let span = (to - from).num_days();
    if !(0..EXPORT_DAYS_MAX).contains(&span) {
        return Err(ApiError::invalid(BAD_RANGE, "to"));
    }
    crate::api::instance_audit::record(
        &state.db,
        &admin.user().username,
        "e2ee_compliance_export",
        None,
        serde_json::json!({"from": from.to_string(), "to": to.to_string()}),
    )
    .await?;
    let files = archive.days(from, to);
    let body = stream::unfold(files.into_iter(), |mut files| async move {
        let path = files.next()?;
        Some((tokio::fs::read(path).await, files))
    });
    let mut res = (StatusCode::OK, Body::from_stream(body)).into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!(
        "attachment; filename=\"compliance-{from}-{to}.jsonl\""
    )) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(res)
}
