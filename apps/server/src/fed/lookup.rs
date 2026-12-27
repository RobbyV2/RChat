//! Guest invite and directory projections, and recipient-scoped remote profiles.
//! Every image follows the same authorization path as the card that named it.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Response,
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use prost::Message as _;
use rchat_fed::{call::Origin, levels::Service, limits::ranges, pb};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};

use super::{incoming, outgoing, peers};
use crate::{
    api::{
        self, ApiError, ApiErrorBody, Authed, MaybeAuthed, ProfanityTarget, Settings, SettingsExt,
        access::not_found, join_modes::JoinMode, lookup::LookupClass, servers,
    },
    db::{self, Db, User},
    state::AppState,
};

pub(in crate::fed) mod cache;
pub(crate) mod client;
mod protocol;
#[cfg(test)]
mod tests;

pub(super) use protocol::{cold_host, routes as protocol_routes};

const PREVIEW: &str = "/rchat.fed.v1.InvitesService/Preview";
const ICON: &str = "/rchat.fed.v1.InvitesService/Icon";
const GET: &str = "/rchat.fed.v1.ProfilesService/Get";
const AVATAR: &str = "/rchat.fed.v1.ProfilesService/Avatar";
const SEARCH: &str = "/rchat.fed.v1.DirectoryService/Search";
const PAGE: usize = 50;
const MAX_CURSOR: usize = 1024;
const MAX_SECRET: usize = 4096;

/// Only the authenticated handler can attest to reserving all three budgets.
pub(crate) struct PreviewPermit(());

fn enabled(settings: &Settings, service: Service) -> bool {
    match service {
        Service::Invites => settings.fed_invites,
        Service::Profiles => settings.fed_profiles,
        Service::Directory => settings.fed_directory,
        _ => false,
    }
}

fn server_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !matches!(name, "." | "..")
        && name.chars().count() <= api::NAME_MAX
        && !name.contains('\0')
}

fn username(name: &str) -> bool {
    api::names::could_be_username(name) && !name.chars().any(api::names::hidden_char)
}

fn count(n: i64) -> u32 {
    n.clamp(0, i64::from(u32::MAX)) as u32
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/fed/invites/{host}/{server}", get(fed_invite))
        .route("/fed/invites/{host}/{server}/icon", get(fed_icon))
        .route("/fed/profiles/{host}/{username}", get(fed_profile))
        .route("/fed/profiles/{host}/{username}/avatar", get(fed_avatar))
        .route("/fed/directory/{host}", get(fed_directory))
}

/// A guest preview. The icon, when present, is read through this instance.
#[derive(Serialize, ToSchema)]
pub struct FedInvite {
    /// Hostname and optional port of the instance that owns the server.
    pub host: String,
    /// Whether the preview offers an icon through its `/icon` endpoint.
    pub icon: bool,
    /// Remote server details and any guest-visible preview messages.
    #[serde(flatten)]
    pub invite: servers::Invite,
}

/// Preview a server invite on another instance
///
/// Omit the password until the reader explicitly asks to load a protected link.
#[utoipa::path(get, path="/api/v1/fed/invites/{host}/{server}", tag="Invites",
    params(("host"=String,Path,description="Remote instance"),
           ("server"=String,Path,description="Remote server key"),
           ("X-Invite-Password"=Option<String>,Header,description="Percent-encoded password after a reader asks to load the preview")),
    responses((status=200,description="Guest preview",body=FedInvite),
              (status=404,description="Preview unavailable",body=ApiErrorBody),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security((),("bearer"=[])))]
pub(crate) async fn fed_invite(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path((host, server)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<FedInvite>, ApiError> {
    let reader = client::Reader::new(&state, viewer.as_ref(), &host, Service::Invites).await?;
    let preview = reader.preview(&server, &headers).await?;
    Ok(Json(reader.card(preview)))
}

/// Read the icon of a remote invite
///
/// Checks access to the invite again and returns the image identified by the
/// preview. For a protected link, use the same password as for the preview.
#[utoipa::path(get, path="/api/v1/fed/invites/{host}/{server}/icon", tag="Invites",
    params(("host"=String,Path,description="Remote instance"),
           ("server"=String,Path,description="Remote server key"),
           ("X-Invite-Password"=Option<String>,Header,description="The same percent-encoded password as the preview")),
    responses((status=200,description="Checked server icon",content((Vec<u8>="image/png"),(Vec<u8>="image/jpeg"),(Vec<u8>="image/gif"),(Vec<u8>="image/webp"))),
              (status=404,description="Icon unavailable",body=ApiErrorBody)),
    security((),("bearer"=[])))]
pub(crate) async fn fed_icon(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path((host, server)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let reader = client::Reader::new(&state, viewer.as_ref(), &host, Service::Invites).await?;
    let preview = reader.preview(&server, &headers).await?;
    reader.image(&preview.server, &preview.icon_sha256).await
}

/// Profile details the remote instance shares with the requesting site.
#[derive(Serialize, ToSchema)]
pub struct FedProfile {
    /// Account name on the remote instance, without the host suffix.
    pub username: String,
    /// Name to display alongside the qualified address.
    pub display_name: String,
    /// Background color for the generated identicon, if available.
    pub identicon_bg: Option<String>,
    /// Whether an image is available through this profile's `/avatar` endpoint.
    pub avatar: bool,
}

/// Look up a remote profile
///
/// The address must appear in a Letter or report you can access. A hidden
/// profile and an unknown account both return 404.
#[utoipa::path(get, path="/api/v1/fed/profiles/{host}/{username}", tag="Instance",
    params(("host"=String,Path,description="Remote instance"),
           ("username"=String,Path,description="Remote username")),
    responses((status=200,description="Remote profile",body=FedProfile),
              (status=404,description="Profile unavailable",body=ApiErrorBody),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn fed_profile(
    State(state): State<AppState>,
    Authed(viewer): Authed,
    Path((host, name)): Path<(String, String)>,
) -> Result<Json<FedProfile>, ApiError> {
    let reader = client::Reader::new(&state, Some(&viewer), &host, Service::Profiles).await?;
    let profile = reader.profile(&viewer, &name).await?;
    Ok(Json(FedProfile {
        username: profile.username,
        display_name: profile.display_name,
        identicon_bg: api::valid_color(&profile.identicon_bg).then_some(profile.identicon_bg),
        avatar: reader.pictures() && !profile.avatar_sha256.is_empty(),
    }))
}

/// Read a remote profile picture
///
/// Applies the same visibility checks as the profile lookup and returns the
/// picture only if it matches the hash supplied by the remote instance.
#[utoipa::path(get, path="/api/v1/fed/profiles/{host}/{username}/avatar", tag="Instance",
    params(("host"=String,Path,description="Remote instance"),
           ("username"=String,Path,description="Remote username")),
    responses((status=200,description="Checked profile picture",content((Vec<u8>="image/png"),(Vec<u8>="image/jpeg"),(Vec<u8>="image/gif"),(Vec<u8>="image/webp"))),
              (status=404,description="Picture unavailable",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn fed_avatar(
    State(state): State<AppState>,
    Authed(viewer): Authed,
    Path((host, name)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let reader = client::Reader::new(&state, Some(&viewer), &host, Service::Profiles).await?;
    let profile = reader.profile(&viewer, &name).await?;
    reader
        .image(&profile.username, &profile.avatar_sha256)
        .await
}

#[derive(Deserialize, IntoParams)]
pub struct FedDirectoryQuery {
    /// An empty search lists the largest public servers.
    pub q: Option<String>,
    /// The previous page's opaque next cursor.
    pub cursor: Option<String>,
}

/// A public server listed in another instance's directory.
#[derive(Serialize, ToSchema)]
pub struct FedDirectoryEntry {
    /// The server key for an invite preview.
    pub server: String,
    /// Server display name.
    pub name: String,
    /// Public description, empty when missing or filtered by this site.
    pub description: String,
    /// Whether this site can show an icon for the server.
    pub icon: bool,
    /// Total member count reported by the remote instance.
    pub members: u32,
    /// Online member count reported by the remote instance.
    pub online: u32,
}

/// One page of a remote server search.
#[derive(Serialize, ToSchema)]
pub struct FedDirectory {
    /// Up to 50 public servers that pass this site's filters.
    pub servers: Vec<FedDirectoryEntry>,
    /// Pass this value as `cursor` with the same search. Null on the last page.
    pub next: Option<String>,
}

/// Search the public servers on another instance
///
/// Searches a single host's guest-visible directory. Omit `q` to browse the
/// largest servers, then use the returned cursor to request another page.
#[utoipa::path(get, path="/api/v1/fed/directory/{host}", tag="Search",
    params(("host"=String,Path,description="Remote instance"), FedDirectoryQuery),
    responses((status=200,description="At most 50 guest-visible servers",body=FedDirectory),
              (status=400,description="Invalid search or cursor",body=ApiErrorBody),
              (status=404,description="Directory unavailable",body=ApiErrorBody),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security((),("bearer"=[])))]
pub(crate) async fn fed_directory(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path(host): Path<String>,
    Query(query): Query<FedDirectoryQuery>,
) -> Result<Json<FedDirectory>, ApiError> {
    let reader = client::Reader::new(&state, viewer.as_ref(), &host, Service::Directory).await?;
    let text = query.q.unwrap_or_default();
    if text.chars().count() > ranges::QUERY_MAX || text.contains('\0') {
        return Err(ApiError::invalid("Invalid directory search", "q"));
    }
    let cursor = URL_SAFE_NO_PAD
        .decode(query.cursor.unwrap_or_default())
        .ok()
        .filter(|c| c.len() <= MAX_CURSOR)
        .ok_or_else(|| ApiError::invalid("Invalid directory cursor", "cursor"))?;
    Ok(Json(
        reader
            .directory(pb::SearchRequest {
                query: text,
                cursor,
            })
            .await?,
    ))
}
