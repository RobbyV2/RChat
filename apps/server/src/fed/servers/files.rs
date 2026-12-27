//! Account-scoped file relay. A media read names the carrying message, so
//! the holder can check the precise channel, history and membership grants.
//! The opaque upload handle begins with the channel's big-endian id. Between
//! chunks the holder appends a nonce and on completion returns the hosted id.
use super::*;
use crate::{
    api::{ApiErrorBody, access::Proof, media},
    crypt::media::MediaKey,
};
use axum::{
    extract::{Query, Request},
    routing::get,
};
use pb::{MediaRequest, MediaResponse, UploadRequest, UploadResponse};
use rchat_settings::features::AssetUploads;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};

mod cache;
mod holder;
#[cfg(test)]
mod tests;
mod upload;

const UPLOAD: &str = "/rchat.fed.v1.ServersService/Upload";
const MEDIA: &str = "/rchat.fed.v1.ServersService/Media";
const BINARY: &str = "application/octet-stream";
const GRANT: i64 = 600;

// Reserve space for the protobuf envelope, including the file name.
fn chunk(state: &AppState) -> usize {
    BODY.min(state.limits.fed_body_kib * 1024)
        .saturating_sub(8192)
        .max(1)
}

pub(super) fn protocol_routes() -> Router<AppState> {
    holder::routes()
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/remote/{host}/media/{id}", get(remote_media))
}

pub(super) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM fed_server_uploads WHERE expires_at<=$1")
        .bind(now)
        .execute(db)
        .await?;
    cache::sweep(db, now).await
}

pub(super) async fn check_attachment(
    state: &AppState,
    server: &str,
    user: &User,
    id: &str,
    channel: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "SELECT 1 FROM fed_server_uploads
        WHERE media=$1 AND actor=$2 AND server=$3 AND channel=$4 AND expires_at>$5",
    )
    .bind(id)
    .bind(&user.username)
    .bind(server)
    .bind(channel)
    .bind(state.clock.unix())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    Ok(())
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RemoteUploadQuery {
    /// Channel that will carry the attachment.
    channel: i64,
}

/// A completed attachment upload on the instance hosting the channel.
#[derive(Serialize, ToSchema)]
pub struct RemoteUpload {
    /// Hosted media id to use in the next send or reply.
    id: String,
}

/// Upload a file to a joined channel on another instance.
///
/// The holder checks upload rights and storage limits. Only this account
/// can attach the returned media id in the specified channel.
#[utoipa::path(post, path = "/api/v1/remote/{host}/media", tag = "Media",
    params(("host" = String, Path, description = "Holder authority"), RemoteUploadQuery),
    request_body(content = Vec<u8>, content_type = "multipart/form-data", description = "A multipart form whose first part is the file"),
    responses((status = 200, description = "Hosted attachment", body = RemoteUpload),
              (status = 400, description = "Missing or invalid multipart file", body = ApiErrorBody),
              (status = 401, description = "Not signed in", body = ApiErrorBody),
              (status = 403, description = "Uploads disabled", body = ApiErrorBody),
              (status = 404, description = "Unavailable channel", body = ApiErrorBody),
              (status = 413, description = "File exceeds the upload limit", body = ApiErrorBody),
              (status = 429, description = "Upload or relay limit reached", body = ApiErrorBody),
              (status = 503, description = "Holder unavailable", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn remote_upload(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(host): Path<String>,
    Query(RemoteUploadQuery { channel }): Query<RemoteUploadQuery>,
    request: Request,
) -> Result<Json<RemoteUpload>, ApiError> {
    let peer = member::check(&state, &user, &host, UPLOAD).await?;
    let host = peer.authority();
    let (server, generation): (String, i64) = sqlx::query_as(
        "SELECT c.server,j.generation FROM fed_joined_channels c
        JOIN fed_joined j ON j.username=c.username AND j.host=c.host AND j.server=c.server
        WHERE c.username=$1 AND c.host=$2 AND c.channel=$3 AND j.state='active'",
    )
    .bind(&user.username)
    .bind(host)
    .bind(channel)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let settings = Settings::cached(&state.db).await;
    let policy = api::access_profiles::policy_in(
        &mut *state.db.acquire().await?,
        &user.username,
        &settings,
        Some(&state.limits),
    )
    .await?;
    if !policy.enabled(rchat_access_policy::Switch::Uploads) {
        return Err(refusal("account_not_allowed", None));
    }
    let max = state
        .limits
        .upload_bytes()
        .min((policy.limit(rchat_access_policy::Limit::Upload) as usize).saturating_mul(1 << 20));
    let slot = media::reading_slot(&state.db, &user.username)?;
    let most = state.limits.upload_body_bytes();
    let held = media::reserve(slot, media::declared_length(request.headers()), most, true).await?;
    let (mut form, watch) = media::form(request, most)
        .await
        .map_err(|_| ApiError::invalid("Invalid file upload", "file"))?;
    let field = media::next_part(&mut form)
        .await
        .map_err(|e| {
            watch.error(
                || media::too_large(max),
                ApiError::invalid(e.to_string(), "file"),
            )
        })?
        .ok_or_else(|| ApiError::invalid("No file provided", "file"))?;
    let name = media::clean_filename(field.file_name().unwrap_or("file"));
    let mime = media::clean_mime(field.content_type().unwrap_or(BINARY));
    let file = media::read_file(field, max, held, &watch).await?;
    let mut handle = channel.to_be_bytes().to_vec();
    let mut start = 0;
    let current = async || {
        member::account(&state, &user).await?;
        if member::active_generation(&state.db, &user, host, &server, Some(channel)).await?
            != generation
        {
            return Err(not_found());
        }
        Ok(())
    };
    current().await?;
    loop {
        let end = (start + chunk(&state)).min(file.data.len());
        let last = end == file.data.len();
        let part = UploadRequest {
            server: server.clone(),
            username: user.username.clone(),
            upload: handle,
            size: file.data.len() as u64,
            offset: start as u64,
            last,
            data: file.data[start..end].to_vec(),
            name: name.clone(),
            mime: mime.clone(),
        };
        let bytes = member::send(&state, &peer, UPLOAD, part.encode_to_vec()).await?;
        current().await?;
        let answer: UploadResponse = pb::decode_ranged(&bytes, BODY).map_err(|_| not_found())?;
        if last {
            let id = String::from_utf8(answer.upload).map_err(|_| not_found())?;
            if answer.media.is_none()
                || id.len() != 32
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(not_found());
            }
            return Ok(Json(RemoteUpload { id }));
        }
        handle = answer.upload;
        if answer.media.is_some()
            || handle.len() != 24
            || !handle.starts_with(&channel.to_be_bytes())
        {
            return Err(not_found());
        }
        start = end;
    }
}

/// Download a file carried by a previously viewed remote message.
///
/// Only members who can still read the carrying message may download its
/// attachment. Files are checked against the holder's digest before use.
#[utoipa::path(get, path = "/api/v1/remote/{host}/media/{id}", tag = "Media",
    params(("host" = String, Path, description = "Holder authority"),
           ("id" = i64, Path, description = "Message that carries the attachment")),
    responses((status = 200, description = "Verified attachment bytes", content_type = "application/octet-stream"),
              (status = 401, description = "Not signed in", body = ApiErrorBody),
              (status = 404, description = "Attachment not available", body = ApiErrorBody),
              (status = 413, description = "File exceeds the relay limit", body = ApiErrorBody),
              (status = 429, description = "Relay limit reached", body = ApiErrorBody),
              (status = 503, description = "Holder unavailable", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn remote_media(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    let peer = member::check(&state, &user, &host, MEDIA).await?;
    if Settings::cached(&state.db).await.text_only() {
        return Err(not_found());
    }
    cache::download(&state, &peer, &user, id).await
}
