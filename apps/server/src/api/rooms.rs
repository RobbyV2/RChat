use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::rooms::readable_room;
use crate::api::access::{ResolvedRoom, RoomProof, not_found, resolve_room};
use crate::api::bridge::{Question, Unanswered};
use crate::api::{ApiError, ApiErrorBody, MaybeAuthed};
use crate::state::AppState;
use crate::ws::WsEvent;

/// The most channels of a room a visitor is shown, and the most messages of one page.
const CHANNELS_MAX: usize = 500;
pub(crate) const PAGE_MAX: usize = 50;
pub(crate) const NAME_MAX: usize = 100;
const TOPIC_MAX: usize = 1024;
const TEXT_MAX: usize = 16 * 1024;
const QUOTE_MAX: usize = 300;
pub(crate) const ID_MAX: usize = 128;
const CURSOR_MAX: usize = 256;
pub(crate) const DOWN: &str = "Try again later";

pub(crate) fn clip(text: String, max: usize) -> String {
    match text.chars().count() > max {
        true => text.chars().take(max).collect(),
        false => text,
    }
}

/// A channel of a published P2P server as a visitor sees it.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct RoomChannel {
    /// The channel's id in the P2P server.
    pub id: String,
    /// Its name, as the members wrote it. Not filtered.
    pub name: String,
    /// `text` or `voice`.
    pub kind: String,
    /// Its topic; empty without one. Not filtered.
    pub topic: String,
    /// Whether it is marked sensitive: the viewer is asked before it opens.
    pub sensitive: bool,
    /// The timer for new guest posts, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, required = false)]
    pub disappear_seconds: Option<i64>,
    /// What the viewer holds in it, as a permission mask: View channels, Read history when the
    /// P2P server shows visitors what was said before they came, and Send messages when a guest
    /// may write there. In a voice channel: Connect when a guest may join it, and Speak when its
    /// audio is played there.
    pub my_perms: i64,
}

/// A published P2P server as a visitor sees it.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct RoomView {
    /// The publication's id.
    pub id: String,
    /// The P2P server's name, as its members wrote it. Not filtered.
    pub name: String,
    /// Its color as 0xRRGGBB, or null without one.
    pub color: Option<i64>,
    /// How many members it has, or null when it keeps that from visitors.
    pub members: Option<i64>,
    /// The text channels visitors see, and its voice channels while guests may use voice there,
    /// in the P2P server's order, at most 500.
    pub channels: Vec<RoomChannel>,
}

/// Who wrote a message of a published P2P server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RoomAuthor {
    /// Their P2P identity key, or `hook:` and a webhook's id.
    pub id: String,
    /// The name they show in the P2P server. Not filtered.
    pub name: String,
    /// Whether a webhook of the P2P server posted it.
    #[serde(default)]
    pub hook: bool,
    /// Whether a guest posted it through the bridge. `id` is then `guest:` and the guest's id.
    #[serde(default)]
    pub guest: bool,
}

/// The message a message of a published P2P server answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RoomQuote {
    /// The quoted message's id.
    pub id: String,
    /// The name of who wrote it, or null when the bridge does not hold it.
    #[serde(default)]
    pub author: Option<String>,
    /// Its first line, at most 300 characters; null when it was deleted or is not held.
    #[serde(default)]
    pub content: Option<String>,
}

/// A message of a published P2P server as a visitor reads it. The instance passes it on as its
/// bridge shows it and filters nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RoomMessage {
    /// The message's id in the P2P server.
    pub id: String,
    /// Who wrote it.
    pub author: RoomAuthor,
    /// The text, at most 16384 characters.
    pub content: String,
    /// When it was sent, Unix seconds.
    pub created_at: i64,
    /// When a timed post disappears, Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub expires_at: Option<i64>,
    /// When it was last edited, Unix seconds.
    #[serde(default)]
    pub edited_at: Option<i64>,
    /// The message it answers.
    #[serde(default)]
    pub reply_to: Option<RoomQuote>,
}

/// A page of messages of a published P2P server's channel.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct RoomPage {
    /// At most 50 messages, oldest first.
    pub messages: Vec<RoomMessage>,
    /// The `before` of the page of earlier messages; null when there are none.
    pub next: Option<String>,
}

#[derive(Deserialize)]
struct ShownChannel {
    id: String,
    name: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    disappear_seconds: Option<i64>,
    #[serde(default)]
    history: bool,
    #[serde(default)]
    send: bool,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    connect: bool,
    #[serde(default)]
    speak: bool,
}

#[derive(Deserialize)]
struct ShownRoom {
    name: String,
    #[serde(default)]
    color: Option<i64>,
    #[serde(default)]
    members: Option<i64>,
    #[serde(default)]
    channels: Vec<ShownChannel>,
}

#[derive(Deserialize)]
pub(crate) struct ShownPage {
    #[serde(default)]
    pub(crate) messages: Vec<Value>,
    #[serde(default)]
    pub(crate) next: Option<String>,
}

pub(crate) fn message(shown: Value, now: i64) -> Option<RoomMessage> {
    let RoomMessage {
        id,
        author:
            RoomAuthor {
                id: author,
                name,
                hook,
                guest,
            },
        content,
        created_at,
        expires_at,
        edited_at,
        reply_to,
    } = serde_json::from_value(shown).ok()?;
    if expires_at.is_some_and(|at| at <= now || at > now.saturating_add(2_592_000))
        || id.is_empty()
        || id.len() > ID_MAX
        || author.len() > ID_MAX
    {
        return None;
    }
    Some(RoomMessage {
        id,
        author: RoomAuthor {
            id: author,
            name: clip(name, NAME_MAX),
            hook,
            guest,
        },
        content: clip(content, TEXT_MAX),
        created_at,
        expires_at,
        edited_at,
        reply_to: reply_to
            .filter(|quote| !quote.id.is_empty() && quote.id.len() <= ID_MAX)
            .map(
                |RoomQuote {
                     id,
                     author,
                     content,
                 }| RoomQuote {
                    id,
                    author: author.map(|name| clip(name, NAME_MAX)),
                    content: content.map(|text| clip(text, QUOTE_MAX)),
                },
            ),
    })
}

/// What the bridge answered about `room`, or the refusal: 503 while no bridge answers, the
/// uniform 404 for what it shows nothing of.
pub(crate) async fn asked(
    state: &AppState,
    room: &ResolvedRoom,
    question: Question<'_>,
) -> Result<Value, ApiError> {
    match state.bridge.ask(room.room(), question).await {
        Ok(data) => Ok(data),
        Err(Unanswered::Down) => Err(ApiError::unavailable(DOWN, Some(30))),
        Err(Unanswered::Nothing) => Err(not_found()),
    }
}

/// Read a published P2P server
///
/// A P2P server that its members published on this instance and opened to visitors, as someone
/// outside it sees it: its name and the text channels a member without roles would view. The
/// instance's bridge, a member device of the P2P server, answers; the instance filters none of
/// it. Works without a token when guest access is on. Requires the `p2p`, `widget_bridge` and
/// `public_reading` switches of `GET /api/v1/settings`; while one is off, for a publication that
/// does not exist and for a P2P server that does not let visitors read, the answer is the same
/// 404. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/rooms/{publication}", tag = "Servers", params(("publication" = String, Path, description = "The publication's id")), responses((status = 200, description = "The P2P server as a visitor sees it", body = RoomView), (status = 401, description = "`Guest access is disabled` (reason `off_site`, control `guests_enabled`) without a token while guest access is off; an unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "`Try again later`: the bridge is not connected or did not answer in time", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn room_view(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path(publication): Path<String>,
) -> Result<Json<RoomView>, ApiError> {
    let room = resolve_room(
        &state.read(),
        &publication,
        viewer.as_ref(),
        &RoomProof::None,
    )
    .await?;
    let ShownRoom {
        name,
        color,
        members,
        channels,
    } = serde_json::from_value(asked(&state, &room, Question::View).await?)
        .map_err(|_| ApiError::unavailable(DOWN, Some(30)))?;
    Ok(Json(RoomView {
        id: room.publication().to_string(),
        name: clip(name, NAME_MAX),
        color: color.filter(|c| (0..=0xff_ffff).contains(c)),
        members: members.filter(|n| *n >= 0),
        channels: channels
            .into_iter()
            .filter(|c| !c.id.is_empty() && c.id.len() <= ID_MAX)
            .take(CHANNELS_MAX)
            .map(
                |ShownChannel {
                     id,
                     name,
                     topic,
                     sensitive,
                     disappear_seconds,
                     history,
                     send,
                     kind,
                     connect,
                     speak,
                 }| {
                    let (kind, perms) = match kind.as_str() {
                        "voice" => ("voice", room.voice_perms(connect, speak)),
                        _ => ("text", room.channel_perms(history, send)),
                    };
                    RoomChannel {
                        id,
                        name: clip(name, NAME_MAX),
                        kind: kind.to_string(),
                        topic: clip(topic, TOPIC_MAX),
                        sensitive,
                        disappear_seconds: disappear_seconds.filter(|&s| {
                            kind == "text" && s > 0 && super::disappearing::Timer::parse(s).is_ok()
                        }),
                        my_perms: perms as i64,
                    }
                },
            )
            .collect(),
    }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RoomPageQuery {
    /// The `next` of the page after: only earlier messages. At most 256 bytes.
    pub before: Option<String>,
}

/// Read a channel of a published P2P server
///
/// The newest 50 messages of a text channel that visitors see, oldest first, or the 50 before
/// `before`. A channel of a P2P server that shows visitors only what arrives while they look has
/// no earlier messages: the page is empty. Ids are the P2P server's own and the instance reads
/// none of the text. Works without a token when guest access is on. The switches and the 404 of
/// `GET /api/v1/rooms/{publication}` apply; a channel visitors do not see is that 404 too.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/rooms/{publication}/channels/{channel}/messages", tag = "Servers", params(("publication" = String, Path, description = "The publication's id"), ("channel" = String, Path, description = "The channel's id in the P2P server"), RoomPageQuery), responses((status = 200, description = "A page of messages", body = RoomPage), (status = 401, description = "`Guest access is disabled` (reason `off_site`, control `guests_enabled`) without a token while guest access is off; an unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "`Try again later`: the bridge is not connected or did not answer in time", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn room_messages(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path((publication, channel)): Path<(String, String)>,
    Query(RoomPageQuery { before }): Query<RoomPageQuery>,
) -> Result<Json<RoomPage>, ApiError> {
    let room = resolve_room(
        &state.read(),
        &publication,
        viewer.as_ref(),
        &RoomProof::None,
    )
    .await?;
    if channel.is_empty()
        || channel.len() > ID_MAX
        || before.as_ref().is_some_and(|b| b.len() > CURSOR_MAX)
    {
        return Err(not_found());
    }
    let question = Question::Page {
        ch: &channel,
        before: before.as_deref(),
    };
    let ShownPage { messages, next } =
        serde_json::from_value(asked(&state, &room, question).await?)
            .map_err(|_| ApiError::unavailable(DOWN, Some(30)))?;
    Ok(Json(RoomPage {
        messages: messages
            .into_iter()
            .take(PAGE_MAX)
            .filter_map(|m| message(m, state.clock.unix()))
            .collect(),
        next: next.filter(|n| n.len() <= CURSOR_MAX),
    }))
}

/// The event for what the bridge sent about `room` on its own: a message that arrived in a
/// channel, a channel whose messages changed, or the room itself. None while nobody outside
/// reads the room.
pub(crate) async fn pushed(
    state: &AppState,
    room: &str,
    ch: Option<String>,
    kind: &str,
    shown: Option<Value>,
) -> Option<WsEvent> {
    let readable = match readable_room(&state.read(), room).await {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!("published room not read: {e}");
            None
        }
    };
    let publication = match (readable, kind) {
        (Some(room), _) => room.publication().to_string(),
        (None, "updated") => {
            return crate::api::bridge::publication_of(&state.read(), room)
                .await
                .map(|publication| WsEvent::RoomUpdated { publication });
        }
        (None, _) => return None,
    };
    let ch = ch.filter(|c| !c.is_empty() && c.len() <= ID_MAX);
    match (kind, ch) {
        ("updated", _) => Some(WsEvent::RoomUpdated { publication }),
        ("message", Some(channel)) => Some(WsEvent::RoomContent {
            publication,
            channel,
            message: Some(Box::new(message(shown?, state.clock.unix())?)),
        }),
        ("changed", Some(channel)) => Some(WsEvent::RoomContent {
            publication,
            channel,
            message: None,
        }),
        (_, _) => None,
    }
}
