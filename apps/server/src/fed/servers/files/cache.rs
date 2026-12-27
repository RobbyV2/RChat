//! Files deduplicate by digest, access never does. Even for a warm grant we
//! ask the holder for current authorization, so a deleted post, timeout of a
//! disappearing file, or lost permission takes effect on the next read.
use super::*;

pub(super) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM fed_file_access WHERE checked_at<=$1")
        .bind(now - GRANT)
        .execute(db)
        .await?;
    let cap = i64::from(db::opened_limits(db).fed_server_files_mib) << 20;
    let mut tx = db::begin_write(db).await?;
    sqlx::query("DELETE FROM fed_files WHERE used_at<=$1")
        .bind(now - 86400)
        .execute(&mut *tx)
        .await?;
    trim(&mut tx, cap, &[]).await?;
    tx.commit().await
}

pub(super) async fn trim(conn: &mut AnyConnection, cap: i64, latest: &[u8]) -> sqlx::Result<()> {
    // Charge at least 1 KiB per object so tiny files can't grow the index forever.
    sqlx::query(
        "DELETE FROM fed_files WHERE sha256 IN (
        SELECT sha256 FROM (SELECT sha256, SUM(CASE WHEN size<1024 THEN 1024 ELSE size END)
        OVER (ORDER BY CASE WHEN sha256=$1 THEN 0 ELSE 1 END,used_at DESC,sha256) AS used
        FROM fed_files) AS running WHERE used>$2)",
    )
    .bind(latest)
    .bind(cap)
    .execute(conn)
    .await?;
    Ok(())
}

struct Read<'a> {
    state: &'a AppState,
    peer: &'a Origin,
    user: &'a User,
    id: i64,
}

impl Read<'_> {
    async fn active(&self) -> Result<i64, ApiError> {
        sqlx::query_scalar("SELECT j.generation FROM fed_seen_messages m
            JOIN fed_joined_channels c ON c.username=m.username AND c.host=m.host AND c.channel=m.channel
            JOIN fed_joined j ON j.username=c.username AND j.host=c.host AND j.server=c.server
            JOIN users u ON u.username=m.username
            WHERE m.username=$1 AND m.host=$2 AND m.message=$3 AND j.state='active' AND u.uid=$4")
            .bind(&self.user.username).bind(self.peer.authority()).bind(self.id).bind(self.user.uid)
            .fetch_optional(&self.state.db).await?.ok_or_else(not_found)
    }

    async fn part(&self, offset: u64, max: u32) -> Result<MediaResponse, ApiError> {
        let request = MediaRequest {
            username: self.user.username.clone(),
            media: self.id,
            offset,
            max,
        };
        let wire = member::send(self.state, self.peer, MEDIA, request.encode_to_vec()).await?;
        let reply: MediaResponse = pb::decode_ranged(&wire, BODY).map_err(|_| not_found())?;
        if reply.size > self.state.limits.upload_bytes() as u64 {
            return Err(media::too_large(self.state.limits.upload_bytes()));
        }
        validate(&reply, offset, max)?;
        Ok(reply)
    }

    async fn known(&self) -> sqlx::Result<bool> {
        Ok(sqlx::query("SELECT 1 FROM fed_file_access WHERE username=$1 AND host=$2 AND message=$3 AND checked_at>$4")
            .bind(&self.user.username).bind(self.peer.authority()).bind(self.id)
            .bind(self.state.clock.unix()-GRANT).fetch_optional(&self.state.db).await?.is_some())
    }

    async fn store(&self, hash: &[u8], data: &[u8], cap: i64, hit: bool) -> Result<(), ApiError> {
        if data.is_empty() || data.len() as i64 > cap {
            return Ok(());
        }
        let db = &self.state.db;
        let now = self.state.clock.unix();
        let mut tx = db::begin_write(db).await?;
        if !db::is_sqlite(db) {
            db::media::lock_budget(&mut tx, "fed server file cache").await?;
        }
        if hit {
            sqlx::query("UPDATE fed_files SET used_at=$1 WHERE sha256=$2")
                .bind(now)
                .bind(hash)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE fed_file_access SET checked_at=$1 WHERE username=$2 AND host=$3 AND message=$4 AND sha256=$5")
                .bind(now).bind(&self.user.username).bind(self.peer.authority()).bind(self.id).bind(hash)
                .execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(());
        }
        let key = MediaKey::stored_on(&db::ring(db), &mut tx)
            .await
            .map_err(ApiError::internal)?;
        let sealed;
        let bytes = match &key {
            Some(k) => {
                sealed = k.seal_chunk(&cache_id(hash), 0, 1, data);
                sealed.as_slice()
            }
            None => data,
        };
        sqlx::query("INSERT INTO fed_files(sha256,size,data,seal_key,used_at) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(sha256) DO UPDATE SET size=excluded.size,data=excluded.data,seal_key=excluded.seal_key,used_at=excluded.used_at")
            .bind(hash).bind(data.len() as i64).bind(bytes).bind(key.as_ref().map(|k|i64::from(k.id()))).bind(now)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO fed_file_access(username,host,message,sha256,checked_at) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(username,host,message) DO UPDATE SET sha256=excluded.sha256,checked_at=excluded.checked_at")
            .bind(&self.user.username).bind(self.peer.authority()).bind(self.id).bind(hash).bind(now)
            .execute(&mut *tx).await?;
        trim(&mut tx, cap, hash).await?;
        tx.commit().await?;
        Ok(())
    }
}

fn cache_id(hash: &[u8]) -> String {
    format!("fed/file/{}", hex::encode(hash))
}

async fn cached(db: &Db, hash: &[u8], size: u64) -> Result<Option<Vec<u8>>, ApiError> {
    let Some((record, seal_key)): Option<(Vec<u8>, Option<i64>)> =
        sqlx::query_as("SELECT data,seal_key FROM fed_files WHERE sha256=$1 AND size=$2")
            .bind(hash)
            .bind(size as i64)
            .fetch_optional(db)
            .await?
    else {
        return Ok(None);
    };
    let data = if let Some(key_id) = seal_key {
        let Some(key) = MediaKey::named(db, key_id as u32)
            .await
            .map_err(ApiError::internal)?
        else {
            return Ok(None);
        };
        let Ok(data) = key.open_chunk(&cache_id(hash), 0, 1, &record) else {
            return Ok(None);
        };
        data
    } else {
        record
    };
    Ok((data.len() as u64 == size && Sha256::digest(&data)[..] == *hash).then_some(data))
}

pub(super) fn validate(reply: &MediaResponse, offset: u64, max: u32) -> Result<(), ApiError> {
    let end = offset
        .checked_add(reply.data.len() as u64)
        .ok_or_else(not_found)?;
    if reply.data.len() > max as usize
        || end > reply.size
        || reply.eof != (end == reply.size)
        || (max > 0 && reply.data.is_empty() && !reply.eof)
    {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn download(
    state: &AppState,
    peer: &Origin,
    user: &User,
    id: i64,
) -> Result<Response, ApiError> {
    let request = Read {
        state,
        peer,
        user,
        id,
    };
    let generation = request.active().await?;
    let cap = i64::from(state.limits.fed_server_files_mib) << 20;
    let max = chunk(state) as u32;
    let probe = cap > 0 && request.known().await?;
    let first = request.part(0, if probe { 0 } else { max }).await?;
    let held = media::reserve(
        media::reading_slot(&state.db, &user.username)?,
        Some(first.size),
        state.limits.upload_body_bytes(),
        true,
    )
    .await?;
    let mut data = if cap >= first.size as i64 && probe {
        cached(&state.db, &first.sha256, first.size)
            .await?
            .unwrap_or_default()
    } else {
        first.data
    };
    let hit = probe && data.len() as u64 == first.size;
    let mut pieces = 0;
    while (data.len() as u64) < first.size {
        let next = request.part(data.len() as u64, max).await?;
        if next.size != first.size || next.sha256 != first.sha256 {
            return Err(not_found());
        }
        data.extend_from_slice(&next.data);
        pieces += 1;
        if pieces > first.size.div_ceil(32768) + 1 {
            return Err(not_found());
        }
    }
    if Sha256::digest(&data)[..] != first.sha256 {
        return Err(not_found());
    }
    member::account(state, user).await?;
    if request.active().await? != generation {
        return Err(not_found());
    }
    request.store(&first.sha256, &data, cap, hit).await?;
    let mime = api::preview_images::sniff(&data).map_or(BINARY, |(kind, _, _)| kind);
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CONTENT_DISPOSITION,
            media::content_disposition("attachment"),
        )
        .header(header::CONTENT_LENGTH, data.len())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, media::MEDIA_CSP)
        .header(header::CACHE_CONTROL, "private, no-store")
        .body(media::send_held(data, held))
        .map_err(ApiError::internal)
}
