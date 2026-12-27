use super::{
    AppConfig, Destination, MediaKey, MediaStore, Ring, Upload, chunk_len, chunks, files, valid_id,
};
use crate::crypt::{
    HEADER_LEN, MAGIC, SERVER_RECORD,
    media::{FRAME_OVERHEAD, OBJECT_HEADER},
};
use crate::db::offline::Offline;
use anyhow::{Context, Result, ensure};
use futures_util::TryStreamExt;
use s3::error::S3Error;
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Connection, Row};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::io::StreamReader;

pub(super) async fn check(
    file: &Upload,
    size: u64,
    key: Option<MediaKey>,
    conn: &mut AnyConnection,
    store: Option<&MediaStore>,
) -> Result<()> {
    let item = Item { file, size, key };
    if file.local() {
        item.local_bytes(conn, tokio::io::sink()).await?;
    } else if size > 0 {
        let store = store.context("no local data or configured bucket")?;
        item.bucket_hash(store, None)
            .await
            .context("bucket read failed")?
            .context("missing object")?;
    }
    Ok(())
}

pub(super) async fn run(config: &AppConfig, to: Destination) -> Result<u64> {
    let mut source = Offline::source(config).await?;
    let ring = Ring::load(&config.encryption, config.database_url())?;
    let store = config
        .s3()
        .await?
        .context("Configure the S3 bucket for the move.")?;
    transfer(&mut source.conn, &ring, &store, to).await
}

async fn transfer(
    conn: &mut AnyConnection,
    ring: &Ring,
    store: &MediaStore,
    to: Destination,
) -> Result<u64> {
    let pending = sqlx::query("SELECT 1 FROM media WHERE plain_object IS NOT NULL LIMIT 1")
        .fetch_optional(&mut *conn)
        .await?;
    ensure!(
        pending.is_none(),
        "Let the running server finish sealing uploads before moving them."
    );
    let mut moved = 0;
    let mut after = None;
    loop {
        let rows = Upload::page(conn, after.as_deref()).await?;
        if rows.is_empty() {
            return Ok(moved);
        }
        for file in rows {
            // A default-backend migration never changes a file's group store.
            if file.store.is_some() {
                after = Some(file.id);
                continue;
            }
            ensure!(valid_id(&file.id), "Invalid upload id.");
            let mut tx = conn.begin().await?;
            let size = u64::try_from(file.size)?;
            let key = file.key(&mut tx, ring).await?;
            let item = Item {
                file: &file,
                key,
                size,
            };
            let remove_object = item.copy(&mut tx, store, to).await.with_context(|| {
                format!(
                    "Could not move upload {}. Rerun the move to resume.",
                    file.id
                )
            })?;
            tx.commit().await?;
            if remove_object {
                store
                    .current()
                    .delete_object(file.object())
                    .await
                    .context("Database copy complete. Rerun the move to finish bucket cleanup.")?;
            }
            if remove_object || (to == Destination::S3 && file.local() && size > 0) {
                moved += 1;
            }
            after = Some(file.id);
        }
    }
}

struct Item<'a> {
    file: &'a Upload,
    key: Option<MediaKey>,
    size: u64,
}

type Hash = [u8; 32];

impl Item<'_> {
    async fn copy(
        &self,
        conn: &mut AnyConnection,
        store: &MediaStore,
        to: Destination,
    ) -> Result<bool> {
        if self.size == 0 {
            ensure!(
                self.file.parts == 0 && self.file.inline.unwrap_or_default() == 0,
                "Invalid empty upload"
            );
            return Ok(false);
        }
        let local = self.file.local();
        let existing = self
            .bucket_hash(
                store,
                (!local && to == Destination::Local).then_some(&mut *conn),
            )
            .await?;
        if !local {
            existing.context("The source object is missing")?;
            if to == Destination::S3 {
                return Ok(false);
            }
        }
        let expected = self.local_bytes(conn, tokio::io::sink()).await?;
        let remote = match existing {
            Some(hash) => hash,
            None if to == Destination::Local && local => return Ok(false),
            None if to == Destination::Local => anyhow::bail!("The source object is missing"),
            None => {
                let (send, mut receive) = tokio::io::duplex(super::super::MEDIA_CHUNK);
                let upload = async {
                    store
                        .current()
                        .put_object_stream_with_content_type(
                            &mut receive,
                            self.file.object(),
                            super::super::NEUTRAL_MIME,
                        )
                        .await?;
                    Ok::<_, anyhow::Error>(())
                };
                let (sent, ()) = tokio::try_join!(self.local_bytes(conn, send), upload)?;
                ensure!(sent == expected, "The source changed during the move");
                self.bucket_hash(store, None)
                    .await?
                    .context("Missing uploaded object")?
            }
        };
        ensure!(
            expected == remote,
            "The database and bucket copies have different SHA-256 digests"
        );
        if to == Destination::S3 {
            files::clear_chunks(conn, &self.file.id).await?;
            sqlx::query("UPDATE media SET data=NULL WHERE id=$1")
                .bind(&self.file.id)
                .execute(&mut *conn)
                .await?;
        }
        Ok(to == Destination::Local)
    }

    /// The same encrypted frames appear under one object header in S3 and a header per record in SQL.
    async fn local_bytes(
        &self,
        conn: &mut AnyConnection,
        mut out: impl AsyncWrite + Unpin,
    ) -> Result<Hash> {
        let mut hash = Sha256::new();
        let total = chunks(self.size);
        if let Some(len) = self.file.inline {
            ensure!(
                self.key.is_none() && self.file.parts == 0 && len == self.file.size,
                "Conflicting upload records"
            );
            let data: Vec<u8> = sqlx::query_scalar("SELECT data FROM media WHERE id=$1")
                .bind(&self.file.id)
                .fetch_one(conn)
                .await?;
            ensure!(data.len() as u64 == self.size, "Wrong inline size");
            hash.update(&data);
            out.write_all(&data).await?;
        } else {
            if let Some(key) = &self.key {
                let header = key.object_prefix(total.try_into()?);
                hash.update(header);
                out.write_all(&header).await?;
            }
            let mut rows =
                sqlx::query("SELECT seq, data FROM media_chunks WHERE media_id=$1 ORDER BY seq")
                    .bind(&self.file.id)
                    .fetch(conn);
            let mut seq = 0;
            while let Some(row) = rows.try_next().await? {
                ensure!(
                    seq < total && row.try_get::<i64, _>(0)? == seq as i64,
                    "Missing or unexpected chunk"
                );
                let data: Vec<u8> = row.try_get(1)?;
                let frame = match &self.key {
                    Some(key) => {
                        self.authenticate(key, seq, &data)?;
                        &data[HEADER_LEN..]
                    }
                    None => {
                        ensure!(data.len() == chunk_len(self.size, seq), "Wrong chunk size");
                        data.as_slice()
                    }
                };
                hash.update(frame);
                out.write_all(frame).await?;
                seq += 1;
            }
            ensure!(seq == total, "Incomplete upload");
        }
        Ok(hash.finalize().into())
    }

    fn authenticate(&self, key: &MediaKey, seq: u64, record: &[u8]) -> Result<()> {
        let plain = key
            .open_chunk(&self.file.id, seq, chunks(self.size), record)
            .map_err(|_| anyhow::anyhow!("Unreadable upload chunk"))?;
        ensure!(plain.len() == chunk_len(self.size, seq), "Wrong chunk size");
        Ok(())
    }

    async fn bucket_hash(
        &self,
        store: &MediaStore,
        mut write: Option<&mut AnyConnection>,
    ) -> Result<Option<Hash>> {
        let response = match store.current().get_object_stream(self.file.object()).await {
            Err(S3Error::HttpFailWithBody(404, _)) => return Ok(None),
            result => result?,
        };
        if response.status_code == 404 {
            return Ok(None);
        }
        ensure!(response.status_code == 200, "Unexpected bucket response");
        let mut reader = StreamReader::new(response.bytes.map_err(std::io::Error::other));
        let total = chunks(self.size);
        let mut hash = Sha256::new();
        if let Some(key) = &self.key {
            let mut header = [0; OBJECT_HEADER];
            reader.read_exact(&mut header).await?;
            ensure!(
                header == key.object_prefix(total.try_into()?),
                "Incorrect sealed object header"
            );
            hash.update(header);
        }
        for seq in 0..total {
            let mut record = Vec::new();
            let mut len = chunk_len(self.size, seq);
            if let Some(key) = &self.key {
                record.extend_from_slice(&[MAGIC, SERVER_RECORD]);
                record.extend_from_slice(&key.id().to_be_bytes());
                len += FRAME_OVERHEAD;
            }
            let start = record.len();
            record.resize(start + len, 0);
            reader.read_exact(&mut record[start..]).await?;
            hash.update(&record[start..]);
            if let Some(key) = &self.key {
                self.authenticate(key, seq, &record)?;
            }
            if let Some(conn) = write.as_deref_mut() {
                files::add_chunk(conn, &self.file.id, seq as i64, record).await?;
            }
        }
        ensure!(reader.read(&mut [0]).await? == 0, "Oversized bucket object");
        Ok(Some(hash.finalize().into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::media::{s3_key, s3_stub::Stub, sealed};
    use crate::api::test_util::each_db_keyed;
    use crate::crypt::media::{CHUNK, Facts};

    #[tokio::test]
    async fn copies_both_ways_and_resumes_only_matching_objects() {
        for (state, db) in each_db_keyed("move_objects").await {
            let ring = crate::db::ring(&state.db);
            let mut conn = state.db.acquire().await.unwrap();
            ring.data_key_on(&mut conn, crate::crypt::Purpose::Media)
                .await
                .unwrap()
                .expect("active media key");
            let key = sealed::key_on(&state.db, &mut conn).await.unwrap();
            let (stub, bucket) = Stub::start().await;
            let store = MediaStore::from(bucket);
            let plain = "ab".repeat(16);
            let encrypted = "cd".repeat(16);
            let bytes = vec![17_u8; CHUNK + 5];
            let insert = "INSERT INTO media(id, filename, mime, size, data, uploaded_at)
                   VALUES($1, '', 'text/plain', $2, $3, 1)";
            for (id, data) in [(&plain, Some(bytes.clone())), (&encrypted, None)] {
                sqlx::query(insert)
                    .bind(id)
                    .bind(bytes.len() as i64)
                    .bind(data)
                    .execute(&mut *conn)
                    .await
                    .unwrap();
            }
            files::set_sealed(&mut conn, &encrypted, &key, &Facts::default())
                .await
                .unwrap();
            let mut originals = Vec::new();
            for (n, data) in bytes.chunks(CHUNK).enumerate() {
                let record = key.seal_chunk(&encrypted, n as u64, 2, data);
                files::add_chunk(&mut conn, &encrypted, n as i64, record.clone())
                    .await
                    .unwrap();
                originals.push(record);
            }
            let object = |bytes| ("text/plain".to_string(), bytes);
            stub.put(&s3_key(&plain), object(vec![18; bytes.len()]));
            assert!(
                transfer(&mut conn, &ring, &store, Destination::S3)
                    .await
                    .is_err()
            );
            assert_eq!(stub.object(&s3_key(&plain)).unwrap().1[0], 18);
            let rows = Upload::page(&mut conn, None).await.unwrap();
            assert!(rows.iter().all(Upload::local));
            stub.put(&s3_key(&plain), object(bytes.clone()));
            assert_eq!(
                transfer(&mut conn, &ring, &store, Destination::S3)
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(
                transfer(&mut conn, &ring, &store, Destination::S3)
                    .await
                    .unwrap(),
                0
            );
            let remote = sealed::sealed_key(&encrypted);
            let sealed = stub.object(&remote).unwrap();
            let mut damaged = sealed.clone();
            *damaged.1.last_mut().unwrap() ^= 1;
            stub.put(&remote, damaged);
            assert!(
                transfer(&mut conn, &ring, &store, Destination::Local)
                    .await
                    .is_err()
            );
            assert!(stub.object(&s3_key(&plain)).is_none());
            assert!(stub.object(&remote).is_some());
            assert!(
                files::chunks(&mut *conn, &encrypted)
                    .await
                    .unwrap()
                    .is_empty()
            );
            stub.put(&remote, sealed.clone());
            assert_eq!(
                transfer(&mut conn, &ring, &store, Destination::Local)
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(
                files::chunks(&mut *conn, &plain).await.unwrap().concat(),
                bytes
            );
            assert_eq!(
                files::chunks(&mut *conn, &encrypted).await.unwrap(),
                originals
            );
            assert!(stub.object(&remote).is_none());
            stub.put(&remote, sealed);
            assert_eq!(
                transfer(&mut conn, &ring, &store, Destination::Local)
                    .await
                    .unwrap(),
                1
            );
            assert!(stub.object(&remote).is_none());
            assert_eq!(
                transfer(&mut conn, &ring, &store, Destination::Local)
                    .await
                    .unwrap(),
                0
            );
            drop(conn);
            db.done(state).await;
        }
    }
}
