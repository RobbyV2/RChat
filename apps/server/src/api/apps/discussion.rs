//! Private marks and record threads live outside the channel message store.
//! Every request goes through the current app and record gates, including
//! edits, removals and subsequent pages.

use super::{Actor, App, Tx, open_primary as open, records, screen};
use crate::api::access::not_found;
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, SettingsExt as _, ok};
use crate::db::User;
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

mod marks;
mod page;
mod replies;
#[cfg(test)]
mod tests;

#[derive(Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct DiscussionQuery {
    /// Opaque continuation from this list, valid for one hour.
    pub cursor: Option<String>,
}

/// The caller's own marked records, with the same field masks as a direct read.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppMarks {
    /// Up to 50 visible records ordered by most recent mark.
    pub records: Vec<records::AppRecord>,
    /// Sealed position in this private list, omitted on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Keep paging even if a bounded scan found no visible records.
    pub more: bool,
}

/// One plain text reply to a visible app record.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppReply {
    /// Reply number within this record.
    pub id: i64,
    /// Empty when the author is masked or the account is gone.
    pub author: String,
    /// Plain text of the most recent version.
    pub body: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Required on edits and deletes.
    pub version: i64,
}

/// Up to 50 replies, newest first.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppReplies {
    /// Replies in this record's thread.
    pub replies: Vec<AppReply>,
    /// Sealed position in this thread, omitted on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Another page is available.
    pub more: bool,
}

/// A new plain text reply. The server supplies the author and creation time.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAppReply {
    /// Plain text up to the message length limit.
    pub body: String,
}

/// Replacement text for one of the caller's replies.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditAppReply {
    /// Version returned by the last read.
    pub version: i64,
    /// New plain text up to the message length limit.
    pub body: String,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteAppReply {
    /// Version of the reply being removed.
    pub version: i64,
}

/// Star a record or mark it as read.
///
/// Repeating the request leaves the mark in its original position. Only the
/// caller can list or remove this mark.
#[utoipa::path(put, path="/api/v1/apps/{app}/records/{id}/marks/{kind}", tag="Apps", operation_id="app_mark",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id"),
        ("kind"=String,Path,description="star or read")),
    responses((status=200,description="Mark saved",body=OkResp),
        (status=400,description="Unknown kind of mark",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=404,description="App or record unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_mark(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id, kind)): Path<(i64, String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    marks::set(&state, &user, app, &id, &kind, true).await?;
    Ok(ok())
}

/// Remove your own star or read mark. An absent mark is already removed.
///
/// The record must still be visible. Other members' marks stay private.
#[utoipa::path(delete, path="/api/v1/apps/{app}/records/{id}/marks/{kind}", tag="Apps", operation_id="app_unmark",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id"),
        ("kind"=String,Path,description="star or read")),
    responses((status=200,description="Mark absent",body=OkResp),
        (status=400,description="Unknown kind of mark",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=404,description="App or record unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_unmark(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id, kind)): Path<(i64, String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    marks::set(&state, &user, app, &id, &kind, false).await?;
    Ok(ok())
}

/// List your marked records, most recently marked first.
///
/// Records no longer visible to you are skipped. A cursor continues only
/// this kind of mark for this account and installation.
#[utoipa::path(get, path="/api/v1/apps/{app}/marks/{kind}", tag="Apps", operation_id="app_marks",
    params(("app"=i64,Path,description="Installation number"),("kind"=String,Path,description="star or read"), DiscussionQuery),
    responses((status=200,description="Visible records",body=AppMarks),
        (status=400,description="Invalid mark kind or cursor",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=404,description="App unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_marks(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, kind)): Path<(i64, String)>,
    Query(query): Query<DiscussionQuery>,
) -> Result<Json<AppMarks>, ApiError> {
    let (mut tx, app, actor) = open(&state, &user, id).await?;
    let page = marks::list(
        &mut tx,
        &app,
        &actor,
        user.uid,
        &kind,
        query.cursor.as_deref(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(page))
}

/// List the replies to one visible record.
///
/// The collection must have a thread. Use the returned cursor for older replies.
#[utoipa::path(get, path="/api/v1/apps/{app}/records/{id}/replies", tag="Apps", operation_id="app_replies",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id"), DiscussionQuery),
    responses((status=200,description="Replies, newest first",body=AppReplies),
        (status=400,description="Invalid cursor",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=404,description="App, record or thread unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_replies(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id)): Path<(i64, String)>,
    Query(query): Query<DiscussionQuery>,
) -> Result<Json<AppReplies>, ApiError> {
    let (mut tx, thread) = replies::thread(&state, &user, app, &id).await?;
    let page = thread.list(&mut tx, query.cursor.as_deref()).await?;
    tx.commit().await?;
    Ok(Json(page))
}

/// Add a reply under the collection's current reply rule.
///
/// Requires access to the record. Replies stay in the app's thread and do
/// not appear as channel messages.
#[utoipa::path(post, path="/api/v1/apps/{app}/records/{id}/replies", tag="Apps", operation_id="app_reply",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id")), request_body=NewAppReply,
    responses((status=200,description="Saved reply",body=AppReply),
        (status=400,description="Invalid or blocked text",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=403,description="The reply rule refused this change",body=ApiErrorBody),
        (status=404,description="App, record or thread unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_reply(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id)): Path<(i64, String)>,
    Json(req): Json<NewAppReply>,
) -> Result<Json<AppReply>, ApiError> {
    let checked = check_body(&state, req.body).await;
    let (mut tx, thread) = replies::thread(&state, &user, app, &id).await?;
    let reply = thread.add(&mut tx, checked).await?;
    tx.commit().await?;
    Ok(Json(reply))
}

/// Change a reply you wrote, using the version you last read.
///
/// The current record and reply rules still apply. A newer version must be
/// read before trying again.
#[utoipa::path(patch, path="/api/v1/apps/{app}/records/{id}/replies/{reply}", tag="Apps", operation_id="app_edit_reply",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id"),
        ("reply"=i64,Path,description="Reply number")), request_body=EditAppReply,
    responses((status=200,description="Updated reply",body=AppReply),
        (status=400,description="Invalid or blocked text",body=ApiErrorBody),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=403,description="The reply rule refused this change",body=ApiErrorBody),
        (status=404,description="Thread unavailable or no such reply of yours",body=ApiErrorBody),
        (status=409,description="The reply has changed",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_edit_reply(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id, reply)): Path<(i64, String, i64)>,
    Json(req): Json<EditAppReply>,
) -> Result<Json<AppReply>, ApiError> {
    let checked = check_body(&state, req.body).await;
    let (mut tx, thread) = replies::thread(&state, &user, app, &id).await?;
    let changed = thread.edit(&mut tx, reply, req.version, checked).await?;
    tx.commit().await?;
    Ok(Json(changed))
}

/// Remove a reply you wrote, using the version you last read.
///
/// Only the original account can remove a reply. Stale versions leave it intact.
#[utoipa::path(delete, path="/api/v1/apps/{app}/records/{id}/replies/{reply}", tag="Apps", operation_id="app_delete_reply",
    params(("app"=i64,Path,description="Installation number"),("id"=String,Path,description="Record id"),
        ("reply"=i64,Path,description="Reply number"), DeleteAppReply),
    responses((status=200,description="Reply removed",body=OkResp),
        (status=401,description="Sign in first",body=ApiErrorBody),
        (status=403,description="The reply rule refused this change",body=ApiErrorBody),
        (status=404,description="Thread unavailable or no such reply of yours",body=ApiErrorBody),
        (status=409,description="The reply has changed",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_delete_reply(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((app, id, reply)): Path<(i64, String, i64)>,
    Query(req): Query<DeleteAppReply>,
) -> Result<Json<OkResp>, ApiError> {
    let (mut tx, thread) = replies::thread(&state, &user, app, &id).await?;
    thread.remove(&mut tx, reply, req.version).await?;
    tx.commit().await?;
    Ok(ok())
}

// Screen before opening the transaction. Report the result only after the
// gates have run, including when the target is missing or hidden.
async fn check_body(state: &AppState, body: String) -> Result<String, ApiError> {
    let settings = Settings::cached(&state.db).await;
    if body.trim().is_empty()
        || body
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(ApiError::invalid("Enter a plain text reply.", "body"));
    }
    crate::api::check_len(&body, state.limits.message_max_chars, "Body")?;
    screen(&settings, &Value::String(body.clone()))?;
    Ok(body)
}
