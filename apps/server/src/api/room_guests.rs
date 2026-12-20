//! Guest text in P2P servers published here. The instance keeps the guest's session and pause,
//! as for its own servers; the bridge decides the channel and posts the text in the P2P server
//! under its own identity, naming the guest by id.

use crate::api::SettingsExt as _;
use crate::api::guest_switch::GuestSwitch as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::access::{RoomProof, RoomSend, not_found, resolve_room};
use super::bridge::{Question, Unanswered};
use super::rooms::{DOWN, ID_MAX, RoomMessage, message};
use super::visitors::{self, GuestPlace};
use super::{ApiError, ApiErrorBody, Settings, check_len};
use crate::state::AppState;

/// Guest text in a channel of a published P2P server.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomGuestText {
    /// Non-blank message text, subject to the instance message limit. Not filtered.
    pub content: String,
    /// The id of a message of the channel it answers.
    #[serde(default)]
    pub reply_to: Option<String>,
}

/// A guest's message in a published P2P server and their session there.
#[derive(Serialize, ToSchema)]
pub struct RoomPosted {
    /// The message as the bridge posted it.
    pub message: RoomMessage,
    /// Private credential for this guest in this P2P server. Keep it inside the client.
    pub session: String,
}

/// What the bridge answered to a guest's text.
#[derive(Deserialize)]
#[serde(untagged)]
enum Answer {
    Posted {
        message: Value,
    },
    Refused {
        refused: String,
        #[serde(default)]
        until: Option<i64>,
    },
}

fn channel_ok(channel: &str) -> Result<(), ApiError> {
    match channel.is_empty() || channel.len() > ID_MAX {
        true => Err(not_found()),
        false => Ok(()),
    }
}

/// Posts `content` as the session's guest through the bridge. The session is made or renewed
/// first; a pause the bridge reports is recorded for the session and its address.
pub(crate) async fn send(
    state: &AppState,
    right: RoomSend<'_>,
    channel: &str,
    content: &str,
    reply_to: Option<&str>,
    headers: &HeaderMap,
) -> Result<RoomPosted, ApiError> {
    let db = &state.db;
    let room = right.room();
    channel_ok(channel)?;
    if reply_to.is_some_and(|id| id.is_empty() || id.len() > ID_MAX) {
        return Err(ApiError::invalid("Invalid reply", "reply_to"));
    }
    check_len(content, state.limits.message_max_chars, "Message")?;
    if content.trim().is_empty() {
        return Err(ApiError::invalid("Message is empty", "content"));
    }
    let place = GuestPlace::Room(room.publication());
    place.check_text(db, content).await?;
    super::messages::guest_message_rate(state).await?;
    let addr = visitors::address(db, &place).await?;
    let t = state.clock.unix();
    let mut tx = db.begin().await?;
    let (session, author) = visitors::acquire(db, &mut tx, &place, headers, &addr, t).await?;
    tx.commit().await?;
    let question = Question::Post {
        ch: channel,
        body: content,
        reply: reply_to,
        g: &author,
    };
    let data = match state.bridge.ask(room.room(), question).await {
        Ok(data) => data,
        Err(Unanswered::Down) => return Err(ApiError::unavailable(DOWN, Some(30))),
        Err(Unanswered::Nothing) => return Err(not_found()),
    };
    match serde_json::from_value::<Answer>(data) {
        Ok(Answer::Posted { message: shown }) => Ok(RoomPosted {
            message: message(shown, state.clock.unix())
                .ok_or_else(|| ApiError::unavailable(DOWN, Some(30)))?,
            session,
        }),
        Ok(Answer::Refused { refused, until }) => match (refused.as_str(), until) {
            ("paused", Some(until)) if until > t => {
                let mut tx = db.begin().await?;
                visitors::pause(&mut tx, &place, &author, until).await?;
                tx.commit().await?;
                Err(visitors::paused())
            }
            ("slow", Some(until)) if until > t => {
                Err(ApiError::slowmode((until - t).unsigned_abs()))
            }
            (_, _) => Err(not_found()),
        },
        Err(_) => Err(ApiError::unavailable(DOWN, Some(30))),
    }
}

/// Check a guest's posting pause in a channel of a published P2P server
///
/// A null value permits posting. A returning guest sends X-Guest-Session to check an existing
/// moderator pause. Requires the switches of `GET /api/v1/rooms/{publication}` and
/// `guest_chat_enabled`, and a P2P server that lets guests send; otherwise the same 404.
#[utoipa::path(get, path = "/api/v1/rooms/{publication}/channels/{channel}/guest-messages", operation_id = "room_guest_status", tag = "Servers", params(("publication" = String, Path, description = "The publication's id"), ("channel" = String, Path, description = "The channel's id in the P2P server")), responses((status = 200, description = "Unix time when guest posting resumes, or null", body = Option<i64>), (status = 401, description = "`Guest access is disabled` while guest access is off", body = ApiErrorBody), (status = 404, description = "`Not found`", body = ApiErrorBody)))]
pub(crate) async fn status(
    State(state): State<AppState>,
    Path((publication, channel)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Option<i64>>, ApiError> {
    let db = &state.db;
    let room = resolve_room(db, &publication, None, &RoomProof::None).await?;
    let settings = Settings::cached(db).await;
    let on = settings.guest_chat().ok_or_else(not_found)?;
    let right = room.guest_send(&on)?;
    channel_ok(&channel)?;
    let place = GuestPlace::Room(right.room().publication());
    Ok(Json(
        visitors::paused_until(db, &place, &headers, state.clock.unix()).await?,
    ))
}

/// Post guest text in a channel of a published P2P server
///
/// A first send returns a private session; present it in X-Guest-Session for later sends. The
/// instance's bridge posts the text in the P2P server under its own identity, naming the guest by
/// a 16-character id, and checks the channel, the P2P server's slow mode per guest and its
/// moderators' pauses. The instance filters none of the text. Accounts cannot post here. No
/// files, reactions or edits.
#[utoipa::path(post, path = "/api/v1/rooms/{publication}/channels/{channel}/guest-messages", operation_id = "room_guest_post", tag = "Servers", params(("publication" = String, Path, description = "The publication's id"), ("channel" = String, Path, description = "The channel's id in the P2P server")), request_body = RoomGuestText, responses((status = 200, description = "Message sent", body = RoomPosted), (status = 400, description = "Invalid text or reply", body = ApiErrorBody), (status = 401, description = "Guest session expired, or guest access is off", body = ApiErrorBody), (status = 403, description = "Guest posting paused", body = ApiErrorBody), (status = 404, description = "`Not found`", body = ApiErrorBody), (status = 429, description = "Slow mode, the message rate of the client address or request limit", body = ApiErrorBody), (status = 503, description = "`Try again later`: the bridge is not connected or did not answer in time", body = ApiErrorBody)))]
pub(crate) async fn post(
    State(state): State<AppState>,
    Path((publication, channel)): Path<(String, String)>,
    headers: HeaderMap,
    Json(text): Json<RoomGuestText>,
) -> Result<Json<RoomPosted>, ApiError> {
    if headers.contains_key("authorization") {
        return Err(ApiError::invalid(
            "Use the account message endpoint",
            "authorization",
        ));
    }
    let db = &state.db;
    let room = resolve_room(db, &publication, None, &RoomProof::None).await?;
    let settings = Settings::cached(db).await;
    let on = settings.guest_chat().ok_or_else(not_found)?;
    let right = room.guest_send(&on)?;
    let RoomGuestText { content, reply_to } = text;
    Ok(Json(
        send(
            &state,
            right,
            &channel,
            &content,
            reply_to.as_deref(),
            &headers,
        )
        .await?,
    ))
}
