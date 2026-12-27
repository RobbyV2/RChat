//! Short-lived, sequential multipart receipts. Database rows keep the relay
//! independent of affinity to a particular process. Each part inherits the
//! channel's storage key, and key changes invalidate an unfinished receipt.
use super::*;

fn binding(request: &UploadRequest) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update((request.name.len() as u64).to_be_bytes());
    hash.update(&request.name);
    hash.update(&request.mime);
    hash.finalize().to_vec()
}

pub(super) fn destination(request: &UploadRequest) -> Result<i64, ApiError> {
    let expected = if request.offset == 0 { 8 } else { 24 };
    if request.upload.len() != expected || (!request.last && request.data.len() < 32 * 1024) {
        return Err(not_found());
    }
    let channel = i64::from_be_bytes(request.upload[..8].try_into().map_err(|_| not_found())?);
    if channel <= 0 {
        return Err(not_found());
    }
    Ok(channel)
}

async fn stage(
    state: &AppState,
    user: &User,
    channel: i64,
    key: Option<&MediaKey>,
    request: &mut UploadRequest,
) -> Result<i64, ApiError> {
    let db = &state.db;
    let now = state.clock.unix();
    let mut tx = db::begin_write(db).await?;
    let seal_key = key.map(|key| i64::from(key.id()));
    let digest = binding(request);
    if request.offset == 0 {
        if !db::is_sqlite(db) {
            db::media::lock_budget(&mut tx, "fed server uploads").await?;
        }
        sqlx::query("DELETE FROM fed_server_uploads WHERE expires_at<=$1")
            .bind(now)
            .execute(&mut *tx)
            .await?;
        let (count, own, bytes): (i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COUNT(CASE WHEN actor=$1 THEN 1 END),
             CAST(COALESCE(SUM(expected),0) AS BIGINT) FROM fed_server_uploads WHERE media IS NULL",
        )
        .bind(&user.username)
        .fetch_one(&mut *tx)
        .await?;
        if count >= 128
            || own >= media::UPLOADS_PER_ACCOUNT as i64
            || (bytes as u64).saturating_add(request.size)
                > (2u64 << 30).max(state.limits.upload_bytes() as u64)
        {
            return Err(refusal("busy", Some(1)));
        }
        let nonce = rchat_crypto::random::array::<16>().map_err(ApiError::internal)?;
        request.upload.extend_from_slice(&nonce);
        sqlx::query("INSERT INTO fed_server_uploads(token,actor,server,channel,digest,expected,received,seal_key,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,0,$7,$8)")
            .bind(&request.upload).bind(&user.username).bind(&request.server).bind(channel)
            .bind(&digest).bind(request.size as i64).bind(seal_key).bind(now + GRANT)
            .execute(&mut *tx).await?;
    }
    let id: i64 = sqlx::query_scalar(
        "UPDATE fed_server_uploads SET received=received+$1
        WHERE token=$2 AND actor=$3 AND server=$4 AND channel=$5 AND digest=$6
        AND expected=$7 AND received=$8 AND media IS NULL AND expires_at>$9
        AND COALESCE(seal_key,-1)=$10 RETURNING id",
    )
    .bind(request.data.len() as i64)
    .bind(&request.upload)
    .bind(&user.username)
    .bind(&request.server)
    .bind(channel)
    .bind(digest)
    .bind(request.size as i64)
    .bind(request.offset as i64)
    .bind(now)
    .bind(seal_key.unwrap_or(-1))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let bytes = match key {
        Some(k) => k.seal_chunk(
            &format!("fed/upload/{id}"),
            request.offset,
            request.size,
            &request.data,
        ),
        None => std::mem::take(&mut request.data),
    };
    sqlx::query("INSERT INTO fed_server_parts(upload_id,start_at,data) VALUES($1,$2,$3)")
        .bind(id)
        .bind(request.offset as i64)
        .bind(bytes)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(id)
}

async fn assemble(
    state: &AppState,
    user: &User,
    id: i64,
    size: usize,
    key: Option<&MediaKey>,
) -> Result<media::stored::Stored, ApiError> {
    let slot = media::reading_slot(&state.db, &user.username)?;
    let held = media::reserve(
        slot,
        Some(size as u64),
        state.limits.upload_body_bytes(),
        false,
    )
    .await?;
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(ApiError::internal)?;
    while data.len() < size {
        let bytes: Vec<u8> = sqlx::query_scalar(
            "SELECT data FROM fed_server_parts WHERE upload_id=$1 AND start_at=$2",
        )
        .bind(id)
        .bind(data.len() as i64)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
        let part = match key {
            Some(k) => k
                .open_chunk(
                    &format!("fed/upload/{id}"),
                    data.len() as u64,
                    size as u64,
                    &bytes,
                )
                .map_err(|_| not_found())?,
            None => bytes,
        };
        if part.is_empty() || part.len() > size - data.len() {
            return Err(not_found());
        }
        data.extend_from_slice(&part);
    }
    media::stored::Details::Remove
        .stored(held.filled(data)?)
        .await
}

pub(super) async fn save(
    state: &AppState,
    peer: &Peer,
    mut request: UploadRequest,
) -> Result<UploadResponse, ApiError> {
    let channel = destination(&request)?;
    let db = &state.db;
    let user = holder::actor(state, peer, &request.username, UPLOAD).await?;
    let place = access::resolve_channel(db, channel, Some(&user), &Proof::none()).await?;
    if place.server().member()?.name() != request.server
        || !place.rights().send()
        || !place.rights().holds(access::perms::held::ATTACH)
    {
        return Err(not_found());
    }
    place.timeout_gate(db).await?;
    holder::allowed(state, peer, &request.server).await?;
    let settings = Settings::cached(db).await;
    let switches = place.switches(&settings);
    switches.on::<rchat_settings::features::Attachments>()?;
    let uploads = switches.on::<AssetUploads>()?;
    let max = state.limits.upload_bytes();
    if request.size > max as u64 {
        return Err(media::too_large(max));
    }
    let name = media::clean_filename(&request.name);
    settings.check_profanity(api::ProfanityTarget::FileNames, &name)?;
    let charge = media::Charge::own(&user.username);
    let budget = media::budget();
    media::check_budget(db, charge, request.size, budget, state.clock.unix()).await?;
    let key = media::sealed::place_key(db, media::sealed::Place::Channel(channel)).await?;
    let id = stage(state, &user, channel, key.as_ref(), &mut request).await?;
    if !request.last {
        return Ok(UploadResponse {
            upload: request.upload,
            media: None,
        });
    }
    let result = async {
        let stored = assemble(state, &user, id, request.size as usize, key.as_ref()).await?;
        let (placement, stored) = crate::infrastructure::stores::prepare(
            db,
            Some(&request.server),
            rchat_placement::Class::Attachment,
            Default::default(),
            key.is_some(),
            max,
            stored,
        )
        .await?;
        let (file, at) = media::save_within(
            state,
            &uploads,
            &placement,
            Some(&request.server),
            &name,
            &request.mime,
            &stored,
            &user.username,
            charge,
            budget,
            key.as_ref(),
        )
        .await?;
        let mut tx = db::begin_write(db).await?;
        sqlx::query("DELETE FROM fed_server_parts WHERE upload_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE fed_server_uploads SET media=$1,expires_at=$2
             WHERE id=$3 AND media IS NULL RETURNING id",
        )
        .bind(&file)
        .bind(at + media::MEDIA_TTL_SECS)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        tx.commit().await?;
        Ok(UploadResponse {
            upload: file.into_bytes(),
            media: Some(id),
        })
    }
    .await;
    if result.is_err() {
        sqlx::query("DELETE FROM fed_server_uploads WHERE id=$1 AND media IS NULL")
            .bind(id)
            .execute(db)
            .await?;
    }
    result
}
