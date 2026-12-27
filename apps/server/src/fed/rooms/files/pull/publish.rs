//! Verify before storage, and publish only under the live grant at commit.
//! Media writes carry their ordinary account charge, placement, and TTL.
use super::*;
use crate::{
    outbound::storage::Storage as _,
    ws::{Updated, WsEvent},
};

impl Pull {
    pub(super) async fn store(
        &self,
        state: &AppState,
        body: media::Buffered,
    ) -> Result<(), ApiError> {
        let file = &self.file;
        let expected = file.clone();
        let body = work(move || {
            if body.data.len() as u64 != expected.size
                || hex::encode(Sha256::digest(&body.data)) != expected.sha256
            {
                return Err(invalid());
            }
            Ok(body)
        })
        .await?;
        let stored = media::stored::Details::Remove.stored(body).await?;
        // Keep the buffer permit until hashing finishes, including when
        // the worker is cancelled. A local treatment that changes any byte
        // cannot be re-hosted under the original digest.
        let expected = file.clone();
        let (stored, hashes) = work(move || {
            let hashes = stored
                .chunks(BLOCK as usize)
                .flat_map(|b| Sha256::digest(b).into_iter())
                .collect::<Vec<u8>>();
            if stored.len() as u64 != expected.size
                || !expected.matches(&hashes)
                || hex::encode(Sha256::digest(&*stored)) != expected.sha256
            {
                return Err(invalid());
            }
            Ok((stored, hashes))
        })
        .await?;
        let mime = api::preview_images::sniff(&stored)
            .map_or("application/octet-stream", |(kind, _, _)| kind);
        if file.mime.starts_with("image/") && file.mime != mime {
            return Err(not_found());
        }
        let db = &state.db;
        let peer = peers::origin(&self.host).ok_or_else(not_found)?;
        if !allowed(db, &peer, Dir::Out).await? {
            return Err(not_found());
        }
        let site = self.current(state, &mut *db.acquire().await?).await?;
        let switches = Switches::site(&site);
        let uploads = switches.on::<AssetUploads>()?;
        let key = media::sealed::place_key(db, media::sealed::Place::Channel(self.channel)).await?;
        if key.is_some() {
            return Err(not_found());
        }
        let (placement, stored) = stores::prepare(
            db,
            Some(&self.server),
            file.class(),
            Default::default(),
            key.is_some(),
            state.limits.upload_bytes(),
            stored,
        )
        .await?;
        let (id, at) = media::save_within(
            state,
            &uploads,
            &placement,
            Some(&self.server),
            &file.name,
            mime,
            &stored,
            &self.author,
            media::Charge::own(&self.author),
            media::budget(),
            key.as_ref(),
        )
        .await?;
        if let Err(error) = self.attach(state, &id, at, &hashes).await {
            // A lost commit response must never delete a published object.
            let named = buckets::label(&mut *db.acquire().await?, &id)
                .await?
                .is_some();
            let deleted = sqlx::query(
                "DELETE FROM media WHERE id=$1 AND uploader=$2 AND uploaded_at=$3
                AND NOT EXISTS(SELECT 1 FROM messages WHERE media_id=$1 AND media_kind='server')",
            )
            .bind(&id)
            .bind(&self.author)
            .bind(at)
            .execute(db)
            .await?;
            // The ordinary media sweep retains and retries named store
            // deletes until both object names are gone.
            if !named
                && deleted.rows_affected() == 1
                && let Some(bucket) = state.bucket()
            {
                bucket
                    .remove_object(format!("media/{id}"))
                    .await
                    .map_err(ApiError::internal)?;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn attach(
        &self,
        state: &AppState,
        id: &str,
        at: i64,
        hashes: &[u8],
    ) -> Result<(), ApiError> {
        let db = &state.db;
        let peer = peers::origin(&self.host).ok_or_else(not_found)?;
        if !allowed(db, &peer, Dir::Out).await? {
            return Err(not_found());
        }
        let mut tx = db::begin_write(db).await?;
        holders::lock_server(&mut tx, &self.room).await?;
        let site = self.current(state, &mut tx).await?;
        let (text_only, posts, floors) =
            api::seal::channel_place(&mut tx, db::is_sqlite(db), self.channel).await?;
        if text_only || !posts || floors.floor().is_some() {
            return Err(not_found());
        }
        stores::at_send(&mut tx, Some(self.channel), id).await?;
        let keep = upload_expiry::keep_in(
            &mut tx,
            self.channel,
            id,
            site.upload_expiry_max_days,
            upload_expiry::KeptLimits::of(&state.limits),
        )
        .await?;
        let expires = upload_expiry::deadline(at, keep.ttl);
        if expires.is_some_and(|end| end <= state.clock.unix()) {
            return Err(not_found());
        }
        let file = &self.file;
        let claimed = sqlx::query(
            "UPDATE media SET ttl=$4,kept_by=$5 WHERE id=$1 AND uploader=$2
            AND uploaded_at=$3 AND size=$6 AND filename=$7 AND e2ee=0 AND seal_key IS NULL
            AND disappear_at IS NULL AND NOT EXISTS(
            SELECT 1 FROM messages WHERE media_id=$1 AND media_kind='server')",
        )
        .bind(id)
        .bind(&self.author)
        .bind(at)
        .bind(keep.ttl)
        .bind(keep.server)
        .bind(file.size as i64)
        .bind(&file.name)
        .execute(&mut *tx)
        .await?;
        if claimed.rows_affected() != 1 {
            return Err(not_found());
        }
        let (root,edited):(Option<i64>,Option<i64>)=sqlx::query_as("UPDATE messages SET media_id=$4,
            media_filename=$5,media_removed=0,media_spoiler=$6,media_expires_at=$7,media_size=$8,media_alt=$9
            WHERE id=$1 AND author=$2 AND channel_id=$3 AND media_id IS NULL AND media_removed=1
            AND media_filename=$10 AND body IS NULL AND e2ee=0 AND expires_at IS NULL
            RETURNING thread_root_id,edited_at")
            .bind(self.message).bind(&self.author).bind(self.channel).bind(id).bind(&file.name)
            .bind(i64::from(file.spoiler)).bind(expires).bind(file.size as i64)
            .bind(&file.alt).bind(UNAVAILABLE).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
        index(&mut tx, id, file, hashes).await?;
        let linked = sqlx::query(
            "UPDATE fed_room_files SET media=$4 WHERE room=$1 AND event=$2 AND attempts=$3
            AND message=$5 AND sha256=$6 AND media IS NULL",
        )
        .bind(&self.room)
        .bind(&self.event)
        .bind(self.attempt)
        .bind(id)
        .bind(self.message)
        .bind(&file.sha256)
        .execute(&mut *tx)
        .await?;
        if linked.rows_affected() != 1 {
            return Err(not_found());
        }
        capacity::room_store(state, &mut tx, 0).await?;
        tx.commit().await?;
        state.hub.broadcast(WsEvent::MessageUpdated {
            server: Some(self.server.clone()),
            channel_id: Some(self.channel),
            dm_users: Vec::new(),
            update: Updated::stub(self.message, root, edited),
        });
        Ok(())
    }
}
