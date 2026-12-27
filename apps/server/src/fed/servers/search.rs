//! Search belongs to one visible channel. The relay chooses the place and
//! the hosted search handler supplies admission, history and cursor semantics.
use super::*;
use crate::api::{
    ApiErrorBody, MaybeAuthed, Message, Paged,
    access::Proof,
    messages::{self, SearchResult},
};
use axum::{
    extract::{Query, RawQuery},
    http::Uri,
};
use rchat_fed::limits::relay::QUERY;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[cfg(test)]
mod tests;

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct RemoteSearchQuery {
    /// Nonblank text to find in this channel, including its thread replies.
    q: String,
    /// Use the previous page's cursor with the same channel and search text.
    cursor: Option<String>,
}

/// A page of matches in a single channel on the hosting instance.
#[derive(Serialize, ToSchema)]
pub struct RemoteSearchPage {
    /// Newest matches first, at most 25. Message and channel IDs belong to the holder.
    items: Vec<SearchResult>,
    /// Opaque continuation, including on a short page. Null at the end.
    next: Option<String>,
}

impl RemoteSearchQuery {
    fn parse(raw: &str) -> Result<Self, ApiError> {
        let invalid = || ApiError::invalid("Invalid channel search", "q");
        if raw.len() > QUERY || raw.contains('#') {
            return Err(invalid());
        }
        let uri = format!("/?{raw}").parse::<Uri>().map_err(|_| invalid())?;
        let Query(query) = Query::<Self>::try_from_uri(&uri).map_err(|_| invalid())?;
        if query.q.trim().is_empty() || query.q.contains('\0') {
            return Err(invalid());
        }
        if query.cursor.as_deref().is_some_and(|s| !valid_cursor(s)) {
            return Err(ApiError::invalid("Invalid search cursor", "cursor"));
        }
        Ok(query)
    }

    // Never concatenate the peer's query with a server or channel constraint.
    // Both constraints come from relay::target, including on continuation pages.
    fn encode(&self, place: Option<(&str, i64)>) -> String {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("q", self.q.trim());
        if let Some(cursor) = &self.cursor {
            form.append_pair("cursor", cursor);
        }
        if let Some((server, channel)) = place {
            form.append_pair("server", server);
            form.append_pair("channel_id", &channel.to_string());
        }
        form.finish()
    }
}

fn valid_cursor(text: &str) -> bool {
    !text.is_empty() && text.len() <= QUERY && text.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Search a joined remote channel
///
/// Use a visible channel ID from the joined server. The hosting instance checks
/// the member's current permissions, search limits and readable history.
#[utoipa::path(get,path="/api/v1/remote/{host}/channels/{id}/search",tag="Search",
    params(("host"=String,Path,description="Holder host and optional port"),
           ("id"=i64,Path,description="Channel ID on the holder"), RemoteSearchQuery),
    responses((status=200,description="Matching channel messages",body=RemoteSearchPage),
              (status=400,description="Invalid search text or cursor",body=ApiErrorBody),
              (status=403,description="Search is off for this place",body=ApiErrorBody),
              (status=404,description="Channel or search unavailable",body=ApiErrorBody),
              (status=429,description="Search or relay limit reached",body=ApiErrorBody),
              (status=503,description="Search or holder unavailable",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn remote_search(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let query = RemoteSearchQuery::parse(raw.as_deref().unwrap_or_default())?;
    member::relay(
        state,
        user,
        host,
        relay::Operation::Search,
        member::Place::Channel(id),
        Some(query.encode(None)),
        Bytes::new(),
    )
    .await
}

fn in_channel(message: &Message, id: i64) -> bool {
    message.id > 0
        && message.channel_id == Some(id)
        && message.dm_id.is_none()
        && message
            .thread_root_id
            .is_none_or(|root| root > 0 && root < message.id)
        && matches!(message.kind.as_str(), "user" | "poll")
        && !message.unreadable
        && message.e2ee.is_none()
        && message.annotations.is_empty()
        && !message.annotations_more
}

/// The verified actor comes from the signed call. The channel has already
/// passed the holder's membership gate. Search may queue, so check again
/// against the writer before returning anything to another instance.
pub(super) async fn run(
    State(state): State<AppState>,
    user: User,
    server: &str,
    id: i64,
    query: &str,
) -> Result<Response, ApiError> {
    let raw = RemoteSearchQuery::parse(query)?.encode(Some((server, id)));
    let Paged(mut items, next) = Box::pin(messages::search(
        State(state.clone()),
        MaybeAuthed(Some(user.clone())),
        HeaderMap::new(),
        RawQuery(Some(raw)),
    ))
    .await?;
    let db = &state.db;
    let channel = access::resolve_channel(db, id, Some(&user), &Proof::none()).await?;
    if channel.server().member()?.name() != server
        || channel.server().joined().waits()
        || !matches!(
            channel.kind(),
            db::ChannelKind::Text | db::ChannelKind::Forum
        )
        || !known_member(db, server, &user.username).await?
    {
        return Err(not_found());
    }
    let origin = user
        .username
        .rsplit_once('@')
        .and_then(|(_, host)| peers::origin(host))
        .ok_or_else(not_found)?;
    permitted(db, &origin, CALL, Dir::In).await?;
    membership(&mut *db.acquire().await?, server, &origin)
        .await?
        .check(
            &origin,
            state.limits.fed_remote_members_per_server,
            0,
            Status::Member,
        )
        .map_err(|_| not_found())?;
    channel
        .switches(&Settings::cached(db).await)
        .on::<rchat_settings::features::MessageSearch>()?;
    let since = channel.history_floor(db).await?.since();
    let now = state.clock.unix();
    items.retain(|hit| {
        let m = &hit.message;
        hit.server == server
            && in_channel(m, id)
            && m.expires_at.is_none_or(|end| end > now)
            && since.is_none_or(|floor| m.created_at >= floor)
    });
    // A rejoin or revoked history right can move the floor while the search
    // is running. A reply newer than the floor can still have an older root.
    if let Some(floor) = since {
        let mut roots = std::collections::BTreeSet::new();
        for root in items.iter().filter_map(|hit| hit.message.thread_root_id) {
            if !roots.insert(root) {
                continue;
            }
            let parent = access::resolve_message(db, root, Some(&user), &Proof::none()).await?;
            if parent.scope().channel_id() != Some(id) || parent.scope().created_at() < floor {
                return Err(not_found());
            }
        }
    }
    Ok(Json(RemoteSearchPage { items, next }).into_response())
}

/// At the account's instance, reject a mismatched page in its entirety.
/// A search hit alone does not grant access to a file or to message actions.
pub(super) fn validate_reply(server: &str, channel: i64, body: &[u8]) -> Result<(), ApiError> {
    #[derive(Deserialize)]
    struct Page {
        items: Vec<Hit>,
        next: Option<String>,
    }
    #[derive(Deserialize)]
    struct Hit {
        server: String,
        message: Message,
    }
    let bad = || refusal("unreachable", None);
    let page: Page = serde_json::from_slice(body).map_err(|_| bad())?;
    if page.items.len() > 25
        || page
            .next
            .as_deref()
            .is_some_and(|cursor| !valid_cursor(cursor))
        || page
            .items
            .iter()
            .any(|hit| hit.server != server || !in_channel(&hit.message, channel))
    {
        return Err(bad());
    }
    Ok(())
}
