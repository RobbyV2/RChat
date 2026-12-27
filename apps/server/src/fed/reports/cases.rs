//! The instance moderation queue is separate from local report ids. A receipt
//! acknowledges delivery only. It never reveals a case id or moderation outcome.
use axum::{
    Json,
    extract::{Path, Query},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::json;
use sqlx::{Row, any::AnyRow};
use utoipa::IntoParams;

use super::*;
use crate::api::{
    ApiError, ApiErrorBody, Authed,
    access::{ReportMode, not_found, report_scope},
    instance_audit,
    reports::{ACTION_NEEDS_RESOLVED, CANT_HANDLE, ModAction, ReportPatch, Status},
};
use evidence::FedReportItem;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/reports/{id}/receipt", get(report_receipt))
        .route("/admin/fed/reports", get(fed_reports))
        .route(
            "/admin/fed/reports/{id}",
            get(fed_report).patch(patch_fed_report),
        )
}

/// Delivery status for a report sent to the subject's home instance.
#[derive(Debug, Serialize, ToSchema)]
pub struct ForwardReceipt {
    /// Destination hostname and optional port.
    pub host: String,
    /// Opaque reference shared by the sender and recipient for this delivery.
    pub reference: String,
    /// queued, received, or failed. Receiving does not imply any action.
    pub state: String,
    /// Unix time in seconds when delivery succeeded or failed. Null while queued.
    pub finished_at: Option<i64>,
}

/// Read the delivery receipt of your own forwarded report
///
/// Only the original reporter can read the receipt. It shows delivery status
/// without disclosing the other instance's case id or moderation decisions.
#[utoipa::path(get,path="/api/v1/reports/{id}/receipt",tag="Reports",
    params(("id"=i64,Path,description="Local report id")),
    responses((status=200,description="Forwarding receipt",body=ForwardReceipt),
    (status=404,description="No receipt",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn report_receipt(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<ForwardReceipt>, ApiError> {
    let row = sqlx::query(
        "SELECT f.host,f.ref,f.state,f.finished_at FROM fed_report_forwards f
        JOIN reports r ON r.id=f.report_id WHERE r.id=$1 AND r.reporter=$2 AND r.kind='instance'",
    )
    .bind(id)
    .bind(&user.username)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    Ok(Json(ForwardReceipt {
        host: row.try_get("host")?,
        reference: B64.encode(row.try_get::<Vec<u8>, _>("ref")?),
        state: row.try_get("state")?,
        finished_at: row.try_get("finished_at")?,
    }))
}

/// A report another instance forwarded about a local account.
#[derive(Debug, Serialize, ToSchema)]
pub struct FedReport {
    /// Local case id for reading or updating this incoming report.
    pub id: i64,
    /// Hostname and optional port of the instance that forwarded the report.
    pub host: String,
    /// Opaque reference that identifies the delivery at the sending instance.
    pub reference: String,
    /// What was reported, one of `letter`, `profile` or `p2p_badge`.
    pub kind: String,
    /// Full address of the reported account, including its home instance.
    pub subject: String,
    /// Local username of the reported account.
    pub username: String,
    /// Report category, one of `spam`, `harassment`, `illegal` or `other`.
    pub reason: String,
    /// Optional note the reporter chose to share with this instance.
    pub note: Option<String>,
    /// Verification results for each item. Lists omit the contents of the items.
    pub evidence: Vec<FedReportItem>,
    /// Current moderation status, one of `open`, `resolved` or `dismissed`.
    pub status: String,
    /// Moderation action recorded on resolution, if any.
    pub action: Option<String>,
    /// Local username of the person handling the case, if assigned.
    pub assignee: Option<String>,
    /// Unix time in seconds when this instance received the report.
    pub created_at: i64,
    /// Unix time in seconds of the latest case change.
    pub updated_at: i64,
    /// Unix time in seconds when the case was resolved or dismissed. Null while open.
    pub resolved_at: Option<i64>,
}

impl FedReport {
    fn read(row: &AnyRow) -> Result<Self, ApiError> {
        Ok(Self {
            id: row.try_get("id")?,
            host: row.try_get("host")?,
            reference: B64.encode(row.try_get::<Vec<u8>, _>("ref")?),
            kind: row.try_get("kind")?,
            subject: row.try_get("subject")?,
            username: row.try_get("username")?,
            reason: row.try_get("reason")?,
            note: row.try_get("note")?,
            evidence: serde_json::from_str(row.try_get("checked")?).map_err(ApiError::internal)?,
            status: row.try_get("status")?,
            action: row.try_get("action")?,
            assignee: row.try_get("assignee")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            resolved_at: row.try_get("resolved_at")?,
        })
    }
}

/// A page of incoming reports, newest case id first.
#[derive(Debug, Serialize, ToSchema)]
pub struct FedReports {
    /// Up to 50 cases matching the requested status.
    pub items: Vec<FedReport>,
    /// Pass this case id as `cursor` to continue. Null on the last page.
    pub next: Option<i64>,
}

#[derive(Default, Deserialize, IntoParams)]
pub struct FedReportsQuery {
    /// open (default), resolved, dismissed, or all.
    pub status: Option<String>,
    /// Resume before this id.
    pub cursor: Option<i64>,
}

/// List reports from other instances
///
/// Lists open cases by default and excludes reports about the caller.
/// Fetch a case by id to view available evidence.
#[utoipa::path(get,path="/api/v1/admin/fed/reports",tag="Admin",params(FedReportsQuery),
    responses((status=200,description="Up to 50 cases",body=FedReports),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn fed_reports(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<FedReportsQuery>,
) -> Result<Json<FedReports>, ApiError> {
    let scope = report_scope(&state.db, &user, None, ReportMode::Read).await?;
    let status = q.status.as_deref().unwrap_or("open");
    if !matches!(status, "open" | "resolved" | "dismissed" | "all") {
        return Err(ApiError::invalid("Unknown status", "status"));
    }
    let rows = sqlx::query(
        "SELECT id,host,ref,kind,subject,username,reason,note,checked,status,action,
        assignee,created_at,updated_at,resolved_at FROM fed_reports_in
        WHERE username<>$1 AND ($2='all' OR status=$2) AND id<$3 ORDER BY id DESC LIMIT 51",
    )
    .bind(scope.viewer)
    .bind(status)
    .bind(q.cursor.unwrap_or(i64::MAX))
    .fetch_all(&state.db)
    .await?;
    let items = rows
        .iter()
        .take(50)
        .map(FedReport::read)
        .collect::<Result<Vec<_>, _>>()?;
    let next = (rows.len() > 50).then(|| items[49].id);
    Ok(Json(FedReports { items, next }))
}

/// Read a report forwarded by another instance
///
/// Returns the original verification results. Authorized reviewers can also
/// read evidence that this instance verified on receipt and can still verify.
#[utoipa::path(get,path="/api/v1/admin/fed/reports/{id}",tag="Admin",
    params(("id"=i64,Path,description="Incoming case id")),
    responses((status=200,description="Case and checked evidence",body=FedReport),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn fed_report(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<FedReport>, ApiError> {
    let scope = report_scope(&state.db, &user, None, ReportMode::Read).await?;
    let mut conn = state.db.acquire().await?;
    let row = sqlx::query("SELECT * FROM fed_reports_in WHERE id=$1 AND username<>$2")
        .bind(id)
        .bind(scope.viewer)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    let mut report = FedReport::read(&row)?;
    if scope.encrypted_evidence {
        let body: Vec<u8> = row.try_get("request")?;
        let req = pb::decode_ranged(&body, MAX_BODY)
            .map_err(|_| ApiError::server("Unreadable report"))?;
        let current =
            evidence::check(&state, &mut conn, &report.host, &req, state.clock.unix()).await?;
        // Preserve the original assessment after a hold expires. An item
        // delivered later must never make an old unchecked reference readable.
        for (item, checked) in report.evidence.iter_mut().zip(current) {
            if item.state == "checked"
                && checked.state == "checked"
                && item.id == checked.id
                && item.kind == checked.kind
            {
                item.content = checked.content;
            }
        }
    }
    Ok(Json(report))
}

/// Assign, resolve, dismiss or reopen a case from another instance
///
/// Set the assignee, the status or both. An action can be recorded only when
/// resolving the case. Set the assignee to null to remove an assignment.
#[utoipa::path(patch,path="/api/v1/admin/fed/reports/{id}",tag="Admin",request_body=ReportPatch,
    params(("id"=i64,Path,description="Incoming case id")),
    responses((status=200,description="Updated case",body=FedReport),
    (status=400,description="Invalid change",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn patch_fed_report(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(change): Json<ReportPatch>,
) -> Result<Json<FedReport>, ApiError> {
    let scope = report_scope(&state.db, &user, None, ReportMode::Write).await?;
    let ReportPatch {
        status,
        action,
        assignee,
        owner,
    } = change;
    if status == Some(Status::InReview) || (status.is_none() && assignee.is_none()) {
        return Err(ApiError::invalid("Choose a status or assignee.", "status"));
    }
    if action.is_some() && status != Some(Status::Resolved) {
        return Err(ApiError::invalid(ACTION_NEEDS_RESOLVED, "action"));
    }
    if owner.is_some() || matches!(action, Some(ModAction::BanOwner | ModAction::DeleteServer)) {
        return Err(ApiError::invalid(
            "This case is about an account.",
            "action",
        ));
    }
    let assignee = assignee.map(|a| a.map(|s| s.to_lowercase()));
    if let Some(Some(name)) = &assignee
        && !scope.handler(&state.db, name, None).await?
    {
        return Err(ApiError::invalid(CANT_HANDLE, "assignee"));
    }
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let row = sqlx::query(
        "UPDATE fed_reports_in SET status=COALESCE($1,status),
        action=CASE WHEN $2=1 THEN $3 ELSE action END,
        resolved_at=CASE WHEN $2=1 THEN $4 ELSE resolved_at END,
        assignee=CASE WHEN $5=1 THEN $6 ELSE assignee END,updated_at=$7
        WHERE id=$8 AND username<>$9 RETURNING id,host,ref,kind,subject,username,reason,note,
        checked,status,action,assignee,created_at,updated_at,resolved_at",
    )
    .bind(status.map(Status::as_str))
    .bind(i64::from(status.is_some()))
    .bind(action.map(ModAction::as_str))
    .bind(matches!(status, Some(Status::Resolved | Status::Dismissed)).then_some(now))
    .bind(i64::from(assignee.is_some()))
    .bind(assignee.flatten())
    .bind(now)
    .bind(id)
    .bind(&scope.viewer)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let report = FedReport::read(&row)?;
    let audit = if status.is_some() {
        "report.status"
    } else {
        "report.assign"
    };
    instance_audit::record_in(
        &mut tx,
        &scope.viewer,
        audit,
        Some(&format!("fed:{id}")),
        json!({"source":"fed","status":report.status,"action":report.action,"assignee":report.assignee}),
        now,
    ).await?;
    tx.commit().await?;
    changed(&state, &report.username);
    Ok(Json(report))
}
