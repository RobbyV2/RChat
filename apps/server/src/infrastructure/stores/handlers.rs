//! Storage discovery and server-manager settings. Resolving a place precedes
//! reading any of its choices, including why a destination is unavailable.

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use rchat_placement::{Class, Level, Store, decide, offer, refusal_text, text};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::rows::{self, ServerStorage};
use super::{Choice, Policy};
use crate::api::access::grants::ServerManager;
use crate::api::access::{Proof, not_found, resolve_channel, resolve_server};
use crate::api::{self, ApiError, ApiErrorBody, Authed, Settings, SettingsExt};
use crate::state::AppState;
use rchat_wire::MediaPlacement;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/storage/offer", get(storage_offer))
        .route(
            "/servers/{server}/storage",
            get(server_storage).put(put_server_storage),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(
            crate::infrastructure::private,
        ))
}

/// A file type and the optional place where it will be used.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StorageQuery {
    /// File type, for example attachment, voice_message or account_picture.
    #[param(value_type = String)]
    class: Class,
    /// Server name. When a channel is given it must belong to this server.
    server: Option<String>,
    /// Channel id. Its server supplies any additional rules.
    channel: Option<i64>,
    /// Whether the device has a node. This flag alone cannot authorize an outside upload.
    own_node: Option<bool>,
    /// Saved preference for this type. An unavailable preference falls back to a default.
    #[param(value_type = Option<String>)]
    saved: Option<Store>,
}

/// Destinations for one type of file at the selected place.
#[derive(Serialize, ToSchema)]
pub(crate) struct StorageOffer {
    /// Whether site and manager allow a separate, explicitly confirmed IPFS
    /// copy after posting. This never selects IPFS for the upload itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    ipfs_pins: Option<bool>,
    /// The operator permits a separate, consented temporary check of a
    /// live pin with the local calibration provider. Never implies paid storage.
    #[serde(skip_serializing_if = "Option::is_none")]
    filecoin_staging: Option<bool>,
    /// Destination used without a per-upload override, or null when uploads are paused.
    #[schema(value_type = Option<String>)]
    selected: Option<Store>,
    /// Why no default can be selected, if any.
    reason: Option<String>,
    /// All destinations, including disabled choices.
    stores: Vec<StoreOption>,
}

/// A choice in the upload menu.
#[derive(Serialize, ToSchema)]
struct StoreOption {
    /// Destination identifier accepted by the store parameter.
    #[schema(value_type = String)]
    store: Store,
    /// Whether this destination accepts this type here.
    available: bool,
    /// Why the destination cannot be used, or null when available.
    reason: Option<String>,
}

// Do not disclose whether a private server exists or the caller lacks a role.
fn hidden(error: ApiError) -> ApiError {
    match error.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => not_found(),
        _ => error,
    }
}

/// List storage choices for an upload
///
/// Sign in to see destinations and the reasons disabled choices are unavailable.
/// When a place is supplied you must be allowed to view it. The upload checks
/// the rules again using the actual size and encryption level of the file.
#[utoipa::path(get, path = "/api/v1/storage/offer", tag = "Media",
    params(StorageQuery),
    responses(
        (status = 200, description = "Available and disabled destinations", body = StorageOffer),
        (status = 400, description = "Invalid file type, saved store or channel id, or a text-only channel", content((ApiErrorBody = "application/json"), (String = "text/plain"))),
        (status = 401, description = "Sign in to choose storage", body = ApiErrorBody),
        (status = 403, description = "Uploads are disabled", body = ApiErrorBody),
        (status = 404, description = "No such visible place", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn storage_offer(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<StorageQuery>,
) -> Result<Json<StorageOffer>, ApiError> {
    let db = &state.db;
    let attachment = matches!(query.class, Class::Attachment | Class::VoiceMessage);
    let server = match (query.server, query.channel) {
        (name, Some(id)) => {
            let channel = resolve_channel(db, id, Some(&user), &Proof::none())
                .await
                .map_err(hidden)?;
            let server = channel.server().name();
            if name.is_some_and(|name| name.to_lowercase() != server) {
                return Err(not_found());
            }
            if attachment {
                channel
                    .switches(&Settings::cached(db).await)
                    .on::<rchat_settings::features::Attachments>()?;
            }
            Some(server.to_owned())
        }
        (Some(name), None) => {
            let access = resolve_server(db, &name, Some(&user), &Proof::none())
                .await
                .map_err(hidden)?;
            let access = access.entered().map_err(hidden)?;
            if attachment {
                access
                    .switches(&Settings::cached(db).await)
                    .on::<rchat_settings::features::Attachments>()?;
            }
            Some(access.name().to_owned())
        }
        (None, None) => None,
    };
    let max = if attachment {
        api::access_profiles::content::upload(
            &state,
            api::media::Charge::own(&user.username),
            api::media::budget(),
        )
        .await?
        .max
    } else {
        state.limits.upload_bytes()
    };
    let policy = Policy::load(&mut *db.acquire().await?, server.as_deref(), max as u64).await?;
    let ask = policy.ask(
        query.class,
        Level::Plain,
        0,
        Choice {
            saved: query.saved,
            store: None,
        },
    );
    let selection = decide(&ask);
    let stores = offer(&ask)
        .into_iter()
        .map(|(store, result)| {
            let reason = match (store, result) {
                (Store::Own, Err(rchat_placement::Off::NeedsApp))
                    if query.own_node == Some(true) =>
                {
                    Some("This site cannot accept references to your own node yet".to_owned())
                }
                (_, result) => result.err().map(|off| text(store, off)),
            };
            StoreOption {
                store,
                available: reason.is_none(),
                reason,
            }
        })
        .collect();
    let ipfs = (attachment && query.channel.is_some())
        .then(|| super::public::plan(&state, &policy, query.class, Level::Plain, 0).ok())
        .flatten();
    // The offer has no file size. Only a minimum of zero can be met by
    // the original files supported by the sub-MiB pin path.
    let filecoin_staging = match &ipfs {
        Some(placement) => super::tiers::warm::offered(&state, placement, 0)
            .await?
            .then_some(true),
        None => None,
    };
    Ok(Json(StorageOffer {
        ipfs_pins: ipfs.is_some().then_some(true),
        filecoin_staging,
        selected: selection.as_ref().ok().map(|p| p.store()),
        reason: selection.as_ref().err().map(refusal_text),
        stores,
    }))
}

/// Show where a file is stored
///
/// Uses the same access check, guest grants and expiration as downloading
/// the file. The response contains no address, key or storage credentials.
#[utoipa::path(get, path = "/api/v1/media/{id}/where", tag = "Media",
    params(("id" = String, Path, description = "Media id from the upload or message"),
           ("X-Guest-Grant" = Option<String>, Header, description = "Guest grants for password-protected servers")),
    responses(
        (status = 200, description = "The file's current storage and protection", body = MediaPlacement),
        (status = 401, description = "Guests are disabled and no session was provided", body = ApiErrorBody),
        (status = 403, description = "Attachments are disabled", body = ApiErrorBody),
        (status = 404, description = "The file is missing, expired or inaccessible", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security((), ("bearer" = [])))]
pub(crate) async fn media_where(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<MediaPlacement>, ApiError> {
    let db = state.read();
    let user = api::media_cookie::reader(&state, &headers).await?;
    api::require_guest_ok(&db, user.as_ref()).await?;
    let proof = Proof::headers(&headers, &state.limits);
    let grant = api::media::media_view_ok(&db, &proof, &id, user.as_ref()).await?;
    if Settings::cached(&db).await.text_only() {
        return Err(ApiError::off_server(
            StatusCode::FORBIDDEN,
            "Attachments are turned off on this server",
            "uploads",
        ));
    }
    let now = state.clock.unix();
    if grant.is_some_and(|until| until <= now) {
        return Err(api::access::missing(api::access::Missing::Media));
    }
    super::media::read(&db, &id, now).await.map(Json)
}

/// Read a server's storage rules
///
/// Requires Manage server. Classes without a row inherit the site policy.
/// An operator's forced destination takes priority over earlier rules here.
#[utoipa::path(get, path = "/api/v1/servers/{server}/storage", tag = "Servers",
    params(("server" = String, Path, description = "Server name, case-insensitive")),
    responses(
        (status = 200, description = "The server's storage overrides", body = ServerStorage),
        (status = 401, description = "Sign in to manage storage", body = ApiErrorBody),
        (status = 404, description = "No such server you can manage", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn server_storage(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(server): Path<String>,
) -> Result<Json<ServerStorage>, ApiError> {
    let manager = ServerManager::open(&state.db, &server, &user)
        .await
        .map_err(hidden)?;
    let rows = rows::read(&mut *state.db.acquire().await?, manager.access().name()).await?;
    Ok(Json(ServerStorage::from_rows(&rows)))
}

/// Replace a server's storage rules
///
/// Requires Manage server. Send all overrides together. The server can narrow
/// the site's choices and cannot change a destination forced by the site.
/// Replacing the rules affects new uploads and attachments, leaving existing
/// files in place. The change is recorded in the server audit log.
#[utoipa::path(put, path = "/api/v1/servers/{server}/storage", tag = "Servers",
    params(("server" = String, Path, description = "Server name, case-insensitive")),
    request_body = ServerStorage,
    responses(
        (status = 200, description = "The saved overrides", body = ServerStorage),
        (status = 400, description = "A rule is invalid or exceeds the site policy", body = ApiErrorBody),
        (status = 401, description = "Sign in to manage storage", body = ApiErrorBody),
        (status = 404, description = "No such server you can manage", body = ApiErrorBody),
        (status = 413, description = "Storage table over 16 KiB", body = String, content_type = "text/plain"),
        (status = 422, description = "Malformed storage table", body = String, content_type = "text/plain"),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = [])))]
pub(crate) async fn put_server_storage(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(server): Path<String>,
    Json(request): Json<ServerStorage>,
) -> Result<Json<ServerStorage>, ApiError> {
    let manager = ServerManager::open(&state.db, &server, &user)
        .await
        .map_err(hidden)?;
    let mut edit = manager.edit_uploads(&state.db).await.map_err(hidden)?;
    let saved = rows::replace(&mut edit, request).await?;
    edit.commit().await?;
    Ok(Json(saved))
}
