//! Locations mentioned in messages are resolved for the reader's membership in each place.
use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::access::{
    Proof, ResolvedChannel, ServerAccess, not_found, resolve_channel, resolve_dm, resolve_message,
    resolve_server,
};
use super::messages::{MessageLocation, charge_location_batch, location_of};
use super::server_about::IconKind;
use super::{ApiError, ApiErrorBody, Authed, MaybeAuthed, require_guest_ok};
use crate::db::{Db, User};
use crate::state::AppState;

/// The place in a hosted message URL. Its claimed room must match the readable message.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkRoom {
    /// A server channel.
    Channel {
        /// Canonical server name from the destination URL.
        server: String,
        /// Numeric channel id.
        channel_id: i64,
    },
    /// A direct conversation.
    Dm {
        /// Numeric direct conversation id.
        dm_id: i64,
    },
}

/// A hosted place named in a message. Peer-to-peer destinations are resolved on the reader's device.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceAddress {
    /// A server.
    Server {
        /// Canonical server name from the destination URL.
        server: String,
    },
    /// A channel in the named server.
    Channel {
        /// Canonical server name from the destination URL.
        server: String,
        /// Numeric channel id.
        channel_id: i64,
    },
    /// A direct conversation the reader participates in.
    Dm {
        /// Numeric direct conversation id.
        dm_id: i64,
    },
    /// A thread rooted at the given message.
    Thread {
        /// Canonical server name from the destination URL.
        server: String,
        /// Numeric channel id.
        channel_id: i64,
        /// Message that started the thread.
        root: i64,
        /// The reader has consented to a preview from this specific sensitive channel.
        #[serde(default)]
        show_sensitive: bool,
    },
    /// A thread rooted in a direct conversation.
    DmThread {
        /// Numeric direct conversation id.
        dm_id: i64,
        /// Message that started the thread.
        root: i64,
    },
    /// A message in the named room and, for a reply, in the indicated thread.
    Message {
        /// The channel or direct conversation in the URL.
        place: LinkRoom,
        /// Numeric target message id.
        id: i64,
        /// Root message id for a thread reply.
        thread_root_id: Option<i64>,
        /// The reader has consented to a preview from this specific sensitive channel.
        #[serde(default)]
        show_sensitive: bool,
    },
}

/// The name and picture of a server the viewer may open.
#[derive(Serialize, ToSchema)]
pub struct LocatedServer {
    /// Canonical name used in its address.
    pub name: String,
    /// Server name as its owner displays it.
    pub display_name: String,
    /// Fallback icon when no picture is present.
    pub icon_kind: IconKind,
    /// Id of the server's uploaded picture, when present.
    pub icon_image: Option<String>,
}

impl From<&ServerAccess> for LocatedServer {
    fn from(access: &ServerAccess) -> Self {
        let s = access.lite();
        Self {
            name: s.name.clone(),
            display_name: s.display_name.clone(),
            icon_kind: s.icon_kind,
            icon_image: s.icon_image.clone(),
        }
    }
}

/// One accessible place. The supplied message preview can also fill the card beneath a message link.
#[derive(Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocatedRoom {
    /// A server without a target channel.
    Server {
        /// The server this viewer can read.
        server: LocatedServer,
    },
    /// A channel and its controlling server. A sensitive channel opens through its viewing prompt.
    Channel {
        /// The server this viewer can read.
        server: LocatedServer,
        /// Numeric channel id.
        channel_id: i64,
        /// Channel name from the readable destination.
        channel_name: String,
        /// The channel requires a viewing choice on the device.
        sensitive: bool,
        /// End-to-end encryption for this channel, as returned by the channel location
        /// endpoint. Link previews and older instances omit it, which means unknown.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[schema(value_type = bool, required = false)]
        e2ee: Option<bool>,
    },
    /// The other participant in a private conversation.
    Dm {
        /// Numeric direct conversation id.
        dm_id: i64,
        /// Username of the other participant.
        username: String,
    },
}

impl LocatedRoom {
    fn channel(c: &ResolvedChannel) -> Self {
        Self::Channel {
            server: LocatedServer::from(c.server()),
            channel_id: c.id(),
            channel_name: c.name().to_owned(),
            sensitive: c.sensitive(),
            e2ee: None,
        }
    }
    fn dm(id: i64, users: &[String], viewer: Option<&User>) -> Result<Self, ApiError> {
        let me = viewer.ok_or_else(not_found)?;
        let other = users
            .iter()
            .find(|name| **name != me.username)
            .or_else(|| users.first())
            .ok_or_else(not_found)?;
        Ok(Self::Dm {
            dm_id: id,
            username: other.clone(),
        })
    }
}

/// Names always come from the resolved destination.
#[derive(Serialize, ToSchema)]
pub struct PlaceLocation {
    /// The server, channel or direct conversation.
    pub room: LocatedRoom,
    /// A message preview for a message or thread link. A sensitive channel omits its preview until the caller requests it after consent. For a thread the preview is its root.
    pub message: Option<MessageLocation>,
}

async fn lookup(
    db: &Db,
    viewer: Option<&User>,
    proof: &Proof<'_>,
    address: PlaceAddress,
) -> Result<PlaceLocation, ApiError> {
    if let Some(viewer) = viewer {
        let dm = matches!(
            &address,
            PlaceAddress::Dm { .. }
                | PlaceAddress::DmThread { .. }
                | PlaceAddress::Message {
                    place: LinkRoom::Dm { .. },
                    ..
                }
        );
        viewer.principal.require(
            "place_locations",
            crate::api::oauth::narrow::place(dm, false),
        )?;
    }
    let (room, message) = match address {
        PlaceAddress::Server { server } => {
            let access = resolve_server(db, &server, viewer, proof).await?;
            (
                LocatedRoom::Server {
                    server: LocatedServer::from(&access),
                },
                None,
            )
        }
        PlaceAddress::Channel { server, channel_id } => {
            let ch = resolve_channel(db, channel_id, viewer, proof).await?;
            if ch.server().name() != server {
                return Err(not_found());
            }
            (LocatedRoom::channel(&ch), None)
        }
        PlaceAddress::Dm { dm_id } => {
            let dm = resolve_dm(db, dm_id, viewer.ok_or_else(not_found)?).await?;
            (LocatedRoom::dm(dm_id, dm.users(), viewer)?, None)
        }
        PlaceAddress::Thread {
            server,
            channel_id,
            root,
            show_sensitive,
        } => {
            let m = resolve_message(db, root, viewer, proof).await?;
            let ch = m.thread_channel()?;
            if ch.id() != channel_id || ch.server().name() != server {
                return Err(not_found());
            }
            (
                LocatedRoom::channel(ch),
                if !ch.sensitive() || show_sensitive {
                    Some(location_of(db, m.scope(), None).await?)
                } else {
                    None
                },
            )
        }
        PlaceAddress::DmThread { dm_id, root } => {
            let m = resolve_message(db, root, viewer, proof).await?;
            let super::access::ThreadHome::Dm { id, users } = m.thread_home()? else {
                return Err(not_found());
            };
            if id != dm_id {
                return Err(not_found());
            }
            (
                LocatedRoom::dm(id, users, viewer)?,
                Some(location_of(db, m.scope(), None).await?),
            )
        }
        PlaceAddress::Message {
            place,
            id,
            thread_root_id,
            show_sensitive,
        } => {
            let m = resolve_message(db, id, viewer, proof).await?;
            let scope = m.scope();
            // Earlier DM message links omitted the thread root even for replies.
            let implicit_dm_root = matches!(place, LinkRoom::Dm { .. }) && thread_root_id.is_none();
            if scope.thread_root_id() != thread_root_id && !implicit_dm_root {
                return Err(not_found());
            }
            let room = match place {
                LinkRoom::Channel { server, channel_id } => {
                    let ch = m.channel().ok_or_else(not_found)?;
                    if ch.id() != channel_id || ch.server().name() != server {
                        return Err(not_found());
                    }
                    LocatedRoom::channel(ch)
                }
                LinkRoom::Dm { dm_id } if scope.dm_id() == Some(dm_id) => {
                    LocatedRoom::dm(dm_id, scope.dm_users().ok_or_else(not_found)?, viewer)?
                }
                LinkRoom::Dm { .. } => return Err(not_found()),
            };
            let include = !matches!(
                &room,
                LocatedRoom::Channel {
                    sensitive: true,
                    ..
                }
            ) || show_sensitive;
            (
                room,
                if include {
                    Some(location_of(db, scope, None).await?)
                } else {
                    None
                },
            )
        }
    };
    Ok(PlaceLocation { room, message })
}

fn hide_refusal(error: ApiError) -> ApiError {
    if error.status().is_client_error() {
        not_found()
    } else {
        error
    }
}

/// Locate places mentioned in a message
///
/// Resolves up to ten destinations for the current account or guest. Each result has the same position
/// as its input. Unreadable, missing and mismatched places give the same null entry. Instance powers
/// do not reveal a link a plain member could not read. Shares the message-location batch budget.
#[utoipa::path(post, path = "/api/v1/places/locations", tag = "Messages", request_body = Vec<PlaceAddress>, responses((status = 200, description = "Readable places, with null for every inaccessible place", body = Vec<Option<PlaceLocation>>), (status = 400, description = "The list exceeds ten places", body = ApiErrorBody), (status = 401, description = "Guest access is disabled", body = ApiErrorBody), (status = 429, description = "Too many lookup batches", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn place_locations(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Json(targets): Json<Vec<PlaceAddress>>,
) -> Result<Json<Vec<Option<PlaceLocation>>>, ApiError> {
    let db = &state.db;
    let viewer = viewer.as_ref().map(User::plain);
    require_guest_ok(db, viewer.as_ref()).await?;
    if targets.len() > 10 {
        return Err(ApiError::invalid("Too many places", "places"));
    }
    charge_location_batch(&state, viewer.as_ref())?;
    let proof = Proof::headers(&headers, &state.limits);
    let mut places = Vec::with_capacity(targets.len());
    for target in targets {
        match lookup(db, viewer.as_ref(), &proof, target).await {
            Ok(found) => places.push(Some(found)),
            Err(e) if e.status().is_client_error() => places.push(None),
            Err(e) => return Err(e),
        }
    }
    Ok(Json(places))
}

/// A channel name typed after a hash in the composer.
#[derive(Deserialize, ToSchema)]
pub struct ChannelLinkQuery {
    /// Part of the channel or server name; an empty string shows the first channels.
    pub query: String,
    /// The current hosted server, shown first when accessible.
    pub current: Option<String>,
    /// Servers visited by a guest. Members search all their joined servers.
    #[serde(default)]
    pub servers: Vec<String>,
}

/// One visible channel whose ordinary link can be inserted into a message.
#[derive(Serialize, ToSchema)]
pub struct ChannelLink {
    /// Canonical server name used in the channel URL.
    pub server: String,
    /// Display name of the server, used to distinguish channels with the same name.
    pub server_name: String,
    /// Id of the destination channel in this site.
    pub channel_id: i64,
    /// Display name of the channel.
    pub name: String,
    /// Channel type, such as `text` or `voice`.
    pub kind: String,
    /// Whether opening the channel requires the viewer's sensitive-content choice.
    pub sensitive: bool,
    /// The querying account owns this server.
    pub own: bool,
}

/// Suggest channel links
///
/// Returns up to ten channels this reader can link, with the current server first. Site staff
/// use their ordinary membership. Guests search only their listed, readable servers.
#[utoipa::path(post, path = "/api/v1/places/channels", tag = "Channels", operation_id = "suggest_channel_links", request_body = ChannelLinkQuery, responses((status = 200, description = "Visible channels in display order", body = Vec<ChannelLink>), (status = 400, description = "Invalid query", body = ApiErrorBody), (status = 401, description = "Guest access is disabled", body = ApiErrorBody), (status = 429, description = "Too many requests", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn suggest_channel_links(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Json(query): Json<ChannelLinkQuery>,
) -> Result<Json<Vec<ChannelLink>>, ApiError> {
    let db = &state.db;
    require_guest_ok(db, viewer.as_ref()).await?;
    let proof = Proof::headers(&headers, &state.limits);
    Ok(Json(
        super::messages::channel_links(db, viewer.as_ref(), &proof, query).await?,
    ))
}

/// A direct conversation to find by its partner's name.
#[derive(Deserialize, ToSchema)]
pub struct DmLinkQuery {
    /// Part of the partner's username or display name, up to 100 characters.
    pub query: String,
}

/// An open direct conversation matching a name typed in the place picker.
#[derive(Serialize, ToSchema)]
pub struct DmLink {
    /// Id of the direct conversation in this site.
    pub dm_id: i64,
    /// Account name of the other participant, or your account for a conversation with yourself.
    pub username: String,
    /// Display name of that participant.
    pub display_name: String,
}

/// Suggest direct message links
///
/// Finds up to ten open direct conversations of the signed-in account, including ones beyond
/// the first page of its DM list. Blocked partners and accounts being deleted are omitted.
#[utoipa::path(post, path = "/api/v1/places/dms", tag = "Direct messages", operation_id = "suggest_dm_links", request_body = DmLinkQuery, responses((status = 200, description = "Matching direct conversations", body = Vec<DmLink>), (status = 400, description = "Invalid query", body = ApiErrorBody), (status = 401, description = "Sign in required", body = ApiErrorBody), (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn suggest_dm_links(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(query): Json<DmLinkQuery>,
) -> Result<Json<Vec<DmLink>>, ApiError> {
    super::check_len(&query.query, 100, "Query")?;
    if query.query.contains('\0') {
        return Err(ApiError::invalid(
            "Search text must not contain NUL",
            "query",
        ));
    }
    let db = &state.db;
    let pattern = super::admin::like_pattern(query.query.trim(), false);
    let matches = crate::db::dms::link_matches(db, &user.username, &pattern).await?;
    Ok(Json(
        matches
            .into_iter()
            .map(|(dm_id, username, display_name)| DmLink {
                dm_id,
                username,
                display_name,
            })
            .collect(),
    ))
}

/// Locate a readable channel
///
/// Returns the channel's own name and its server's name and picture. Missing channels and channels
/// outside the reader's ordinary membership have identical responses.
#[utoipa::path(get, path = "/api/v1/channels/{id}/location", tag = "Channels", params(("id" = i64, Path, description = "Channel id")), responses((status = 200, description = "Where the channel is", body = LocatedRoom), (status = 401, description = "Guest access is disabled", body = ApiErrorBody), (status = 404, description = "Missing or unreadable channel", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn channel_location(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<LocatedRoom>, ApiError> {
    let db = &state.db;
    let viewer = viewer.as_ref().map(User::plain);
    require_guest_ok(db, viewer.as_ref()).await?;
    let ch = resolve_channel(
        db,
        id,
        viewer.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await
    .map_err(hide_refusal)?;
    let mut location = LocatedRoom::channel(&ch);
    if let LocatedRoom::Channel { e2ee, .. } = &mut location {
        let encrypted = sqlx::query("SELECT 1 FROM e2ee_spaces WHERE server=$1 AND state='on'")
            .bind(ch.server().name())
            .fetch_optional(db)
            .await?
            .is_some();
        *e2ee = Some(encrypted);
    }
    Ok(Json(location))
}

/// Locate a readable server
///
/// Uses the reader's membership or guest access. A private server's display name and picture
/// are returned only when the reader can open it. Missing and unreadable servers give the same 404.
#[utoipa::path(get, path = "/api/v1/servers/{name}/location", tag = "Servers", params(("name" = String, Path, description = "Canonical server name")), responses((status = 200, description = "The readable server", body = LocatedRoom), (status = 401, description = "Guest access is disabled", body = ApiErrorBody), (status = 404, description = "Missing or unreadable server", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn server_location(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<LocatedRoom>, ApiError> {
    let db = &state.db;
    let viewer = viewer.as_ref().map(User::plain);
    require_guest_ok(db, viewer.as_ref()).await?;
    let access = resolve_server(
        db,
        &name,
        viewer.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await
    .map_err(hide_refusal)?;
    Ok(Json(LocatedRoom::Server {
        server: LocatedServer::from(&access),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{add_member, each_db_keyed, mem_user};
    use serde_json::json;

    #[tokio::test]
    async fn direct_link_matches_only_open_conversations_of_the_reader() {
        for (state, temp) in crate::api::test_util::each_db("dm_link_choices").await {
            let db = &state.db;
            for name in ["ann", "bob", "cy", "dee"] {
                crate::db::NewUser::plain(name).add(db).await;
            }
            sqlx::query("UPDATE users SET display_name='Alpine Voice' WHERE username='bob'")
                .execute(db)
                .await
                .expect("display name");
            sqlx::query(
                "INSERT INTO dms(user_a,user_b) VALUES('ann','bob'),('ann','cy'),('bob','dee')",
            )
            .execute(db)
            .await
            .expect("conversations");
            let find = async |who: &str, text: &str| {
                let Json(matches) = suggest_dm_links(
                    State(state.clone()),
                    Authed(mem_user(who, false)),
                    Json(DmLinkQuery {
                        query: text.to_string(),
                    }),
                )
                .await
                .expect("matching DMs");
                matches.into_iter().map(|m| m.username).collect::<Vec<_>>()
            };
            assert_eq!(find("ann", "LPINE").await, ["bob"]);
            assert!(find("cy", "bob").await.is_empty());
            assert!(find("ann", "%").await.is_empty());
            sqlx::query("UPDATE dms SET closed_a=1 WHERE user_a='ann' AND user_b='bob'")
                .execute(db)
                .await
                .expect("closed for Ann");
            assert!(find("ann", "bob").await.is_empty());
            assert_eq!(find("bob", "ann").await, ["ann"]);
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('bob','ann',1)")
                .execute(db)
                .await
                .expect("blocked partner");
            assert!(find("bob", "ann").await.is_empty());
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn link_choices_and_previews_follow_current_membership_when_the_reader_lags() {
        use crate::api::test_util::{done, temp_state};
        let (primary, one) = temp_state("link_primary").await;
        let (reader, two) = temp_state("link_reader").await;
        for state in [&primary, &reader] {
            for name in ["ann", "bob"] {
                crate::db::NewUser::plain(name).add(&state.db).await;
            }
        }
        let dm: i64 =
            sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('ann','bob') RETURNING id")
                .fetch_one(&reader.db)
                .await
                .expect("reader conversation");
        let state = primary.with_reader(reader.db.clone());
        let ann = mem_user("ann", false);
        let Json(found) = suggest_dm_links(
            State(state.clone()),
            Authed(ann.clone()),
            Json(DmLinkQuery {
                query: "bob".into(),
            }),
        )
        .await
        .expect("direct suggestions");
        assert!(found.is_empty());
        let Json(rows) = place_locations(
            State(state.clone()),
            MaybeAuthed(Some(ann)),
            HeaderMap::new(),
            Json(vec![PlaceAddress::Dm { dm_id: dm }]),
        )
        .await
        .expect("link preview");
        assert!(matches!(rows.as_slice(), [None]));
        done(state, one).await;
        done(reader, two).await;
    }

    fn addresses(server: &str, channel: i64, dm: i64, message: i64) -> Vec<PlaceAddress> {
        serde_json::from_value(json!([
            {"kind":"server","server":server},
            {"kind":"channel","server":server,"channel_id":channel},
            {"kind":"thread","server":server,"channel_id":channel,"root":message},
            {"kind":"message","place":{"kind":"channel","server":server,"channel_id":channel},"id":message,"show_sensitive":true},
            {"kind":"dm","dm_id":dm},
            {"kind":"channel","server":"wrong","channel_id":channel},
            {"kind":"message","place":{"kind":"dm","dm_id":dm},"id":message},
            {"kind":"message","place":{"kind":"channel","server":server,"channel_id":channel},"id":message,"thread_root_id":message}
        ])).expect("places")
    }

    #[tokio::test]
    async fn only_members_see_private_names_and_the_requested_room_must_match() {
        for (state, temp) in each_db_keyed("place_link_locations").await {
            let db = &state.db;
            for name in ["alice", "bob", "outsider"] {
                crate::db::NewUser::plain(name).add(db).await;
            }
            sqlx::query("INSERT INTO servers(name,display_name,creator,password_hash,created_at) VALUES('club','The Club','alice','private',0)").execute(db).await.expect("server");
            add_member(db, "club", "alice", 1, 0, 0).await;
            add_member(db, "club", "bob", 0, 0, 0).await;
            let ch:i64=sqlx::query_scalar("INSERT INTO channels(server,name,sensitive,created_at) VALUES('club','plans',1,0) RETURNING id").fetch_one(db).await.expect("channel");
            let dm: i64 = sqlx::query_scalar(
                "INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id",
            )
            .fetch_one(db)
            .await
            .expect("dm");
            let mid:i64=sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'bob','Title from the message',1) RETURNING id").bind(ch).fetch_one(db).await.expect("message");
            let dmid:i64=sqlx::query_scalar("INSERT INTO messages(dm_id,author,content,created_at) VALUES($1,'bob','Private message',1) RETURNING id").bind(dm).fetch_one(db).await.expect("direct message");
            let reply: i64 = sqlx::query_scalar(
                "INSERT INTO messages(dm_id,thread_root_id,author,content,created_at) VALUES($1,$2,'bob','DM reply',2) RETURNING id",
            ).bind(dm).bind(dmid).fetch_one(db).await.expect("direct reply");
            let notebook: i64 = sqlx::query_scalar(
                "INSERT INTO dms(user_a,user_b) VALUES('alice','alice') RETURNING id",
            )
            .fetch_one(db)
            .await
            .expect("self DM");
            for (user, allowed) in [
                (mem_user("alice", false), true),
                (mem_user("outsider", true), false),
            ] {
                let Json(rows) = place_locations(
                    State(state.clone()),
                    MaybeAuthed(Some(user.clone())),
                    HeaderMap::new(),
                    Json(addresses("club", ch, dm, mid)),
                )
                .await
                .expect("batch");
                let shown: Vec<bool> = rows.iter().map(Option::is_some).collect();
                assert_eq!(
                    shown,
                    [
                        allowed, allowed, allowed, allowed, allowed, false, false, false
                    ]
                );
                if allowed {
                    for encrypted in [false, true] {
                        if encrypted {
                            sqlx::query("INSERT INTO e2ee_spaces(id,server,generation,state,created_by,created_at,updated_at) VALUES('club-space','club',1,'on','alice',0,0)")
                                .execute(db).await.expect("encrypted server");
                        }
                        let Json(channel) = channel_location(
                            State(state.clone()),
                            MaybeAuthed(Some(user.clone())),
                            HeaderMap::new(),
                            Path(ch),
                        )
                        .await
                        .expect("readable channel");
                        assert!(
                            matches!(channel, LocatedRoom::Channel { e2ee: Some(on), .. } if on == encrypted)
                        );
                    }
                    assert!(rows[2].as_ref().expect("thread").message.is_none());
                    let item = rows[3].as_ref().expect("readable message");
                    assert!(
                        matches!(&item.room,LocatedRoom::Channel{server,channel_name,sensitive:true,..} if server.display_name=="The Club" && channel_name=="plans")
                    );
                    assert_eq!(
                        item.message.as_ref().expect("preview").content,
                        "Title from the message"
                    );
                    assert!(
                        matches!(&rows[4].as_ref().expect("DM").room,LocatedRoom::Dm{username,..} if username=="bob")
                    );
                } else {
                    for id in [ch, 999999] {
                        let err = channel_location(
                            State(state.clone()),
                            MaybeAuthed(Some(user.clone())),
                            HeaderMap::new(),
                            Path(id),
                        )
                        .await
                        .err()
                        .expect("denial");
                        assert_eq!(
                            (err.status().as_u16(), err.error(), err.reason().is_none()),
                            (404, "Not found", true)
                        );
                    }
                    for name in ["club", "missing-server"] {
                        let err = server_location(
                            State(state.clone()),
                            MaybeAuthed(Some(user.clone())),
                            HeaderMap::new(),
                            Path(name.to_owned()),
                        )
                        .await
                        .err()
                        .expect("denial");
                        assert_eq!(
                            (err.status().as_u16(), err.error(), err.reason().is_none()),
                            (404, "Not found", true)
                        );
                    }
                }
                let reply_at = |dm_id, thread_root_id| PlaceAddress::Message {
                    place: LinkRoom::Dm { dm_id },
                    id: reply,
                    thread_root_id,
                    show_sensitive: false,
                };
                let Json(threads) = place_locations(
                    State(state.clone()),
                    MaybeAuthed(Some(user.clone())),
                    HeaderMap::new(),
                    Json(vec![
                        PlaceAddress::DmThread {
                            dm_id: dm,
                            root: dmid,
                        },
                        PlaceAddress::DmThread {
                            dm_id: dm,
                            root: mid,
                        },
                        PlaceAddress::DmThread {
                            dm_id: dm,
                            root: reply,
                        },
                        reply_at(dm, None),
                        reply_at(dm, Some(dmid)),
                        reply_at(dm, Some(mid)),
                        reply_at(notebook, None),
                        PlaceAddress::Dm { dm_id: notebook },
                    ]),
                )
                .await
                .expect("DM places");
                assert_eq!(
                    threads.iter().map(Option::is_some).collect::<Vec<_>>(),
                    [
                        allowed, false, false, allowed, allowed, false, false, allowed
                    ],
                );
                if allowed {
                    let self_dm = &threads[7].as_ref().expect("self DM").room;
                    assert!(
                        matches!(self_dm, LocatedRoom::Dm { username,.. } if username == "alice")
                    );
                    assert_eq!(
                        threads[0]
                            .as_ref()
                            .and_then(|p| p.message.as_ref())
                            .expect("thread")
                            .id,
                        dmid
                    );
                }
                let addr = PlaceAddress::Message {
                    place: LinkRoom::Dm { dm_id: dm },
                    id: dmid,
                    show_sensitive: false,
                    thread_root_id: None,
                };
                let Json(rows) = place_locations(
                    State(state.clone()),
                    MaybeAuthed(Some(user)),
                    HeaderMap::new(),
                    Json(vec![addr]),
                )
                .await
                .expect("dm");
                assert_eq!(rows[0].is_some(), allowed);
            }
            let denied = vec![0; 11]
                .into_iter()
                .map(|_| PlaceAddress::Dm { dm_id: 1 })
                .collect();
            assert_eq!(
                place_locations(
                    State(state.clone()),
                    MaybeAuthed(Some(mem_user("alice", false))),
                    HeaderMap::new(),
                    Json(denied)
                )
                .await
                .err()
                .expect("cap")
                .status()
                .as_u16(),
                400
            );
            temp.done(state).await;
        }
    }
}
