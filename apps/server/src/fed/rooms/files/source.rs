//! Only bytes from the specific upload owned by the admitted sender can
//! leave this holder. Read at most one native block at a time, even while
//! hashing a large file for the initial signature.
use super::*;
use crate::{
    crypt::media::{chunk_len, chunks},
    outbound::storage::Storage as _,
};

#[derive(PartialEq, Eq)]
enum Location {
    Inline,
    Chunks,
    Bucket(Option<String>),
}

#[derive(PartialEq, Eq)]
pub(super) struct Upload {
    pub(super) id: String,
    author: String,
    location: Location,
    file: Attachment,
    expires: Option<i64>,
}

impl Upload {
    pub(super) async fn of(
        tx: &mut AnyConnection,
        room: &Room,
        id: i64,
        body: &Value,
    ) -> Result<Option<Self>, ApiError> {
        let row = sqlx::query(
            "SELECT m.media_id,m.author,m.channel_id,m.media_spoiler,m.media_alt,m.media_expires_at,
             m.media_filename,c.text_only FROM messages m JOIN channels c ON c.id=m.channel_id
             JOIN fed_room_channels k ON k.channel=c.id AND k.room=$2 AND k.ch=$3
             WHERE m.id=$1 AND c.server=$4 AND m.media_kind='server' AND m.media_removed=0
             AND m.e2ee=0 AND m.body IS NULL AND m.expires_at IS NULL AND m.fwd_created_at IS NULL
             AND m.webhook_id IS NULL AND m.kind='user' AND m.media_hoster IS NULL")
            .bind(id).bind(&room.id).bind(body["ch"].as_str().ok_or_else(invalid)?)
            .bind(&room.server).fetch_optional(&mut *tx).await?.ok_or_else(unsupported)?;
        let Some(media) = row.try_get::<Option<String>, _>("media_id")? else {
            if row
                .try_get::<Option<String>, _>("media_filename")?
                .is_some()
            {
                return Err(unsupported());
            }
            return Ok(None);
        };
        if row.try_get::<i64, _>("text_only")? != 0 {
            return Err(unsupported());
        }
        let channel = row.try_get("channel_id")?;
        stores::at_send(tx, Some(channel), &media).await?;
        Self::load(tx, media, &row).await.map(Some)
    }

    async fn load(
        tx: &mut AnyConnection,
        id: String,
        row: &sqlx::any::AnyRow,
    ) -> Result<Self, ApiError> {
        let author: String = row.try_get("author")?;
        let data = sqlx::query(
            "SELECT f.filename,f.mime,f.size,f.uploaded_at,f.ttl,p.class,
             CAST(LENGTH(f.data) AS BIGINT) AS inline_size,
             (SELECT COUNT(*) FROM media_chunks b WHERE b.media_id=f.id) AS parts
             FROM media f LEFT JOIN media_placement p ON p.media_id=f.id
             WHERE f.id=$1 AND f.uploader=$2 AND f.e2ee=0 AND f.seal_key IS NULL
             AND f.name_sealed IS NULL AND COALESCE(f.plain_object,0)=0 AND f.disappear_at IS NULL",
        )
        .bind(&id)
        .bind(&author)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        let size = u64::try_from(data.try_get::<i64, _>("size")?).map_err(|_| invalid())?;
        let name: String = data.try_get("filename")?;
        if row.try_get::<Option<String>, _>("media_filename")?.as_ref() != Some(&name) {
            return Err(not_found());
        }
        let class = match data.try_get::<Option<String>, _>("class")?.as_deref() {
            None | Some("attachment") => None,
            Some("voice_message") => Some(Class::VoiceMessage),
            _ => return Err(unsupported()),
        };
        let location = match (
            data.try_get::<Option<i64>, _>("inline_size")?,
            data.try_get::<i64, _>("parts")?,
        ) {
            (Some(n), 0) if n as u64 == size => Location::Inline,
            (None, count) if count as u64 == chunks(size) => Location::Chunks,
            (None, 0) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                Location::Bucket(buckets::label(tx, &id).await?)
            }
            _ => return Err(not_found()),
        };
        let expires = upload_expiry::deadline(data.try_get("uploaded_at")?, data.try_get("ttl")?)
            .into_iter()
            .chain(row.try_get::<Option<i64>, _>("media_expires_at")?)
            .min();
        Ok(Self {
            id,
            author,
            location,
            expires,
            file: Attachment {
                h: String::new(),
                sha256: String::new(),
                size,
                blocks: block_count(size),
                name,
                mime: data.try_get("mime")?,
                spoiler: row.try_get::<i64, _>("media_spoiler")? != 0,
                alt: row.try_get("media_alt")?,
                class,
            },
        })
    }

    fn current(&self, state: &AppState) -> Result<(), ApiError> {
        if self.expires.is_some_and(|at| at <= state.clock.unix())
            || self.file.size > state.limits.upload_bytes() as u64
        {
            return Err(not_found());
        }
        Ok(())
    }

    async fn block(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        number: u64,
    ) -> Result<Vec<u8>, ApiError> {
        self.current(state)?;
        let start = number * BLOCK;
        let end = self.file.size.min(start + BLOCK);
        let len = (end - start) as usize;
        let bytes: Vec<u8> = match self.location {
            Location::Inline => sqlx::query_scalar(
                "SELECT SUBSTR(data,CAST($2 AS INTEGER),CAST($3 AS INTEGER)) FROM media
                 WHERE id=$1 AND seal_key IS NULL AND e2ee=0 AND disappear_at IS NULL",
            )
            .bind(&self.id)
            .bind(start as i64 + 1)
            .bind(len as i64)
            .fetch_optional(tx)
            .await?
            .ok_or_else(not_found)?,
            Location::Chunks => {
                let mut out = Vec::with_capacity(len);
                let mut seq = start / media::MEDIA_CHUNK as u64;
                let rows: Vec<(i64,Vec<u8>)> = sqlx::query_as(
                    "SELECT seq,data FROM media_chunks WHERE media_id=$1 AND seq>=$2 AND seq<$3 ORDER BY seq")
                    .bind(&self.id).bind(seq as i64).bind(chunks(end) as i64).fetch_all(tx).await?;
                for (position, data) in rows {
                    if position != seq as i64 || data.len() != chunk_len(self.file.size, seq) {
                        return Err(not_found());
                    }
                    out.extend_from_slice(&data);
                    seq += 1;
                }
                out
            }
            Location::Bucket(ref label) => {
                // Use the stored placement, never the server's current
                // default. The signer's transaction owns this connection.
                let bucket = match label {
                    Some(name) => state.named_stores.get(name).map(|store| store.current()),
                    None => state.bucket(),
                }
                .ok_or_else(not_found)?;
                let mut out = vec![0; len];
                let mut writer = std::io::Cursor::new(out.as_mut_slice());
                let status = bucket
                    .stream_range(format!("media/{}", self.id), start, end - 1, &mut writer)
                    .await
                    .map_err(ApiError::internal)?;
                if status != 206 || writer.position() != len as u64 {
                    return Err(not_found());
                }
                out
            }
        };
        if bytes.len() != len {
            return Err(not_found());
        }
        Ok(bytes)
    }

    pub(super) async fn describe(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<(Attachment, Vec<u8>), ApiError> {
        self.current(state)?;
        policy::check(state, tx, &self.author, &self.file).await?;
        let mut whole = Sha256::new();
        let mut hashes = Vec::with_capacity(self.file.blocks as usize * 32);
        for n in 0..self.file.blocks {
            let bytes = self.block(state, tx, n).await?;
            whole.update(&bytes);
            hashes.extend_from_slice(&Sha256::digest(&bytes));
        }
        self.current(state)?;
        let mut file = self.file.clone();
        file.sha256 = hex::encode(whole.finalize());
        file.h = blob_root_of(file.size, &hashes);
        Ok((file, hashes))
    }
}

#[derive(PartialEq, Eq)]
struct Grant {
    upload: Upload,
    message: i64,
    hashes: Vec<u8>,
}

async fn grant(
    state: &AppState,
    tx: &mut AnyConnection,
    peer: &Origin,
    req: &pb::FileRequest,
) -> Result<Grant, ApiError> {
    let row = sqlx::query(carriers!(
        "m.author,m.media_id,m.media_filename,m.media_expires_at,m.media_spoiler,m.media_alt,b.hashes",
        "JOIN fed_room_file_blocks b ON b.media=a.media AND b.sha256=a.sha256
         JOIN media d ON d.id=b.media AND d.uploader=m.author",
        "a.room=$1 AND p.host=$2 AND a.sha256=$3 AND m.media_id=a.media AND m.media_removed=0
         AND d.e2ee=0 AND d.seal_key IS NULL AND d.name_sealed IS NULL AND d.disappear_at IS NULL
         AND (m.media_expires_at IS NULL OR m.media_expires_at>$4)
         AND (d.ttl=0 OR d.uploaded_at+COALESCE(d.ttl,$5)>$4)
         ORDER BY l.position DESC LIMIT 1"))
        .bind(b64u(&req.room)).bind(peer.authority()).bind(hex::encode(&req.sha256))
        .bind(state.clock.unix()).bind(media::MEDIA_TTL_SECS)
        .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    policy::authorize(state, tx, &row).await?;
    let file = Attachment::signed(&row)?;
    let upload = Upload::load(tx, row.try_get("media_id")?, &row).await?;
    let hashes: Vec<u8> = row.try_get("hashes")?;
    upload.current(state)?;
    if req.offset > file.size
        || file.size != upload.file.size
        || !file.matches(&hashes)
        || file.name != upload.file.name
        || file.class() != upload.file.class()
        || file.alt != upload.file.alt
        || file.spoiler != upload.file.spoiler
    {
        return Err(not_found());
    }
    policy::check(state, tx, &upload.author, &file).await?;
    Ok(Grant {
        upload,
        message: row.try_get("message")?,
        hashes,
    })
}

async fn read(
    state: &AppState,
    peer: &Origin,
    req: &pb::FileRequest,
) -> Result<pb::FileResponse, ApiError> {
    if !req.in_range() || !allowed(&state.db, peer, Dir::In).await? {
        return Err(not_found());
    }
    let mut conn = state.db.acquire().await?;
    let access = grant(state, &mut conn, peer, req).await?;
    let size = access.upload.file.size;
    let start = req.offset;
    let end = size.min(start + u64::from(req.max).min(chunk(state) as u64));
    let mut data = Vec::with_capacity((end - start) as usize);
    if start < end {
        for n in start / BLOCK..end.div_ceil(BLOCK) {
            let bytes = access.upload.block(state, &mut conn, n).await?;
            let offset = n as usize * 32;
            if Sha256::digest(&bytes)[..] != access.hashes[offset..offset + 32] {
                return Err(not_found());
            }
            let at = n * BLOCK;
            data.extend_from_slice(
                &bytes[start.saturating_sub(at) as usize..(end - at).min(BLOCK) as usize],
            );
        }
        // A slow object read can straddle removal, expiry, or a partner drop.
        if access != grant(state, &mut conn, peer, req).await? {
            return Err(not_found());
        }
        drop(conn);
        if !allowed(&state.db, peer, Dir::In).await? {
            return Err(not_found());
        }
    }
    Ok(pb::FileResponse {
        found: true,
        size,
        data,
        eof: end == size,
    })
}

pub(in crate::fed::rooms) async fn file(
    state: &AppState,
    peer: &Origin,
    req: pb::FileRequest,
) -> Result<pb::FileResponse, ApiError> {
    match read(state, peer, &req).await {
        Ok(reply) => Ok(reply),
        Err(e) if e.failed() => Err(e),
        Err(_) => Ok(pb::FileResponse::default()),
    }
}
