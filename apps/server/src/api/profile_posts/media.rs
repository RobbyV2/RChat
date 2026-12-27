//! One short-lived attachment per post. Its private upload stays in the
//! ordinary media store, with the same budget, encryption and expiry sweep.
//! A revision selects a still, stream or poster. It never authorizes a read.

mod attachment;
mod captions;
mod probe;
use crate::api::social_policy;
use attachment::{Asset, Description, STREAM_MAX};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, header};
use axum::response::Response;
use rchat_access_policy::{Limit, Switch};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use tokio::sync::Semaphore;
use utoipa::{IntoParams, ToSchema};

use super::{ProfileAccess, ProfilePost, ProfilePostQuery, check_profile, profile, store};
use crate::api::access::{not_found, switches::Switches};
use crate::api::access_profiles::{self, content};
use crate::api::media::{self as uploads, MEDIA_TTL_SECS};
use crate::api::{
    ApiError, ApiErrorBody, ProfanityTarget, Settings, SettingsExt, media_cookie, messages,
    placeholders, preview_images::IMAGE_MAX, require_guest_ok, seal,
};
use crate::db::{self, User};
use crate::infrastructure::stores;
use crate::state::AppState;

/// A profile post's current still. Fetch it with the post link and revision.
#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct ProfilePostImage {
    /// Opaque version, changed on every replacement. This is not an upload id.
    revision: String,
    /// Width of the rendered still in pixels.
    width: i64,
    /// Height of the rendered still in pixels.
    height: i64,
    /// Verified content type, image/png or image/jpeg.
    mime: String,
    /// Unix seconds when the upload expires.
    expires_at: i64,
    /// Author-provided text alternative for this image.
    #[serde(skip_serializing_if = "Option::is_none")]
    alt: Option<String>,
}

/// A profile attachment. A revision is opaque and never grants access.
#[derive(Serialize, ToSchema)]
pub struct ProfilePostMedia {
    /// Either video or audio.
    pub(crate) kind: String,
    /// Opaque value required to fetch this version of the attachment.
    pub(crate) revision: String,
    /// Verified media type of the stream.
    pub(crate) mime: String,
    /// Width in pixels for video, zero for audio.
    pub(crate) width: i64,
    /// Height in pixels for video, zero for audio.
    pub(crate) height: i64,
    /// Playback time in milliseconds.
    pub(crate) duration_ms: i64,
    /// Length of the stream in bytes.
    pub(crate) size: i64,
    /// Unix time in seconds when this attachment expires.
    pub(crate) expires_at: i64,
    /// Author-provided text alternative for this stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) alt: Option<String>,
    /// Plain WebVTT cues.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) captions: Option<String>,
    /// Optional still for video. Fetch it with its own revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) poster: Option<ProfilePostImage>,
}

/// A reader must name the attachment version shown alongside the post.
#[derive(Deserialize, IntoParams)]
pub struct ImageQuery {
    /// The current revision of an image, stream or poster from the post.
    revision: String,
    /// Optional profile context, as on the account card.
    server: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::invalid(
        "Choose an unused JPEG, PNG or WebP upload of up to 5 MiB",
        "image_upload",
    )
}

// Hold the permit through the actual decode even if the requester disconnects.
static DECODING: Semaphore = Semaphore::const_new(2);

async fn render(response: Response, size: i64) -> Result<rchat_avatar::PostImage, ApiError> {
    let permit = tokio::time::timeout(Duration::from_secs(5), DECODING.acquire())
        .await
        .map_err(|_| crate::api::budget::slow_down())?
        .map_err(ApiError::internal)?;
    let body = tokio::time::timeout(
        Duration::from_secs(15),
        to_bytes(response.into_body(), IMAGE_MAX),
    )
    .await
    .map_err(|_| invalid())?
    .map_err(|_| invalid())?;
    if body.len() as i64 != size {
        return Err(invalid());
    }
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        rchat_avatar::post_image(&body).map_err(|_| invalid())
    })
    .await
    .map_err(ApiError::internal)?
}

/// Only fresh ordinary uploads can move to a profile. Recheck after acquiring
/// the same file lock used by messages, forwards and letter attachments.
const FRESH: &str = "SELECT m.size, m.uploaded_at, m.filename, m.seal_key, m.name_sealed
    FROM media m WHERE m.id=$1 AND m.uploader=$2 AND m.uploaded_at>$3
    AND m.size>0 AND m.size<=$4 AND m.disappear_at IS NULL AND m.ttl IS NULL
    AND m.charged_server IS NULL AND m.charged_to IS NULL AND m.kept_by IS NULL AND m.e2ee=0
    AND NOT EXISTS(SELECT 1 FROM media_placement WHERE media_id=m.id AND class<>'attachment')
    AND NOT EXISTS(SELECT 1 FROM messages WHERE media_id=m.id AND media_kind='server')
    AND NOT EXISTS(SELECT 1 FROM scheduled_messages WHERE media_id=m.id)
    AND NOT EXISTS(SELECT 1 FROM letter_files WHERE media_id=m.id)
    AND NOT EXISTS(SELECT 1 FROM fed_server_uploads WHERE media=m.id)";

pub(super) struct Prepared {
    main: Asset,
    poster: Option<Asset>,
    details: Description,
}

pub(super) async fn prepare(
    state: &AppState,
    me: &User,
    image: Option<String>,
    media: Option<String>,
    alt: Option<String>,
    captions: Option<String>,
    poster: Option<String>,
) -> Result<Option<Prepared>, ApiError> {
    let stream = media.is_some();
    if image.is_some() && stream || !stream && (poster.is_some() || captions.is_some()) {
        return Err(attachment::invalid_stream());
    }
    let Some(upload) = media.or(image) else {
        if alt.is_some() {
            return Err(ApiError::invalid(
                "Choose an attachment for the description",
                "media_alt",
            ));
        }
        return Ok(None);
    };
    if poster.as_ref() == Some(&upload) {
        return Err(invalid());
    }
    let alt = alt.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    if alt
        .as_ref()
        .is_some_and(|s| s.chars().count() > 1000 || s.chars().any(|c| c.is_control() && c != '\n'))
    {
        return Err(ApiError::invalid(
            "Use up to 1000 characters for the description",
            "media_alt",
        ));
    }
    let policy = social_policy::load(state, Some(me)).await?;
    if !policy.profile_posts
        || !policy.post_media
        || stream && !policy.post_video && !policy.post_audio
    {
        return Err(ApiError::profile_off(
            "Attachments are disabled for this account",
            "post_media",
        ));
    }
    let charge = uploads::Charge::own(&me.username);
    let rules = content::upload(state, charge, uploads::budget()).await?;
    messages::server_files(&Switches::site(&rules.settings))?;
    uploads::check_budget(&state.db, charge, 0, rules.budget, state.clock.unix()).await?;
    let main = attachment::asset(state, me, upload, rules.max, stream).await?;
    if !attachment::allowed(&policy, main.kind) {
        return Err(ApiError::profile_off(
            "This attachment type is disabled for this account",
            "post_media",
        ));
    }
    let poster = match poster {
        Some(id) if main.kind == "video" => {
            Some(attachment::asset(state, me, id, rules.max, false).await?)
        }
        Some(_) => {
            return Err(ApiError::invalid(
                "Only videos accept posters",
                "poster_upload",
            ));
        }
        None => None,
    };
    let captions = captions
        .as_deref()
        .map(|text| captions::parse(text, main.duration_ms))
        .transpose()?;
    let details = Description {
        alt,
        captions,
        poster: poster.as_ref().map(|p| p.image(None)),
    };
    Ok(Some(Prepared {
        main,
        poster,
        details,
    }))
}

pub(super) async fn remove(conn: &mut AnyConnection, uid: i64, post: i64) -> Result<(), ApiError> {
    let mut removed: Vec<String> = sqlx::query_scalar(
        "DELETE FROM profile_post_media WHERE post_id=$1
         AND EXISTS(SELECT 1 FROM profile_posts WHERE id=$1 AND author_uid=$2)
         RETURNING media_id",
    )
    .bind(post)
    .bind(uid)
    .fetch_all(&mut *conn)
    .await?;
    if let Some(row) = sqlx::query(
        "DELETE FROM profile_post_av WHERE id=$1
         AND EXISTS(SELECT 1 FROM profile_posts WHERE id=$1 AND author_uid=$2)
         RETURNING media_id,poster_id",
    )
    .bind(post)
    .bind(uid)
    .fetch_optional(&mut *conn)
    .await?
    {
        removed.push(row.try_get("media_id")?);
        removed.extend(row.try_get::<Option<String>, _>("poster_id")?);
    }
    removed.sort_unstable();
    removed.dedup();
    for id in removed {
        sqlx::query("UPDATE media SET disappear_at=0 WHERE id=$1 AND disappear_at IS NOT NULL")
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Recheck authority while holding the writer's lock. Claim both uploads in
/// a single transaction and schedule any remote sealing only after commit.
pub(super) async fn apply(
    state: &AppState,
    conn: &mut AnyConnection,
    me: &User,
    post: &mut ProfilePost,
    change: Option<Prepared>,
    remove_image: bool,
    settings: &Settings,
) -> Result<Vec<String>, ApiError> {
    if remove_image || change.is_some() {
        remove(conn, me.uid, post.id).await?;
    }
    let Some(Prepared {
        main,
        poster,
        details,
    }) = change
    else {
        if !remove_image && post.edited_at.is_some() && !settings.text_only() {
            fill_on(
                &state.db,
                conn,
                state.clock.unix(),
                std::slice::from_mut(post),
            )
            .await?;
            let policy = social_policy::author_in(conn, &me.username).await?;
            strip(post, &policy);
        }
        return Ok(vec![]);
    };
    let rights = social_policy::author_in(conn, &me.username).await?;
    if !attachment::allowed(&rights, main.kind) {
        return Err(ApiError::profile_off(
            "This attachment type is disabled",
            "post_media",
        ));
    }
    let mut later = Vec::new();
    let mut assets = vec![&main];
    assets.extend(poster.iter());
    assets.sort_unstable_by(|a, b| a.upload.cmp(&b.upload));
    for asset in assets {
        if let Some(id) = claim(state, conn, me, asset, &details, settings).await? {
            later.push(id);
        }
    }
    if main.kind == "image" {
        sqlx::query("INSERT INTO profile_post_media(post_id,media_id,revision,preview_width,preview_height,mime)
                 VALUES($1,$2,$3,$4,$5,$6)")
            .bind(post.id).bind(&main.upload).bind(&main.revision).bind(main.width).bind(main.height).bind(&main.mime)
            .execute(&mut *conn).await?;
        post.image = Some(main.image(details.alt.clone()));
    }
    if main.kind != "image" || details.alt.is_some() {
        attachment::save(state, conn, post.id, &main, poster.as_ref(), &details).await?;
    }
    if main.kind != "image" {
        post.media = Some(ProfilePostMedia {
            kind: main.kind.into(),
            revision: main.revision,
            mime: main.mime,
            width: main.width,
            height: main.height,
            duration_ms: main.duration_ms,
            size: main.size,
            expires_at: main.expires_at,
            alt: details.alt,
            captions: details.captions,
            poster: details.poster,
        });
    }
    Ok(later)
}

async fn claim(
    state: &AppState,
    conn: &mut AnyConnection,
    me: &User,
    asset: &Asset,
    details: &Description,
    settings: &Settings,
) -> Result<Option<String>, ApiError> {
    let upload = asset.upload.as_str();
    let max = if asset.kind == "image" {
        IMAGE_MAX
    } else {
        STREAM_MAX
    };
    let db = &state.db;
    let sqlite = db::is_sqlite(db);
    if db::media::lock_forward(conn, sqlite, upload)
        .await?
        .flatten()
        .as_deref()
        != Some(me.username.as_str())
    {
        return Err(invalid());
    }
    let policy =
        access_profiles::policy_in(conn, &me.username, settings, Some(&state.limits)).await?;
    let mut current = *settings;
    current.asset_uploads = policy.enabled(Switch::Uploads);
    current.profanity_filter = policy.enabled(Switch::ProfanityFilter);
    messages::server_files(&Switches::site(&current))?;
    let limit = (policy.limit(Limit::Upload) as usize).saturating_mul(1 << 20);
    let row = sqlx::query(FRESH)
        .bind(upload)
        .bind(&me.username)
        .bind(state.clock.unix() - MEDIA_TTL_SECS)
        .bind(max.min(limit).min(state.limits.upload_bytes()) as i64)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(invalid)?;
    if row.try_get::<i64, _>("size")? != asset.size
        || row
            .try_get::<i64, _>("uploaded_at")?
            .saturating_add(MEDIA_TTL_SECS)
            != asset.expires_at
    {
        return Err(invalid());
    }
    let record: Option<Vec<u8>> = row.try_get("name_sealed")?;
    let facts = uploads::sealed::facts_on(
        db,
        conn,
        upload,
        row.try_get("filename")?,
        row.try_get("seal_key")?,
        record.as_deref(),
    )
    .await?;
    current.check_profanity(ProfanityTarget::FileNames, &facts.name)?;
    for text in [details.alt.as_deref(), details.captions.as_deref()]
        .into_iter()
        .flatten()
    {
        current.check_profanity(ProfanityTarget::Messages, text)?;
    }
    stores::at_send(conn, None, upload).await?;
    // A bound deadline closes both the uploader-only download path and all
    // other attachment paths. Keep the original account charge and expiry.
    let changed = sqlx::query(
        "UPDATE media SET disappear_at=$1 WHERE id=$2 AND uploader=$3 AND disappear_at IS NULL",
    )
    .bind(asset.expires_at)
    .bind(upload)
    .bind(&me.username)
    .execute(&mut *conn)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(invalid());
    }
    let floors = seal::copy_place(conn, sqlite, seal::Source::Site).await?;
    if floors.floor().is_some() {
        uploads::sealed::seal_file_on(db, conn, upload).await
    } else {
        Ok(None)
    }
}

/// Load the current attachment set once per page. Callers apply both
/// viewer and author restrictions before returning any metadata.
pub(super) async fn fill(state: &AppState, posts: &mut [ProfilePost]) -> Result<(), ApiError> {
    for post in posts.iter_mut() {
        post.image = None;
        post.media = None;
    }
    if posts.is_empty() || Settings::cached(&state.db).await.text_only() {
        return Ok(());
    }
    fill_on(
        &state.db,
        &mut *state.db.acquire().await?,
        state.clock.unix(),
        posts,
    )
    .await
}

pub(super) fn strip(post: &mut ProfilePost, policy: &social_policy::SocialPolicy) {
    if !attachment::allowed(policy, "image") {
        post.image = None;
    }
    if post
        .media
        .as_ref()
        .is_some_and(|m| !attachment::allowed(policy, &m.kind))
    {
        post.media = None;
    }
}

async fn fill_on(
    db: &db::Db,
    conn: &mut AnyConnection,
    now: i64,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    let sql = format!(
        "SELECT p.post_id,p.revision,p.preview_width,p.preview_height,p.mime,m.disappear_at
         FROM profile_post_media p JOIN media m ON m.id=p.media_id
         WHERE m.disappear_at>$1 AND m.e2ee=0 AND p.post_id IN ({})",
        placeholders(2, posts.len()),
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(now);
    for post in posts.iter() {
        query = query.bind(post.id);
    }
    for row in query.fetch_all(&mut *conn).await? {
        let id: i64 = row.try_get("post_id")?;
        if let Some(post) = posts.iter_mut().find(|p| p.id == id) {
            post.image = Some(ProfilePostImage {
                revision: row.try_get("revision")?,
                width: row.try_get("preview_width")?,
                height: row.try_get("preview_height")?,
                mime: row.try_get("mime")?,
                expires_at: row.try_get("disappear_at")?,
                alt: None,
            });
        }
    }
    attachment::fill(db, conn, now, posts).await
}

/// Only this module can construct a reader for the private upload.
pub(in crate::api) struct VisibleImage {
    upload: String,
    expires_at: i64,
    size: i64,
    mime: Option<String>,
}

impl VisibleImage {
    pub(in crate::api) fn upload(&self) -> &str {
        &self.upload
    }
    pub(in crate::api) fn expires_at(&self) -> i64 {
        self.expires_at
    }
}

async fn visible(
    state: &AppState,
    access: &ProfileAccess,
    id: i64,
    revision: &str,
) -> Result<VisibleImage, ApiError> {
    if revision.len() != 32
        || !revision.bytes().all(|b| b.is_ascii_hexdigit())
        || Settings::cached(&state.db).await.text_only()
    {
        return Err(not_found());
    }
    let page = store::page(&state.db, access, &ProfilePostQuery::default(), Some(id)).await?;
    if page.posts.is_empty() {
        return Err(not_found());
    }
    let author = &access.author_policy;
    let reader = &access.reader_policy;
    if access.viewer_uid.is_none()
        && !(reader.guest_posts && author.guest_posts && author.public_posts)
    {
        return Err(not_found());
    }
    let row=sqlx::query(
        "SELECT p.media_id,m.disappear_at,m.size,'image' AS kind,NULL AS stream_mime
         FROM profile_post_media p JOIN media m ON m.id=p.media_id
         WHERE p.post_id=$1 AND p.revision=$2 AND m.disappear_at>$3 AND m.e2ee=0 AND m.size BETWEEN 1 AND $4
         UNION ALL
         SELECT a.media_id,m.disappear_at,m.size,a.kind,a.mime FROM profile_post_av a JOIN media m ON m.id=a.media_id
         WHERE a.id=$1 AND a.revision=$2 AND a.kind IN ('audio','video') AND m.disappear_at>$3 AND m.e2ee=0 AND m.size BETWEEN 1 AND $5
         UNION ALL
         SELECT a.poster_id,p.disappear_at,p.size,a.kind,NULL FROM profile_post_av a
         JOIN media m ON m.id=a.media_id JOIN media p ON p.id=a.poster_id
         WHERE a.id=$1 AND a.poster_revision=$2 AND a.kind='video' AND m.disappear_at>$3
           AND p.disappear_at>$3 AND p.e2ee=0 AND m.e2ee=0 AND p.size BETWEEN 1 AND $4")
        .bind(id).bind(revision).bind(state.clock.unix()).bind(IMAGE_MAX as i64).bind(STREAM_MAX as i64)
        .fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let kind: String = row.try_get("kind")?;
    if !attachment::allowed(author, &kind) || !attachment::allowed(reader, &kind) {
        return Err(not_found());
    }
    let mime: Option<String> = row.try_get("stream_mime")?;
    if mime.as_deref().is_some_and(|m| {
        !matches!(
            m,
            "video/mp4" | "video/webm" | "audio/mpeg" | "audio/webm" | "audio/mp4"
        )
    }) {
        return Err(not_found());
    }
    Ok(VisibleImage {
        upload: row.try_get(0)?,
        expires_at: row.try_get(1)?,
        size: row.try_get(2)?,
        mime,
    })
}

/// The caller separately checks opt-in for publishing this item to the remote service.
pub(crate) async fn public_attachment(
    state: &AppState,
    post: &ProfilePost,
) -> Result<Option<(String, String, Option<String>)>, ApiError> {
    if !matches!(post.audience, super::ProfilePostAudience::Public) {
        return Ok(None);
    }
    let Some(mut fresh) = super::publication(state, &post.author.username, post.id).await? else {
        return Ok(None);
    };
    if fresh.edited_at != post.edited_at {
        return Ok(None);
    }
    let author = social_policy::author(state, &post.author.username).await?;
    let guest = social_policy::load(state, None).await?;
    if !(author.public_posts
        && author.guest_posts
        && guest.guest_posts
        && author.post_media
        && guest.post_media)
    {
        return Ok(None);
    }
    fill(state, std::slice::from_mut(&mut fresh)).await?;
    strip(&mut fresh, &author);
    strip(&mut fresh, &guest);
    if let Some(media) = fresh.media {
        return Ok(Some((media.revision, media.mime, media.alt)));
    }
    Ok(fresh
        .image
        .map(|image| (image.revision, image.mime, image.alt)))
}

// Copy only the public range response metadata. The ordinary download's
// filename, cache validator and private upload id never reach a profile reader.
async fn streaming(
    state: &AppState,
    grant: &VisibleImage,
    mime: &str,
    method: Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let range = headers.get(header::RANGE).cloned();
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, uploads::MEDIA_CSP)
        .header(header::CACHE_CONTROL, "private, no-store");
    if let Some(header) = &range
        && (headers.get_all(header::RANGE).iter().count() != 1
            || matches!(
                uploads::wanted_range(header.to_str().ok(), grant.size as u64),
                uploads::Wanted::Whole | uploads::Wanted::Unsatisfiable
            ))
    {
        return builder
            .status(axum::http::StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{}", grant.size))
            .header(header::CONTENT_LENGTH, 0)
            .body(Body::empty())
            .map_err(ApiError::internal);
    }
    let response = uploads::download_post_stream(state, grant, method.clone(), range).await?;
    builder = builder.status(response.status());
    for name in [header::CONTENT_LENGTH, header::CONTENT_RANGE] {
        if let Some(value) = response.headers().get(&name) {
            builder = builder.header(name, value);
        }
    }
    if response.status() == axum::http::StatusCode::OK
        && !response.headers().contains_key(header::CONTENT_LENGTH)
    {
        builder = builder.header(header::CONTENT_LENGTH, grant.size);
    }
    builder
        .body(if method == Method::HEAD {
            Body::empty()
        } else {
            response.into_body()
        })
        .map_err(ApiError::internal)
}

/// Read a profile post attachment
///
/// Checks the same profile, audience and block rules as opening the post. The
/// current revision is required. Stills are re-encoded. Audio and video support one byte range.
/// Responses are private and must not be stored, including conditional requests.
#[utoipa::path(get, path = "/api/v1/users/{username}/posts/{id}/media", tag = "Users",
    operation_id = "profile_posts_media",
    params(("username" = String, Path, description = "Author's account name"),
        ("id" = i64, Path, description = "Post id"), ImageQuery,
        ("Range" = Option<String>, Header, description = "One audio or video byte range"),
        ("X-Guest-Grant" = Option<String>, Header, description = "Guest grants as on the account card"),
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Verified attachment", content((Vec<u8> = "image/jpeg"), (Vec<u8> = "image/png"), (Vec<u8> = "video/mp4"), (Vec<u8> = "video/webm"), (Vec<u8> = "audio/mp4"), (Vec<u8> = "audio/webm"), (Vec<u8> = "audio/mpeg"))),
        (status = 206, description = "A single audio or video byte range", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 416, description = "Invalid or unsatisfiable byte range"),
        (status = 400, description = "Missing revision", content_type = "text/plain", body = String),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Missing, expired or inaccessible image or post", body = ApiErrorBody),
        (status = 429, description = "Too many image requests or profile lookups", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn get_media(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Path((username, id)): Path<(String, i64)>,
    Query(query): Query<ImageQuery>,
) -> Result<Response, ApiError> {
    let viewer = media_cookie::reader(&state, &headers).await?;
    let context = Some((&headers, query.server.as_deref()));
    let access = profile(&state, viewer.as_ref(), &username, context).await?;
    let grant = visible(&state, &access, id, &query.revision).await?;
    let response = if let Some(mime) = grant.mime.as_deref() {
        streaming(&state, &grant, mime, method, &headers).await?
    } else {
        let response = uploads::download_post_image(&state, &grant).await?;
        let still = render(response, grant.size).await?;
        Response::builder()
            .header(header::CONTENT_TYPE, still.mime.as_str())
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CONTENT_SECURITY_POLICY, uploads::MEDIA_CSP)
            .header(header::CACHE_CONTROL, "private, no-store")
            .body(Body::from(still.data))
            .map_err(ApiError::internal)?
    };
    // An object store fetch and decode can span a removal or access change.
    let current = media_cookie::reader(&state, &headers).await?;
    if current.as_ref().map(|u| u.uid) != access.viewer_uid {
        return Err(not_found());
    }
    require_guest_ok(&state.db, current.as_ref()).await?;
    let access = check_profile(&state, current.as_ref(), &username, context).await?;
    let fresh = visible(&state, &access, id, &query.revision).await?;
    if fresh.upload != grant.upload
        || fresh.expires_at != grant.expires_at
        || grant.expires_at <= state.clock.unix()
    {
        return Err(not_found());
    }
    Ok(response)
}

/// Site-wide sealing also covers files outside message history. Ordinary
/// full-site unsealing and key rotation already walk the media table.
pub(crate) async fn seal_existing(state: &AppState) -> Result<(), ApiError> {
    let db = &state.db;
    let floors = seal::copy_place(
        &mut *db.acquire().await?,
        db::is_sqlite(db),
        seal::Source::Site,
    )
    .await?;
    if floors.floor().is_none() {
        return Ok(());
    }
    let mut after = String::new();
    loop {
        let batch:Vec<String>=sqlx::query_scalar(
            "SELECT m.id FROM media m WHERE m.id>$1 AND m.seal_key IS NULL AND m.disappear_at>$2 AND
             (EXISTS(SELECT 1 FROM profile_post_media p WHERE p.media_id=m.id)
              OR EXISTS(SELECT 1 FROM profile_post_av a WHERE a.media_id=m.id OR a.poster_id=m.id))
             ORDER BY m.id LIMIT 100")
            .bind(&after).bind(state.clock.unix()).fetch_all(db).await?;
        if batch.is_empty() {
            return Ok(());
        }
        for upload in batch {
            uploads::sealed::seal_now(state, &upload).await?;
            after = upload;
        }
    }
}

#[cfg(test)]
mod media_tests;
