use super::*;
use crate::{api::media, db::User, outbound::storage::Storage as _};
use sqlx::Row;

pub(crate) async fn download(
    state: &AppState,
    user: &User,
    cid: &str,
    id: &str,
    ord: i64,
) -> Result<Vec<u8>, ApiError> {
    let row=sqlx::query("SELECT f.sha256,f.size,f.media_id,via.author,via.binding,via.local_author FROM letter_box b
        JOIN letter_mixed_holders h ON h.username=b.username AND h.cid=b.cid AND h.uid=$2
        JOIN users u ON u.username=b.username AND u.uid=$2 AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
        JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid AND o.salt IS NOT NULL AND o.verified=1
        JOIN letter_files f ON f.id=o.id AND f.ord=$5
        JOIN letter_box d ON d.username=b.username AND d.cid=b.cid
          AND d.id=CASE WHEN b.reasons='chain' THEN b.by_id ELSE b.id END
          AND d.hidden=0 AND d.request=0 AND d.mod_removed=0 AND d.files=1
        JOIN letter_objects via ON via.id=d.id AND via.cid=b.cid AND via.salt=o.salt AND via.verified=1
        WHERE b.username=$1 AND b.cid=$3 AND b.id=$4 AND b.hidden=0 AND b.request=0 AND b.mod_removed=0 AND b.files=1
        AND (f.expires_at IS NULL OR f.expires_at>$6) AND (b.reasons IN ('to','cc','bcc','author') OR
          (b.reasons='chain' AND d.reasons IN ('to','cc','bcc') AND EXISTS(SELECT 1 FROM letter_share s WHERE s.id=d.id AND s.shared=b.id)))")
        .bind(&user.username).bind(user.uid).bind(cid).bind(id).bind(ord).bind(state.clock.unix()).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let size: i64 = row.try_get("size")?;
    let hash: String = row.try_get("sha256")?;
    if let Some(token) = row.try_get::<Option<String>, _>("media_id")? {
        return local(state, &token, size, &hash).await;
    }
    // Never ask an ancestor's original host who received a private reply.
    // Only the delivering instance may be asked. A missing local relay fails closed.
    if row.try_get::<Option<String>, _>("local_author")?.is_some() {
        return Err(not_found());
    }
    let author: String = row.try_get("author")?;
    let account = if author.starts_with("p2p:") {
        // The stored badge was checked against the delivering instance before landing.
        let token: String = row.try_get("binding")?;
        let bytes = B64
            .decode(token.split('.').nth(1).ok_or_else(not_found)?)
            .map_err(|_| not_found())?;
        serde_json::from_slice::<crate::identity::BindingClaims>(&bytes)
            .map_err(|_| not_found())?
            .sub
    } else {
        author
    };
    let (_, host) = mixed::account(&account).map_err(|_| not_found())?;
    crate::fed::mixed::pull_file(state, host, &user.username, id, &hash, size)
        .await
        .ok_or_else(not_found)
}

pub(crate) async fn local(
    state: &AppState,
    token: &str,
    size: i64,
    hash: &str,
) -> Result<Vec<u8>, ApiError> {
    if !(0..=25 * 1024 * 1024).contains(&size)
        || token.len() != 32
        || !token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(not_found());
    }
    let row=sqlx::query("SELECT data FROM media WHERE id=$1 AND size=$2 AND e2ee=0 AND seal_key IS NULL AND disappear_at IS NULL
        AND (ttl=0 OR uploaded_at+COALESCE(ttl,$3)>$4)")
        .bind(token).bind(size).bind(media::MEDIA_TTL_SECS).bind(state.clock.unix()).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let data = if let Some(data) = row.try_get::<Option<Vec<u8>>, _>("data")? {
        data
    } else if let Some(bucket) = state.bucket_for(token).await? {
        bucket
            .read_object(format!("media/{token}"))
            .await
            .map_err(|_| not_found())?
    } else {
        db::media::chunks(&state.db, token).await?.concat()
    };
    if data.len() as i64 != size || !valid_hash(&data, hash) {
        return Err(not_found());
    }
    Ok(data)
}

pub(crate) fn valid_hash(data: &[u8], hash: &str) -> bool {
    use rchat_p2p_proto::hashing::{BLOCK, blob_root_of};
    let mut hashes = Vec::new();
    for chunk in data.chunks(BLOCK as usize) {
        hashes.extend_from_slice(&Sha256::digest(chunk));
    }
    let root = blob_root_of(data.len() as u64, &hashes);
    B64.decode(root)
        .is_ok_and(|bytes| hex::encode(bytes) == hash)
}

// Only the sender's own fresh, ordinary uploads. Media applies the instance's
// image, placement and budget policy before issuing the opaque token.
pub(crate) async fn check(
    state: &AppState,
    user: &str,
    metadata: &[pb::LetterFile],
    tokens: &[String],
) -> Result<(), ApiError> {
    if tokens.is_empty() {
        return Ok(());
    }
    if !db::setting_on(&state.db, "letters_files").await? || tokens.len() != metadata.len() {
        return Err(invalid());
    }
    for (f, token) in metadata.iter().zip(tokens) {
        sqlx::query("SELECT 1 FROM media m WHERE m.id=$1 AND m.uploader=$2 AND m.filename=$3 AND m.mime=$4 AND m.size=$5
            AND m.seal_key IS NULL AND m.e2ee=0 AND m.disappear_at IS NULL AND m.charged_server IS NULL
            AND NOT EXISTS(SELECT 1 FROM messages x WHERE x.media_id=m.id)")
            .bind(token).bind(user).bind(&f.name).bind(&f.mime).bind(f.size as i64).fetch_optional(&state.db).await?.ok_or_else(invalid)?;
        local(state, token, f.size as i64, &hex::encode(&f.sha256))
            .await
            .map_err(|_| invalid())?;
    }
    Ok(())
}

pub(crate) async fn attach(
    tx: &mut sqlx::AnyConnection,
    user: &str,
    id: &str,
    tokens: &[String],
    now: i64,
) -> Result<(), ApiError> {
    for (ord, token) in tokens.iter().enumerate() {
        let sqlite = tx.backend_name() == "SQLite";
        if db::media::lock_forward(tx, sqlite, token)
            .await?
            .flatten()
            .as_deref()
            != Some(user)
        {
            return Err(invalid());
        }
        if sqlx::query("UPDATE letter_files SET media_id=$1,expires_at=(SELECT uploaded_at+COALESCE(NULLIF(ttl,0),$4) FROM media WHERE id=$1)
            WHERE id=$2 AND ord=$3 AND media_id IS NULL AND EXISTS(
              SELECT 1 FROM media m WHERE m.id=$1 AND m.uploader=$5 AND m.seal_key IS NULL AND m.e2ee=0 AND m.disappear_at IS NULL
              AND m.uploaded_at+COALESCE(NULLIF(m.ttl,0),$4)>$6 AND NOT EXISTS(SELECT 1 FROM messages x WHERE x.media_id=m.id)
              AND NOT EXISTS(SELECT 1 FROM letter_files f WHERE f.media_id=m.id))")
            .bind(token).bind(id).bind(ord as i64).bind(media::MEDIA_TTL_SECS).bind(user).bind(now)
            .execute(&mut *tx).await?.rows_affected()!=1 {return Err(invalid());}
    }
    Ok(())
}
