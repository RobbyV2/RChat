//! Notices: replies only one member sees, from the automations of a server, reminders, and the
//! account's security notices. Each goes to the member's own connections as it is made and is
//! kept `NOTICES_KEEP_DAYS`, at most `NOTICES_KEPT` per account besides security notices.

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, ok};
use crate::automations::press::{FeedbackJump, FeedbackSpan};
use crate::db::db_now;
use crate::state::AppState;
use crate::ws::WsEvent;

/// The notices kept per account; past it the oldest go.
pub const NOTICES_KEPT: i64 = 100;
/// The largest page of the list.
const PAGE_MAX: i64 = 50;
/// The most notices one request marks seen.
const SEEN_MAX: usize = 100;

/// Where a notice came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// An automation of a server: its `notify` action, or what a press came to while you had
    /// no connection open.
    Automation,
    /// A reminder you set came due.
    Reminder,
    /// A scheduled message could not be sent.
    Scheduled,
    /// Something happened to the account's own security: a sign-in with the backup phrase or a
    /// recovery code, codes turned on or off, new recovery codes, wrong codes after the right
    /// password, a new remembered device. Never dropped for newer notices.
    Security,
}

impl NoticeKind {
    fn name(self) -> &'static str {
        match self {
            NoticeKind::Automation => "automation",
            NoticeKind::Reminder => "reminder",
            NoticeKind::Scheduled => "scheduled",
            NoticeKind::Security => "security",
        }
    }

    fn parse(s: &str) -> Option<NoticeKind> {
        match s {
            "automation" => Some(NoticeKind::Automation),
            "reminder" => Some(NoticeKind::Reminder),
            "scheduled" => Some(NoticeKind::Scheduled),
            "security" => Some(NoticeKind::Security),
            _ => None,
        }
    }
}

/// A reply only you see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Notice {
    /// Its id, for dismissing it.
    pub id: i64,
    /// The server it came from; `null` once that server is gone.
    pub server: Option<String>,
    /// The channel it belongs to, where it shows at the end of the list; `null` when none.
    pub channel_id: Option<i64>,
    /// Where it came from.
    pub kind: NoticeKind,
    /// What it says.
    pub text: String,
    /// UTF-16 ranges of substituted values, absent for notices saved before this feature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub spans: Option<Vec<FeedbackSpan>>,
    /// Where it points; `null` when nowhere.
    pub jump: Option<FeedbackJump>,
    /// Unix seconds when it was made.
    pub created_at: i64,
    /// Whether you dismissed it.
    pub seen: bool,
}

/// A notice to make.
pub struct NewNotice<'a> {
    pub username: &'a str,
    pub server: Option<&'a str>,
    pub channel_id: Option<i64>,
    pub kind: NoticeKind,
    pub text: &'a str,
    pub jump: Option<FeedbackJump>,
}

const COLS: &str = "id, server, channel_id, kind, text, jump, created_at, seen, spans";

// Offsets are UTF-16 code units, also for an emoji before the first substitution.
// A malformed or older record has no trusted offsets and is hidden by the log.
pub(crate) fn spans_of(raw: Option<&str>, text: &str) -> Option<Vec<FeedbackSpan>> {
    let raw = raw.filter(|value| value.len() <= 65_536)?;
    let spans: Vec<FeedbackSpan> = serde_json::from_str(raw).ok()?;
    let units = text.encode_utf16().count();
    let mut last = 0;
    for span in &spans {
        if span.start < last
            || span.start > span.end
            || span.end as usize > units
            || span.arg.len() > 128
        {
            return None;
        }
        last = span.end;
    }
    Some(spans)
}

fn notice_of(r: &sqlx::any::AnyRow) -> sqlx::Result<Option<Notice>> {
    let Some(kind) = NoticeKind::parse(&r.try_get::<String, _>(3)?) else {
        return Ok(None);
    };
    let jump: Option<String> = r.try_get(5)?;
    let text: String = r.try_get(4)?;
    let spans = spans_of(r.try_get::<Option<String>, _>(8)?.as_deref(), &text);
    Ok(Some(Notice {
        id: r.try_get(0)?,
        server: r.try_get(1)?,
        channel_id: r.try_get(2)?,
        kind,
        text,
        spans,
        jump: jump.and_then(|j| serde_json::from_str(&j).ok()),
        created_at: r.try_get(6)?,
        seen: r.try_get::<i64, _>(7)? != 0,
    }))
}

/// Writes `new` on the caller's transaction and drops the member's oldest past `NOTICES_KEPT`;
/// security notices are never dropped for newer ones and don't count toward it.
/// The caller announces it once the transaction is committed.
pub async fn insert(conn: &mut AnyConnection, new: &NewNotice<'_>) -> sqlx::Result<Notice> {
    insert_rendered(conn, new, &[], None).await
}

/// Keep the offsets of substitutions with the exact text that was rendered. A command
/// reads back only its own replies, even if another command ran concurrently.
pub(crate) async fn insert_rendered(
    conn: &mut AnyConnection,
    new: &NewNotice<'_>,
    spans: &[FeedbackSpan],
    command_key: Option<&str>,
) -> sqlx::Result<Notice> {
    let NewNotice {
        username,
        server,
        channel_id,
        kind,
        text,
        jump,
    } = new;
    let at = db_now(&mut *conn).await?;
    let stored_jump = jump.as_ref().and_then(|j| serde_json::to_string(j).ok());
    let stored_spans =
        serde_json::to_string(spans).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO notices(username, server, channel_id, kind, text, jump, created_at, spans, command_key) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {COLS}")))
        .bind(*username)
        .bind(*server)
        .bind(*channel_id)
        .bind(kind.name())
        .bind(*text)
        .bind(stored_jump)
        .bind(at)
        .bind((stored_spans.len() <= 65_536).then_some(stored_spans))
        .bind(command_key.filter(|key| key.len() <= 32))
        .fetch_one(&mut *conn)
        .await?;
    let notice = notice_of(&row)?.ok_or_else(|| sqlx::Error::RowNotFound)?;
    sqlx::query("DELETE FROM notices WHERE username = $1 AND kind <> 'security' AND id <= (SELECT id FROM notices WHERE username = $1 AND kind <> 'security' ORDER BY id DESC LIMIT 1 OFFSET $2)")
        .bind(*username)
        .bind(NOTICES_KEPT)
        .execute(&mut *conn)
        .await?;
    Ok(notice)
}

/// Sends a committed notice to its member's own connections.
pub fn announce(state: &AppState, username: &str, notice: Notice) {
    state.hub.broadcast(WsEvent::Notice {
        username: username.to_string(),
        notice: Box::new(notice),
    });
}

/// Makes a notice and sends it.
pub async fn send(state: &AppState, new: &NewNotice<'_>) -> sqlx::Result<Notice> {
    let mut tx = state.db.begin().await?;
    let notice = insert(&mut tx, new).await?;
    tx.commit().await?;
    announce(state, new.username, notice.clone());
    Ok(notice)
}

#[derive(Deserialize, IntoParams)]
pub struct NoticesQuery {
    /// Notices older than this id; left out for the newest.
    pub before: Option<i64>,
    /// At most this many, 1 to 50 (50 by default).
    pub limit: Option<i64>,
}

/// A page of your notices.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct NoticePage {
    /// Newest first.
    pub notices: Vec<Notice>,
    /// The `before` of the next page; `null` at the end.
    pub next: Option<i64>,
}

/// List your notices
///
/// Replies only you see, from the automations of your servers, newest first, 50 at a time.
/// Each is kept `NOTICES_KEEP_DAYS` days (7 by default), and at most 100 per account. New ones
/// also arrive as the `notice` event on your connections. Requires a bearer token. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/me/notices", operation_id = "list_notices", tag = "Account", params(NoticesQuery), responses((status = 200, description = "A page of your notices", body = NoticePage), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<NoticesQuery>,
) -> Result<Json<NoticePage>, ApiError> {
    let NoticesQuery { before, limit } = q;
    let limit = limit.unwrap_or(PAGE_MAX).clamp(1, PAGE_MAX);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLS} FROM notices WHERE username = $1 AND id < $2 ORDER BY id DESC LIMIT $3"
    )))
    .bind(&user.username)
    .bind(before.unwrap_or(i64::MAX))
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;
    let more = rows.len() as i64 > limit;
    let mut notices = Vec::with_capacity(rows.len());
    for r in rows.iter().take(limit as usize) {
        if let Some(n) = notice_of(r)? {
            notices.push(n);
        }
    }
    let next = more
        .then(|| rows.get(limit as usize - 1).map(|r| r.try_get::<i64, _>(0)))
        .flatten()
        .transpose()?;
    Ok(Json(NoticePage { notices, next }))
}

/// The notices to mark seen.
#[derive(Deserialize, ToSchema)]
pub struct NoticesSeenReq {
    /// Up to 100 of your notice ids; others are passed over.
    pub ids: Vec<i64>,
}

/// Dismiss notices
///
/// Marks your notices `ids` seen: they leave the inbox and the end of their channel. Ids that
/// aren't your notices are passed over. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/me/notices/seen", operation_id = "mark_notices_seen", tag = "Account", request_body = NoticesSeenReq, responses((status = 200, description = "Marked; body `{\"ok\": true}`", body = OkResp), (status = 400, description = "`Too many notices`: more than 100 ids", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn seen(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<NoticesSeenReq>,
) -> Result<Json<OkResp>, ApiError> {
    if req.ids.len() > SEEN_MAX {
        return Err(ApiError::invalid("Too many notices", "ids"));
    }
    if req.ids.is_empty() {
        return Ok(ok());
    }
    let sql = format!(
        "UPDATE notices SET seen = 1 WHERE username = $1 AND id IN ({})",
        crate::api::placeholders(2, req.ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(&user.username);
    for id in &req.ids {
        query = query.bind(*id);
    }
    query.execute(&state.db).await?;
    Ok(ok())
}
