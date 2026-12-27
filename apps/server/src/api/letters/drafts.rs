//! Hosted schedules are plain Letters. Neither sealed content nor P2P drafts reach this API.

use super::{ActionResult, action, db_error, writes_enabled};
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::{
    self,
    letters::{SendInput, drafts},
};
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// A draft, optionally scheduled for delivery by the instance.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftReq {
    /// The revision shown by the last read. Leave this out when creating a draft.
    #[serde(default)]
    pub updated_at: Option<i64>,
    /// Stable client-generated draft id.
    pub id: String,
    /// A message id when this is a scheduled reply.
    #[serde(default)]
    pub parent: Option<String>,
    /// Primary recipient usernames or qualified addresses.
    #[serde(default)]
    pub to: Vec<String>,
    /// Additional recipients visible to everyone on this message.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Blind-copy recipients hidden from other recipients.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Subject line, up to 200 characters.
    #[serde(default)]
    pub subject: String,
    /// Plain message text, up to 20000 characters.
    pub body: String,
    /// Unix seconds. Null keeps the draft unscheduled.
    #[serde(default)]
    pub send_at: Option<i64>,
}

/// An unsent plain Letter. Only the owner sees its blind-copy addresses.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct DraftView {
    /// Stable draft id used to edit or cancel this scheduled Letter.
    pub id: String,
    /// Message being answered, or null for a new Letter.
    pub parent: Option<String>,
    /// Primary recipients of the pending message.
    pub to: Vec<String>,
    /// Recipients who will receive a visible copy.
    pub cc: Vec<String>,
    /// Blind-copy addresses visible only to the draft owner.
    pub bcc: Vec<String>,
    /// Subject line as saved by the sender.
    pub subject: String,
    /// Unsent plain text of the Letter.
    pub body: String,
    /// Delivery time in Unix seconds, or null while the draft is unscheduled.
    pub send_at: Option<i64>,
    /// Current revision to supply when editing or canceling the draft.
    pub updated_at: i64,
}

impl From<drafts::Draft> for DraftView {
    fn from(row: drafts::Draft) -> Self {
        Self {
            id: row.id,
            parent: row.parent,
            to: row.input.to,
            cc: row.input.cc,
            bcc: row.input.bcc,
            subject: row.input.subject,
            body: row.input.body,
            send_at: row.send_at,
            updated_at: row.updated_at,
        }
    }
}

/// List private scheduled Letters and drafts needing attention.
///
/// Only the owner can see the draft, including its Bcc destinations.
#[utoipa::path(get, path = "/api/v1/letters/drafts", operation_id = "letters_drafts_list", tag = "Letters",
    responses((status = 200, description = "The caller's drafts.", body = Vec<DraftView>)),
    security(("bearer" = [])))]
pub(crate) async fn drafts_list(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<DraftView>>, ApiError> {
    Ok(Json(
        drafts::list(&state.read(), &user.username)
            .await
            .map_err(db_error)?
            .into_iter()
            .map(DraftView::from)
            .collect(),
    ))
}

/// Save or reschedule a private Letter.
///
/// Use a new id for a new draft. An edit must name the last updated_at value returned by this endpoint.
#[utoipa::path(put, path = "/api/v1/letters/drafts/{id}", operation_id = "letters_draft_save", tag = "Letters",
    params(("id" = String, Path, description = "The caller's stable draft id.")),
    request_body = DraftReq,
    responses((status = 200, description = "The saved draft.", body = DraftView), (status = 400, description = "Invalid draft or schedule time.", body = ApiErrorBody),
        (status=409,description="The draft changed or has already been sent.",body=ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn draft_save(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<String>,
    Json(req): Json<DraftReq>,
) -> Result<Json<DraftView>, ApiError> {
    if !writes_enabled(&state).await?
        || !db::setting_on(&state.db, "scheduled_messages")
            .await
            .map_err(ApiError::internal)?
    {
        return Err(crate::api::access::not_found());
    }
    if id != req.id
        || id.is_empty()
        || id.len() > 200
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(ApiError::invalid("Invalid draft id.", "id"));
    }
    let now = state.clock.unix();
    if req.send_at.is_some_and(|at| {
        at < now.saturating_add(crate::api::scheduled::SCHEDULE_MIN_SECS)
            || at > now.saturating_add(crate::api::scheduled::SCHEDULE_MAX_SECS)
    }) {
        return Err(ApiError::invalid(
            "Choose a time at least one minute ahead and within a year.",
            "send_at",
        ));
    }
    let draft = drafts::Draft {
        id,
        parent: req.parent,
        input: SendInput {
            to: req.to,
            cc: req.cc,
            bcc: req.bcc,
            subject: req.subject,
            body: req.body,
            files: vec![],
        },
        send_at: req.send_at,
        updated_at: req
            .updated_at
            .map_or(now, |old| old.saturating_add(1).max(now)),
    };
    let cap = state.limits.scheduled_per_account;
    drafts::save(&state.db, &user.username, &draft, req.updated_at, cap)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Protocol(msg) if msg == "schedule_disabled" => {
                crate::api::access::not_found()
            }
            sqlx::Error::Protocol(msg) if msg == "draft_changed" => ApiError::conflict(
                StatusCode::CONFLICT,
                "This draft changed or was already sent. Open Scheduled again.",
            ),
            sqlx::Error::Protocol(msg) if msg == "draft_limit" => ApiError::invalid(
                "Delete an unsent letter before saving another. Scheduled holds up to 100 drafts.",
                "id",
            ),
            sqlx::Error::Protocol(msg) if msg == "schedule_limit" => ApiError::limit(
                StatusCode::BAD_REQUEST,
                format!("You can have up to {cap} scheduled messages and letters waiting."),
                &rchat_settings::items::SCHEDULED_PER_ACCOUNT,
            ),
            _ => db_error(e),
        })?;
    Ok(Json(draft.into()))
}

#[derive(Deserialize, IntoParams)]
pub(crate) struct DraftRevision {
    /// The revision of the draft seen in Scheduled.
    updated_at: i64,
}

/// Cancel a scheduled Letter.
///
/// The draft is removed only if it belongs to the caller and has not changed or been sent.
#[utoipa::path(delete, path = "/api/v1/letters/drafts/{id}", operation_id = "letters_draft_delete", tag = "Letters",
    params(("id" = String, Path, description = "The caller's stable draft id."), DraftRevision),
    responses((status = 200, description = "The draft was deleted.", body = ActionResult), (status = 404, description = "The draft is absent or has changed.", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn draft_delete(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<String>,
    Query(revision): Query<DraftRevision>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        drafts::delete(&state.db, &user.username, &id, revision.updated_at)
            .await
            .map_err(db_error)?,
    )
}
