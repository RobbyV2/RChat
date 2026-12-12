//! Timers belong to senders and channels. A deadline belongs to a single accepted message.

use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::MethodRouter;
use sqlx::{AnyConnection, Row};

use super::{ApiError, AppState, MediaRef, access::not_found};
use crate::crypt::body::Scope;
use crate::db::MediaKind;

pub(super) const PLACEHOLDER: &str = "Disappearing message";

/// A history response can mix temporary and permanent posts. Prevent a browser
/// or proxy from replaying the page after any of its deadlines have passed.
pub(super) fn history(route: MethodRouter<AppState>) -> MethodRouter<AppState> {
    async fn protect(mut response: Response) -> Response {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        response
    }
    route.layer(axum::middleware::map_response(protect))
}

#[derive(Clone, Copy)]
pub(crate) struct Timer(i64);

impl Timer {
    pub(crate) fn parse(seconds: i64) -> Result<Self, ApiError> {
        if seconds == 0
            || u32::try_from(seconds).is_ok_and(|t| rchat_e2ee::ephemeral::TIMERS.contains(&t))
        {
            Ok(Self(seconds))
        } else {
            Err(ApiError::invalid(
                "Pick a timer from the list",
                "disappear_seconds",
            ))
        }
    }

    pub(crate) fn seconds(self) -> i64 {
        self.0
    }
}

/// Attaching an upload and carrying a reference to somebody else's upload have
/// different retention effects. Only an original can claim the stored bytes.
pub(super) enum Attachment<'a> {
    Original(&'a mut MediaRef),
    Shared(&'a mut MediaRef),
}

/// The only way a new post gets its deadline. Bound the attachment in the same
/// transaction, before the post can be returned, broadcast or indexed.
pub(super) async fn accepted(
    conn: &mut AnyConnection,
    scope: Scope,
    thread: Option<i64>,
    author: &str,
    dm_timer: Option<u32>,
    at: i64,
    media: Option<Attachment<'_>>,
) -> Result<Option<i64>, ApiError> {
    let end = deadline(conn, scope, thread, author, dm_timer, at).await?;
    if let (Some(until), Some(media)) = (end, media) {
        let file = match media {
            Attachment::Original(file) if file.kind == MediaKind::Server => {
                let rows = sqlx::query(
                    "UPDATE media SET disappear_at = $1 WHERE id = $2 AND disappear_at IS NULL",
                )
                .bind(until)
                .bind(&file.id)
                .execute(conn)
                .await?
                .rows_affected();
                if rows != 1 {
                    return Err(not_found());
                }
                file
            }
            Attachment::Original(file) | Attachment::Shared(file) => file,
        };
        bound(file, end);
    }
    Ok(end)
}

/// Read all applicable rules in one snapshot of the message write. An account's rank and
/// permission overrides do not exempt it. A reply cannot outlive the thread it belongs to.
async fn deadline(
    conn: &mut AnyConnection,
    scope: Scope,
    thread: Option<i64>,
    author: &str,
    dm_timer: Option<u32>,
    at: i64,
) -> Result<Option<i64>, ApiError> {
    let channel = match scope {
        Scope::Channel(id) => id,
        Scope::Dm(dm) => {
            let timer = dm_timer.map(|t| at.saturating_add(i64::from(t)));
            let Some(root) = thread else {
                return Ok(timer);
            };
            let cap: Option<i64> = sqlx::query_scalar(
                "SELECT expires_at FROM messages WHERE id = $1 AND dm_id = $2
                 AND thread_root_id IS NULL AND (expires_at IS NULL OR expires_at > $3)",
            )
            .bind(root)
            .bind(dm)
            .bind(at)
            .fetch_optional(conn)
            .await?
            .ok_or_else(not_found)?;
            return Ok(timer.into_iter().chain(cap).min());
        }
    };
    let row = sqlx::query(
        "SELECT c.disappear_seconds,
         (SELECT MIN(r.disappear_seconds) FROM user_roles ur
          JOIN roles r ON r.server = ur.server AND r.id = ur.role_id
          WHERE ur.server = c.server AND ur.username = $2 AND r.disappear_seconds > 0),
         root.expires_at
         FROM channels c LEFT JOIN messages root ON root.id = $3 AND root.channel_id = c.id
         WHERE c.id = $1 AND (CAST($3 AS BIGINT) IS NULL OR (root.id IS NOT NULL AND root.thread_root_id IS NULL))",
    )
    .bind(channel)
    .bind(author)
    .bind(thread)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    let own: i64 = row.try_get(0)?;
    let role: Option<i64> = row.try_get(1)?;
    let root: Option<i64> = row.try_get(2)?;
    if root.is_some_and(|end| end <= at) {
        return Err(not_found());
    }
    Ok([Some(own), role]
        .into_iter()
        .flatten()
        .filter(|&t| t > 0)
        .map(|t| at.saturating_add(t))
        .chain(root)
        .min())
}

pub(super) fn bound(file: &mut MediaRef, at: Option<i64>) {
    file.expires_at = file.expires_at.into_iter().chain(at).min();
}

#[cfg(test)]
mod tests;
