//! Hosted Letters REST API.
//!
//! The sender's server creates local copies in one transaction and queues one
//! host-scoped job for each remote origin. Clients never connect to a remote
//! instance for a Letter and the API never accepts a device address.

pub(crate) mod drafts;
pub(crate) mod forward;
pub(crate) mod keys;
pub(crate) mod mixed;
pub(crate) mod mixed_auth;
pub(crate) mod rules;
pub(crate) mod sealed;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::api::access::letters::resolve_letter;
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::letters;
use crate::state::AppState;

/// A new Letter addressed to local or qualified remote accounts.
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct CreateReq {
    /// Local usernames or qualified remote accounts (`user@origin`).
    #[schema(example = json!(["bob", "carol@example.test"]))]
    pub to: Vec<String>,
    /// Carbon-copy recipients.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Blind-copy recipients. They are never written into the signed message core.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Optional subject, at most 200 characters.
    #[serde(default)]
    pub subject: String,
    /// Plain text body, at most 20,000 characters.
    pub body: String,
    /// Previously uploaded file tokens.
    #[serde(default)]
    pub files: Vec<String>,
}

/// A reply whose parent must be held by the signed-in recipient.
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct ReplyReq {
    /// The message this reply is attached to. The recipient-scoped gate checks that it is held.
    pub parent: String,
    #[serde(default)]
    /// Recipients in the To field.
    pub to: Vec<String>,
    #[serde(default)]
    /// Carbon-copy recipients.
    pub cc: Vec<String>,
    #[serde(default)]
    /// Blind-copy recipients.
    pub bcc: Vec<String>,
    #[serde(default)]
    /// Optional subject.
    pub subject: String,
    /// Plain text body.
    pub body: String,
    #[serde(default)]
    /// Previously uploaded file tokens.
    pub files: Vec<String>,
}

/// Filters for the recipient's own Letter list.
#[derive(Clone, Debug, Deserialize, IntoParams)]
pub struct ListQuery {
    /// One of inbox, requests, sent, snoozed, archive, trash. Defaults to inbox.
    pub folder: Option<String>,
    /// Number of rows to return, from 1 to 100. Defaults to 50.
    pub limit: Option<i64>,
    /// Offset used by the initial hosted implementation.
    pub offset: Option<i64>,
}

/// The counts response has no query parameters.
#[derive(Clone, Debug, Deserialize, IntoParams)]
pub struct CountsQuery {}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(description = "Result of a recipient-scoped Letter action.")]
pub struct ActionResult {
    /// Whether the recipient-scoped row existed and was changed.
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
#[schema(description = "Optional flag value used to pin or mute a Letter thread.")]
pub struct FlagReq {
    /// Desired state. Omitting the body enables the flag.
    #[serde(default = "default_true")]
    pub value: bool,
}

fn default_true() -> bool {
    true
}

fn action(ok: bool) -> Result<Json<ActionResult>, ApiError> {
    ok.then_some(Json(ActionResult { ok }))
        .ok_or_else(crate::api::access::not_found)
}

fn input_error(error: &sqlx::Error) -> Option<ApiError> {
    match error {
        sqlx::Error::Protocol(text) => Some(match text.as_ref() {
            "no_recipients" => ApiError::invalid("Add at least one recipient.", "to"),
            "too_many" => ApiError::invalid("A letter can go to at most 50 people.", "to"),
            "too_many_hosts" => ApiError::invalid(
                "A letter can go to people on at most 10 other instances.",
                "to",
            ),
            "subject_long" => {
                ApiError::invalid("The subject can be at most 200 characters.", "subject")
            }
            "body_long" => ApiError::invalid("The letter can be at most 20000 characters.", "body"),
            "too_many_files" => ApiError::invalid("At most 10 files.", "files"),
            "invalid recipient address" => ApiError::invalid("That isn't an address.", "to"),
            "letters_off" => ApiError::profile_off("Letters are off for your account.", "letters"),
            "letters_blocked" => ApiError::conflict(
                axum::http::StatusCode::FORBIDDEN,
                crate::api::blocks::NOT_ACCEPTING,
            ),
            "unknown local recipient" => ApiError::invalid("No account named here.", "to"),
            "new_recipient_account" => ApiError::invalid(
                "A recipient now has a different account. Start a new letter to reach them.",
                "to",
            ),
            "pending_request" => {
                ApiError::invalid("Accept or ignore this request first.", "folder")
            }
            "remote_off" => {
                ApiError::invalid("Letters to other instances are off on this instance.", "to")
            }
            "invalid Letter core" | "invalid Letter content id" => {
                ApiError::invalid("Invalid Letter bundle.", "bundle")
            }
            "parent is not held by this recipient" => crate::api::access::not_found(),
            _ => ApiError::internal(text),
        }),
        _ => None,
    }
}

fn db_error(error: sqlx::Error) -> ApiError {
    input_error(&error).unwrap_or_else(|| ApiError::internal(error))
}

async fn writes_enabled(state: &AppState) -> Result<bool, ApiError> {
    crate::db::setting_on(&state.read(), "letters")
        .await
        .map_err(ApiError::internal)
}

/// List the signed-in user's Letters.
///
/// A row is returned only from that user's own recipient box.
#[utoipa::path(
    get,
    path = "/api/v1/letters",
    operation_id = "letters_list",
    tag = "Letters",
    params(ListQuery),
    responses(
        (status = 200, description = "The signed-in user's recipient-scoped Letter summaries.", body = Vec<letters::LetterSummary>),
        (status = 401, description = "Missing or unknown bearer token.", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<letters::LetterSummary>>, ApiError> {
    let rows = letters::list(
        &state.read(),
        &user.username,
        query.folder.as_deref(),
        query.limit.unwrap_or(50).clamp(1, 100),
        query.offset.unwrap_or(0),
        state.clock.unix(),
    )
    .await
    .map_err(db_error)?;
    Ok(Json(rows))
}

/// Return unread and request counts for the signed-in user's own box.
///
/// Counts never include another recipient's rows.
#[utoipa::path(
    get,
    path = "/api/v1/letters/counts",
    operation_id = "letters_counts",
    tag = "Letters",
    responses(
        (status = 200, description = "Unread and request counts for this recipient.", body = inline(serde_json::Value)),
        (status = 401, description = "Missing or unknown bearer token.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn counts(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (unread, requests) = letters::counts(&state.read(), &user.username, state.clock.unix())
        .await
        .map_err(db_error)?;
    Ok(Json(
        serde_json::json!({ "inbox": unread, "requests": requests }),
    ))
}

/// Create a Letter.
///
/// Local recipients are delivered in the same transaction and each remote host receives one queued instance-to-instance bundle.
#[utoipa::path(
    post,
    path = "/api/v1/letters",
    operation_id = "letters_create",
    tag = "Letters",
    request_body = CreateReq,
    responses(
        (status = 200, description = "The new Letter and local and host-scoped delivery states.", body = letters::CreatedLetter),
        (status = 400, description = "Invalid recipients, subject or body.", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token.", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<CreateReq>,
) -> Result<Json<letters::CreatedLetter>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(crate::api::access::not_found());
    }
    let input = letters::SendInput {
        to: req.to,
        cc: req.cc,
        bcc: req.bcc,
        subject: req.subject,
        body: req.body,
        files: req.files,
    };
    let created = letters::create(&state.db, &user.username, &input, None, state.clock.unix())
        .await
        .map_err(db_error)?;
    Ok(Json(created))
}

/// Read one Letter from the signed-in recipient's own copy.
///
/// Unknown and other-recipient content has the same 404 response.
#[utoipa::path(
    get,
    path = "/api/v1/letters/{cid}",
    operation_id = "letters_get",
    tag = "Letters",
    params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")),
    responses(
        (status = 200, description = "The recipient-scoped Letter view.", body = letters::LetterThread),
        (status = 401, description = "Missing or unknown bearer token.", body = ApiErrorBody),
        (status = 404, description = "Not found when the Letter is absent or belongs to another recipient.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn get(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<letters::LetterThread>, ApiError> {
    let access = resolve_letter(&state.read(), &user.username, &cid).await?;
    Ok(Json(
        access.thread(&state.read(), state.clock.unix()).await?,
    ))
}

/// Reply to a message held by the signed-in recipient.
///
/// The parent check runs before any remote jobs are queued, so a caller cannot inject a reply into another recipient's Letter.
#[utoipa::path(
    post,
    path = "/api/v1/letters/{cid}/messages",
    operation_id = "letters_reply",
    tag = "Letters",
    params(("cid" = String, Path, description = "Letter content id in the caller's own box.")),
    request_body = ReplyReq,
    responses(
        (status = 200, description = "The reply and its delivery states.", body = letters::CreatedLetter),
        (status = 400, description = "Invalid recipients or body.", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token.", body = ApiErrorBody),
        (status = 404, description = "Not found when the Letter or parent is not held by this recipient.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn reply(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
    Json(req): Json<ReplyReq>,
) -> Result<Json<letters::CreatedLetter>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(crate::api::access::not_found());
    }
    let access = resolve_letter(&state.read(), &user.username, &cid).await?;
    access.require_message(&state.read(), &req.parent).await?;
    let input = letters::SendInput {
        to: req.to,
        cc: req.cc,
        bcc: req.bcc,
        subject: req.subject,
        body: req.body,
        files: req.files,
    };
    let created = letters::create(
        &state.db,
        &user.username,
        &input,
        Some(&req.parent),
        state.clock.unix(),
    )
    .await
    .map_err(db_error)?;
    if created.cid != cid {
        return Err(crate::api::access::not_found());
    }
    Ok(Json(created))
}

/// Change one reminder for the signed-in recipient. Send null to cancel that reminder.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterTimerReq {
    /// Unix seconds. Move the Letter out of Inbox until this time or an incoming reply.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    #[schema(value_type = Option<i64>)]
    snooze_until: Option<Option<i64>>,
    /// Unix seconds. Flag the Letter in Inbox at this time unless a reply arrives first.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    #[schema(value_type = Option<i64>)]
    follow_up_at: Option<Option<i64>>,
}

impl LetterTimerReq {
    fn timer(self, now: i64) -> Result<letters::Timer, ApiError> {
        let (field, at, timer) = match (self.snooze_until, self.follow_up_at) {
            (Some(at), None) => ("snooze_until", at, letters::Timer::Snooze(at)),
            (None, Some(at)) => ("follow_up_at", at, letters::Timer::FollowUp(at)),
            _ => {
                return Err(ApiError::invalid(
                    "Choose either Snooze or Follow up.",
                    "snooze_until",
                ));
            }
        };
        if at.is_some_and(|value| value <= now || value > now.saturating_add(365 * 86_400)) {
            return Err(ApiError::invalid(
                "Pick a future time within a year.",
                field,
            ));
        }
        Ok(timer)
    }
}

/// Snooze a Letter or set a follow-up if no one replies.
///
/// Choose exactly one deadline in the next year. It replaces any other reminder on this
/// recipient's copy. Null cancels only the named reminder. Requests, Trash and left Letters
/// cannot be scheduled.
#[utoipa::path(
    patch, path = "/api/v1/letters/{cid}", operation_id = "letters_timer", tag = "Letters",
    params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")),
    request_body = LetterTimerReq,
    responses(
        (status = 200, description = "The reminder was updated.", body = ActionResult),
        (status = 400, description = "Choose one deadline in the next year or null to cancel.", body = ApiErrorBody),
        (status = 404, description = "This copy is unavailable for a reminder.", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn set_timer(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
    Json(req): Json<LetterTimerReq>,
) -> Result<Json<ActionResult>, ApiError> {
    let timer = req.timer(state.clock.unix())?;
    action(
        letters::set_timer(&state.db, &user.username, &cid, timer)
            .await
            .map_err(db_error)?,
    )
}

/// Mark a recipient's own copy as read.
#[utoipa::path(
    post,
    path = "/api/v1/letters/{cid}/read",
    operation_id = "letters_mark_read",
    summary = "Mark a Letter read",
    description = "Mark the recipient's own copy of a Letter thread as read.",
    tag = "Letters",
    params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")),
    responses((status = 200, description = "The Letter was marked read", body = ActionResult), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)),
    security(("bearer" = []))
)]
pub(crate) async fn mark_read(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::mark_read(&state.db, &user.username, &cid, state.clock.unix())
            .await
            .map_err(db_error)?,
    )
}

/// Accept a pending Letter request.
#[utoipa::path(
    post,
    path = "/api/v1/letters/{cid}/accept",
    operation_id = "letters_accept",
    summary = "Accept a Letter request",
    description = "Accept a pending Letter request in the recipient's own box.",
    tag = "Letters",
    params(("cid" = String, Path, description = "Content id of the pending Letter request.")),
    responses((status = 200, description = "The Letter request was accepted", body = ActionResult), (status = 404, description = "The request is absent or belongs to another recipient", body = ApiErrorBody)),
    security(("bearer" = []))
)]
pub(crate) async fn accept(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::accept_request(&state.db, &user.username, &cid)
            .await
            .map_err(db_error)?,
    )
}

/// Ignore a pending Letter request.
#[utoipa::path(
    post,
    path = "/api/v1/letters/{cid}/ignore",
    operation_id = "letters_ignore",
    summary = "Ignore a Letter request",
    description = "Ignore a pending Letter request in the recipient's own box.",
    tag = "Letters",
    params(("cid" = String, Path, description = "Content id of the pending Letter request.")),
    responses((status = 200, description = "The Letter request was ignored", body = ActionResult), (status = 404, description = "The request is absent or belongs to another recipient", body = ApiErrorBody)),
    security(("bearer" = []))
)]
pub(crate) async fn ignore(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::ignore_request(&state.db, &user.username, &cid)
            .await
            .map_err(db_error)?,
    )
}

async fn move_folder(
    state: AppState,
    username: String,
    cid: String,
    folder: &'static str,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::set_folder(&state.db, &username, &cid, folder, state.clock.unix())
            .await
            .map_err(db_error)?,
    )
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/archive", operation_id = "letters_archive", summary = "Archive a Letter thread", description = "Move a recipient's own Letter thread to the archive folder.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), responses((status = 200, description = "The Letter thread was archived", body = ActionResult), (status = 400, description = "Accept or ignore this request first", body = ApiErrorBody), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn archive(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    move_folder(state, user.username, cid, "archive").await
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/trash", operation_id = "letters_trash", summary = "Trash a Letter thread", description = "Move a recipient's own Letter thread to the trash folder.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), responses((status = 200, description = "The Letter thread was moved to trash", body = ActionResult), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn trash(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    move_folder(state, user.username, cid, "trash").await
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/restore", operation_id = "letters_restore", summary = "Restore a Letter thread", description = "Move a recipient's own Letter thread back to the inbox folder.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), responses((status = 200, description = "The Letter thread was restored to the inbox", body = ActionResult), (status = 400, description = "Accept or ignore this request first", body = ApiErrorBody), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn restore(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    move_folder(state, user.username, cid, "inbox").await
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/pin", operation_id = "letters_pin", summary = "Pin or unpin a Letter thread", description = "Set the pinned state of a recipient's own Letter thread. Omitting the body pins it.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), request_body = Option<FlagReq>, responses((status = 200, description = "The pinned state was updated", body = ActionResult), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn pin(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
    body: Option<Json<FlagReq>>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::set_flag(
            &state.db,
            &user.username,
            &cid,
            "pinned",
            body.map(|Json(v)| v.value).unwrap_or(true),
        )
        .await
        .map_err(db_error)?,
    )
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/mute", operation_id = "letters_mute", summary = "Mute or unmute a Letter thread", description = "Set the muted state of a recipient's own Letter thread. Omitting the body mutes it.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), request_body = Option<FlagReq>, responses((status = 200, description = "The muted state was updated", body = ActionResult), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mute(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
    body: Option<Json<FlagReq>>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::set_flag(
            &state.db,
            &user.username,
            &cid,
            "muted",
            body.map(|Json(v)| v.value).unwrap_or(true),
        )
        .await
        .map_err(db_error)?,
    )
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/leave", operation_id = "letters_leave", summary = "Leave a Letter thread", description = "Leave a recipient's own Letter thread and stop receiving it until rejoined.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), responses((status = 200, description = "The Letter thread was left", body = ActionResult), (status = 400, description = "Accept or ignore this request first", body = ApiErrorBody), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn leave(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::leave(&state.db, &user.username, &cid, state.clock.unix())
            .await
            .map_err(db_error)?,
    )
}

#[utoipa::path(post, path = "/api/v1/letters/{cid}/rejoin", operation_id = "letters_rejoin", summary = "Rejoin a Letter thread", description = "Rejoin a Letter thread previously left by the recipient.", tag = "Letters", params(("cid" = String, Path, description = "Content id of a Letter in the caller's own box.")), responses((status = 200, description = "The Letter thread was rejoined", body = ActionResult), (status = 404, description = "The Letter is absent or belongs to another recipient", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn rejoin(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(cid): Path<String>,
) -> Result<Json<ActionResult>, ApiError> {
    action(
        letters::rejoin(&state.db, &user.username, &cid)
            .await
            .map_err(db_error)?,
    )
}

/// Route a validated remote bundle to one local recipient. This is called by the instance
/// protocol adapter, after its authenticated host call has been checked. It has no HTTP route.
#[allow(dead_code)]
pub(crate) async fn deliver_remote(
    state: &AppState,
    recipient: &str,
    host: &str,
    bundle: &[u8],
) -> Result<(), ApiError> {
    let wire: letters::RemoteBundle = serde_json::from_slice(bundle)
        .map_err(|_| ApiError::invalid("Invalid Letter bundle.", "bundle"))?;
    if wire.version != 1 || wire.host != host {
        return Err(ApiError::invalid("Invalid Letter bundle.", "bundle"));
    }
    let recipient = recipient.trim().to_ascii_lowercase();
    let included = wire.recipients.iter().any(|address| {
        letters::address_parts(address)
            .is_some_and(|(name, origin)| name == recipient && origin.as_deref() == Some(host))
    }) || (wire.recipients.is_empty()
        && wire.recipient == format!("{recipient}@{host}"));
    if !included {
        return Err(ApiError::invalid("Invalid Letter recipient.", "recipient"));
    }
    letters::land_remote(
        &state.db,
        &recipient,
        host,
        &wire.id,
        &wire.cid,
        &wire.sender,
        wire.via(&format!("{recipient}@{host}")),
        "",
        "",
        &wire.core,
        state.clock.unix(),
    )
    .await
    .map_err(db_error)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reminder_names_one_deadline_or_an_explicit_cancel() {
        use super::{LetterTimerReq, letters::Timer};
        use serde_json::json;
        let parse = |value| {
            serde_json::from_value::<LetterTimerReq>(value)
                .unwrap()
                .timer(10)
        };
        assert!(matches!(
            parse(json!({"snooze_until": 11})),
            Ok(Timer::Snooze(Some(11)))
        ));
        assert!(matches!(
            parse(json!({"follow_up_at": null})),
            Ok(Timer::FollowUp(None))
        ));
        assert!(parse(json!({})).is_err());
        assert!(parse(json!({"snooze_until": 10})).is_err());
        assert!(parse(json!({"follow_up_at": 11 + 365 * 86_400})).is_err());
        assert!(parse(json!({"snooze_until": null, "follow_up_at": 20})).is_err());
        assert!(serde_json::from_value::<LetterTimerReq>(json!({"folder":"trash"})).is_err());
    }

    #[test]
    fn remote_bundle_adapter_does_not_accept_an_ip_field() {
        let input = serde_json::json!({
            "version": 1,
            "host": "example.test",
            "sender": "alice",
            "recipient": "bob@example.test",
            "recipients": ["bob@example.test"],
            "id": "x",
            "cid": "x",
            "core": [],
            "to": [],
            "cc": [],
            "bcc": false,
            "device_ip": "192.0.2.1"
        });
        let bundle: crate::db::letters::RemoteBundle =
            serde_json::from_value(input).expect("bundle");
        let encoded = serde_json::to_value(bundle).expect("encoded bundle");
        // Unknown transport fields are ignored and never persisted or forwarded.
        assert!(encoded.get("device_ip").is_none());
        assert_eq!(
            encoded.get("sender").and_then(serde_json::Value::as_str),
            Some("alice")
        );
    }
}
