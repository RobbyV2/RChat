//! Public RSS reads the channel as a guest with no grant. A signed-in
//! account can narrow the items further, never supply private access.

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rchat_perms::masks::{HISTORY, VIEW};
use sqlx::Row;

use super::syndication::Feed;
use crate::api::access::{
    Proof, ResolvedChannel, RoomProof, Via, not_found, resolve_channel, resolve_room,
};
use crate::api::instance::Peer;
use crate::api::{
    ApiError, ApiErrorBody, MaybeAuthed, Message, allowed, blocks, messages, require_guest_ok,
    rooms,
};
use crate::db::messages::{Run, Span, slice};
use crate::db::{ChannelKind, Db, User};
use crate::e2ee::content::Reader;
use crate::state::AppState;

fn plain_text(content: &str) -> String {
    crate::spoilers::parts(content, false)
        .into_iter()
        .map(|(text, hidden)| if hidden { "[spoiler]" } else { text })
        .collect()
}

/// Inheriting a site's default reading policy is not an opt-in to syndication.
/// Frame tickets, passwords, guest grants and account privileges are ignored.
async fn public_channel(db: &Db, id: i64) -> Result<ResolvedChannel, ApiError> {
    require_guest_ok(db, None).await?;
    let channel =
        allowed(resolve_channel(db, id, None, &Proof::none()).await)?.ok_or_else(not_found)?;
    if channel.server().via() != Via::Public
        || channel.server().lite().public_read != Some(true)
        || channel.kind() != ChannelKind::Text
        || channel.sensitive()
        || channel.restricted(db).await?
        || channel.history_floor(db).await?.since().is_some()
    {
        return Err(not_found());
    }
    Ok(channel)
}

async fn excluded_authors(
    db: &Db,
    reader: &User,
    page: &[Message],
) -> Result<HashSet<String>, ApiError> {
    let names = page
        .iter()
        .map(|m| m.author.username.clone())
        .collect::<Vec<_>>();
    let mut excluded = blocks::blockers_among(db, &reader.username, &names).await?;
    excluded.extend(blocks::blocked_names(db, reader).await?);
    Ok(excluded)
}

/// Use the ordinary channel slice and row decoder, without fetching embeds,
/// reactions or quoted text. A guest sees no E2EE envelope even on an encrypted
/// row, so check the stored flag before decoding the page.
async fn recent(
    db: &Db,
    guest: &ResolvedChannel,
    reader: Option<&User>,
) -> Result<Vec<Message>, ApiError> {
    // public_channel already required full guest history. A signed-in reader's
    // own membership may have a stricter history boundary.
    let floor = match reader {
        None => guest.history_floor(db).await?,
        Some(user) => {
            let view = allowed(resolve_channel(db, guest.id(), Some(user), &Proof::none()).await)?
                .ok_or_else(not_found)?;
            view.history_floor(db).await?
        }
    };
    let stream = Run::Channel {
        key: guest.key(),
        notices: false,
    };
    let rows = slice(
        db,
        stream,
        Span::Before,
        i64::MAX,
        &floor,
        crate::api::LIST_PAGE,
    )
    .await?;
    let mut readable = Vec::with_capacity(rows.len());
    for row in rows {
        if row.try_get::<i64, _>("e2ee")? == 0
            && row.try_get::<Option<i64>, _>("expires_at")?.is_none()
            && row.try_get::<Option<i64>, _>("fwd_source_id")?.is_none()
            && row.try_get::<Option<i64>, _>("fwd_created_at")?.is_none()
            && matches!(row.try_get::<String, _>("kind")?.as_str(), "user" | "poll")
        {
            readable.push(row);
        }
    }
    messages::rows_messages(Reader::Viewer(None), db, &readable, messages::Quotes::Skip).await
}

/// Subscribe to a public text channel
///
/// Lists up to 20 eligible messages from the latest guest page. The server
/// must explicitly allow public reading. Sensitive or restricted channels,
/// disappearing posts, forwarded copies and encrypted messages are omitted.
/// The public check runs even for conditional requests. A session cannot
/// extend access. Readers receive plain message text without media or quotes.
#[utoipa::path(get, path = "/api/v1/channels/{id}/messages.rss", tag = "Messages",
    operation_id = "channel_messages_rss",
    params(("id" = i64, Path, description = "Public text channel id")),
    responses((status = 200, description = "RSS 2.0 feed", content_type = "application/rss+xml", body = String),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Unknown or unavailable public channel", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn rss(
    State(state): State<AppState>,
    MaybeAuthed(reader): MaybeAuthed,
    Peer(peer): Peer,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let db = &state.db;
    let channel = public_channel(db, id).await?;
    let page = recent(db, &channel, reader.as_ref()).await?;
    let excluded = match &reader {
        None => HashSet::new(),
        Some(user) => excluded_authors(db, user, &page).await?,
    };

    // A page can include sealed message reads. Recheck public access before
    // returning any bytes, and take the names from that final decision.
    let channel = public_channel(db, id).await?;
    let server = channel.server().lite();
    let origin = state.instance.origin(peer, &headers);
    let path = utf8_percent_encode(&server.name, NON_ALPHANUMERIC);
    let link = format!("{origin}/s/{path}/{id}/");
    let title = format!("#{} on {}", channel.name(), server.display_name);
    let mut feed = Feed::new(&title, &link, &format!("Public messages in {title}"));
    for message in page
        .iter()
        .rev()
        .filter(|m| {
            !m.unreadable
                && m.follow.is_none()
                && !m.content.trim().is_empty()
                && !excluded.contains(&m.author.username)
        })
        .take(20)
    {
        feed.item(
            &format!("rchat:{}:message:{}", state.instance.id, message.id),
            &format!("{link}{}/", message.id),
            &plain_text(&message.content),
            message.created_at,
        );
    }
    Ok(feed.response())
}

/// A publication names the visitor-facing server. Never put the bridge's
/// internal room id, a peer identity, a read key or a frame ticket in a feed.
fn room_channel<'a>(
    view: &'a rooms::RoomView,
    id: &str,
) -> Result<&'a rooms::RoomChannel, ApiError> {
    let mut matches = view.channels.iter().filter(|channel| channel.id == id);
    let channel = matches.next().ok_or_else(not_found)?;
    let required = (VIEW | HISTORY) as i64;
    if matches.next().is_some()
        || channel.kind != "text"
        || channel.sensitive
        || channel.my_perms & required != required
        || matches!(id, "." | "..")
    {
        return Err(not_found());
    }
    Ok(channel)
}

/// Subscribe to a published P2P text channel
///
/// Up to 20 untimed messages from the latest public bridge page, newest first.
/// Requires guest reading and visible history in a non-sensitive text channel.
/// Account privileges, read keys and widget sessions cannot extend access.
/// Conditional requests repeat the same public checks.
#[utoipa::path(get, path = "/api/v1/rooms/{publication}/channels/{channel}/messages.rss", tag = "Servers",
    operation_id = "room_messages_rss",
    params(("publication" = String, Path, description = "The public bridge publication id"),
        ("channel" = String, Path, description = "The text channel id in the P2P server")),
    responses((status = 200, description = "RSS 2.0 feed", content_type = "application/rss+xml", body = String),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Publication or channel unavailable to visitors", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody),
        (status = 503, description = "The bridge did not answer", body = ApiErrorBody)),
    security(()))]
pub(crate) async fn room_rss(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    Path((publication, channel)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let Json(view) = rooms::room_view(
        State(state.clone()),
        MaybeAuthed(None),
        Path(publication.clone()),
    )
    .await?;
    let shown = room_channel(&view, &channel)?;
    let Json(page) = rooms::room_messages(
        State(state.clone()),
        MaybeAuthed(None),
        Path((publication.clone(), channel)),
        Query(rooms::RoomPageQuery { before: None }),
    )
    .await?;
    // Publication or site access can change while the bridge answers.
    resolve_room(&state.db, &publication, None, &RoomProof::None).await?;
    let origin = state.instance.origin(peer, &headers);
    Ok(room_feed(&origin, &state.instance.id, &view, shown, &page))
}

fn room_feed(
    origin: &str,
    instance: &str,
    view: &rooms::RoomView,
    shown: &rooms::RoomChannel,
    page: &rooms::RoomPage,
) -> Response {
    let publication = utf8_percent_encode(&view.id, NON_ALPHANUMERIC);
    let channel = utf8_percent_encode(&shown.id, NON_ALPHANUMERIC);
    let link = format!("{origin}/room/{publication}/{channel}/");
    let title = format!("#{} on {}", shown.name, view.name);
    let mut feed = Feed::new(&title, &link, &format!("Public messages in {title}"));
    for message in page
        .messages
        .iter()
        .rev()
        .filter(|m| m.expires_at.is_none() && !m.content.trim().is_empty())
        .take(20)
    {
        let id = utf8_percent_encode(&message.id, NON_ALPHANUMERIC);
        feed.item(
            &format!("rchat:{instance}:room:{publication}:{channel}:{id}"),
            &format!("{link}#message-{id}"),
            &plain_text(&message.content),
            message.created_at,
        );
    }
    feed.response()
}

#[cfg(test)]
mod room_tests;
