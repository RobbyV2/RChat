//! An attachment is probed once, then rechecked and claimed under the same
//! media lock as a message. A poster is a separate still, never the raw file.
use super::*;
use crate::crypt::copies;

pub(super) const STREAM_MAX: usize = 64 * 1024 * 1024;

pub(super) struct Asset {
    pub upload: String,
    pub size: i64,
    pub kind: &'static str,
    pub mime: String,
    pub width: i64,
    pub height: i64,
    pub duration_ms: i64,
    pub revision: String,
    pub expires_at: i64,
}

impl Asset {
    pub fn image(&self, alt: Option<String>) -> ProfilePostImage {
        ProfilePostImage {
            revision: self.revision.clone(),
            width: self.width,
            height: self.height,
            mime: self.mime.clone(),
            expires_at: self.expires_at,
            alt,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Description {
    pub alt: Option<String>,
    pub captions: Option<String>,
    pub poster: Option<ProfilePostImage>,
}

pub(super) fn allowed(policy: &social_policy::SocialPolicy, kind: &str) -> bool {
    policy.profile_posts
        && policy.post_media
        && match kind {
            "image" => true,
            "video" => policy.post_video,
            "audio" => policy.post_audio,
            _ => false,
        }
}

pub(super) fn invalid_stream() -> ApiError {
    ApiError::invalid(
        "Choose an unused MP4, WebM or MP3 upload of up to 64 MiB",
        "media_upload",
    )
}

pub(super) async fn asset(
    state: &AppState,
    me: &User,
    upload: String,
    limit: usize,
    stream: bool,
) -> Result<Asset, ApiError> {
    let bad = if stream { invalid_stream } else { invalid };
    if upload.len() != 32 || !upload.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let now = state.clock.unix();
    let max = limit.min(if stream { STREAM_MAX } else { IMAGE_MAX });
    let row = sqlx::query(FRESH)
        .bind(&upload)
        .bind(&me.username)
        .bind(now - MEDIA_TTL_SECS)
        .bind(max as i64)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(bad)?;
    let size: i64 = row.try_get("size")?;
    let uploaded_at: i64 = row.try_get("uploaded_at")?;
    if uploaded_at < me.created_at || uploaded_at > now {
        return Err(bad());
    }
    let response = uploads::download_for(
        state,
        state.db.clone(),
        Method::GET,
        HeaderMap::new(),
        upload.clone(),
        Some(me),
    )
    .await?;
    let (kind, mime, width, height, duration_ms) = if stream {
        let permit = tokio::time::timeout(Duration::from_secs(5), DECODING.acquire())
            .await
            .map_err(|_| crate::api::budget::slow_down())?
            .map_err(ApiError::internal)?;
        let bytes = tokio::time::timeout(
            Duration::from_secs(30),
            to_bytes(response.into_body(), size as usize),
        )
        .await
        .map_err(|_| bad())?
        .map_err(|_| bad())?;
        if bytes.len() as i64 != size {
            return Err(bad());
        }
        let item = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            probe::inspect(&bytes)
        })
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(bad)?;
        (
            item.kind,
            item.mime.to_owned(),
            item.width,
            item.height,
            item.duration_ms,
        )
    } else {
        let still = render(response, size).await?;
        (
            "image",
            still.mime.as_str().to_owned(),
            i64::from(still.width),
            i64::from(still.height),
            0,
        )
    };
    Ok(Asset {
        upload,
        size,
        kind,
        mime,
        width,
        height,
        duration_ms,
        revision: hex::encode(rand::random::<[u8; 16]>()),
        expires_at: uploaded_at.saturating_add(MEDIA_TTL_SECS),
    })
}

pub(super) async fn save(
    state: &AppState,
    conn: &mut AnyConnection,
    post: i64,
    main: &Asset,
    poster: Option<&Asset>,
    details: &Description,
) -> Result<(), ApiError> {
    let body = serde_json::to_string(details).map_err(ApiError::internal)?;
    let key = seal::copy_sealer_of(&db::ring(&state.db), conn, seal::Source::Site).await?;
    let sealed = key.map(|key| key.seal(copies::PROFILE_MEDIA, &post.to_string(), body.as_bytes()));
    let plain = sealed.is_none().then_some(body.as_str());
    sqlx::query("INSERT INTO profile_post_av(id,media_id,revision,kind,mime,frame_width,frame_height,duration_ms,poster_id,poster_revision,body,body_sealed)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
        .bind(post).bind(&main.upload).bind(&main.revision).bind(main.kind).bind(&main.mime)
        .bind(main.width).bind(main.height).bind(main.duration_ms)
        .bind(poster.map(|p|p.upload.as_str())).bind(poster.map(|p|p.revision.as_str())).bind(plain).bind(sealed)
        .execute(conn).await?;
    Ok(())
}

pub(super) async fn fill(
    db: &db::Db,
    conn: &mut AnyConnection,
    now: i64,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    let sql =
        format!(
        "SELECT a.id,a.revision,a.kind,a.mime,a.frame_width,a.frame_height,a.duration_ms,a.body,a.body_sealed,
                m.size,m.disappear_at,poster.disappear_at AS poster_expires
         FROM profile_post_av a JOIN media m ON m.id=a.media_id
         LEFT JOIN media poster ON poster.id=a.poster_id AND poster.e2ee=0
         WHERE m.disappear_at>$1 AND m.e2ee=0 AND a.id IN ({})",placeholders(2,posts.len()));
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(now);
    for post in posts.iter() {
        query = query.bind(post.id);
    }
    let rows = query.fetch_all(&mut *conn).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let records = rows
        .iter()
        .map(|row| row.try_get::<Option<Vec<u8>>, _>("body_sealed"))
        .collect::<Result<Vec<_>, _>>()?;
    let opener = copies::Opener::on(
        db::ring(db),
        conn,
        records.iter().filter_map(Option::as_deref),
    )
    .await?;
    for (row, record) in rows.into_iter().zip(records) {
        let id: i64 = row.try_get("id")?;
        let Some(post) = posts.iter_mut().find(|p| p.id == id) else {
            continue;
        };
        let plain = copies::text_or(
            &opener,
            copies::PROFILE_MEDIA,
            &id.to_string(),
            record.as_deref(),
            row.try_get("body")?,
        )
        .ok_or_else(|| ApiError::keys("Cannot open the attachment description"))?;
        let details: Description = serde_json::from_str(&plain).map_err(ApiError::internal)?;
        let kind: String = row.try_get("kind")?;
        let revision: String = row.try_get("revision")?;
        if kind == "image" {
            if let Some(image) = &mut post.image
                && image.revision == revision
            {
                image.alt = details.alt;
            }
        } else {
            let poster_expiry: Option<i64> = row.try_get("poster_expires")?;
            post.media = Some(ProfilePostMedia {
                kind,
                revision,
                mime: row.try_get("mime")?,
                width: row.try_get("frame_width")?,
                height: row.try_get("frame_height")?,
                duration_ms: row.try_get("duration_ms")?,
                size: row.try_get("size")?,
                expires_at: row.try_get("disappear_at")?,
                alt: details.alt,
                captions: details.captions,
                poster: details
                    .poster
                    .filter(|p| p.expires_at > now && poster_expiry == Some(p.expires_at)),
            });
        }
    }
    Ok(())
}
