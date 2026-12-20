use super::{MEDIA_TTL_SECS, SWEEP_BATCH, files, s3_delete, s3_key, sealed, sweep_batch};
use crate::config::{AppConfig, MediaStore};
use crate::crypt::media::{MediaKey, ObjectReader, chunk_len, chunks};
use crate::crypt::ring::Ring;
use crate::db::{cli, now};
use anyhow::{Result, ensure};
use futures_util::TryStreamExt;
use sqlx::{AnyConnection, Row};
use std::io::Write;

#[derive(Debug, clap::Subcommand)]
pub enum StorageCommand {
    /// Check upload records, stored bytes and unreferenced objects without changing them.
    Verify,
    /// Remove expired uploads using the server's retention rules.
    Gc {
        /// Count eligible uploads without modifying storage.
        #[arg(long)]
        dry_run: bool,
        /// Only remove uploads that expired at least this many seconds ago.
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(i64).range(0..))]
        older_than: i64,
    },
}

pub async fn run(config: &AppConfig, command: StorageCommand, mut out: impl Write) -> Result<u8> {
    let code = match command {
        StorageCommand::Verify => {
            let store = config.s3().await?;
            let ring = Ring::load(&config.encryption, config.database_url())?;
            cli::snapshot(config, async |conn, _| {
                verify(conn, &ring, store.as_ref(), &mut out).await
            })
            .await?
            .ok_or_else(|| anyhow::anyhow!("No database to verify"))?
        }
        StorageCommand::Gc {
            dry_run,
            older_than,
        } => {
            let at = now().saturating_sub(older_than);
            let count = cli::snapshot(config, async |conn, _| {
                Ok(files::expired_count(conn, at, MEDIA_TTL_SECS).await?)
            })
            .await?
            .ok_or_else(|| anyhow::anyhow!("No database to clean"))?;
            if dry_run || count == 0 {
                writeln!(out, "{count} expired uploads eligible for removal.")?;
            } else {
                let store = config.s3().await?;
                let n = cli::with_db(config, cli::Keys::Load, async |db| {
                    collect(db, store.as_ref(), at).await
                })
                .await?;
                writeln!(out, "Removed {n} expired uploads.")?;
            }
            0
        }
    };
    out.flush()?;
    Ok(code)
}

async fn collect(db: &crate::db::Db, store: Option<&MediaStore>, at: i64) -> Result<u64> {
    if store.is_none() {
        let remote = sqlx::query(
            "SELECT 1 FROM media m WHERE data IS NULL AND size > 0 AND NOT EXISTS
              (SELECT 1 FROM media_chunks WHERE media_id=m.id) LIMIT 1",
        )
        .fetch_optional(db)
        .await?;
        ensure!(
            remote.is_none(),
            "Configure the upload bucket before removing expired uploads."
        );
    }
    let mut removed = 0;
    loop {
        let (ids, _) = sweep_batch(db, at).await?;
        removed += ids.len() as u64;
        let mut failures = 0;
        for id in &ids {
            if !valid_id(id) || !s3_delete(store.map(MediaStore::current).as_deref(), id).await {
                failures += 1;
            }
        }
        ensure!(
            failures == 0,
            "Removed {removed} expired uploads, but {failures} bucket cleanups failed. Run storage verify."
        );
        if ids.len() < SWEEP_BATCH as usize {
            return Ok(removed);
        }
    }
}

struct Upload {
    id: String,
    size: i64,
    inline: Option<i64>,
    parts: i64,
    sealed: Option<i64>,
    facts: Option<Vec<u8>>,
}

impl Upload {
    async fn page(conn: &mut AnyConnection, after: Option<&str>) -> Result<Vec<Self>> {
        sqlx::query(
            "SELECT id, size, CAST(length(data) AS BIGINT),
                (SELECT COUNT(*) FROM media_chunks WHERE media_id=m.id), seal_key, name_sealed
             FROM media m WHERE CAST($1 AS TEXT) IS NULL OR id > $1 ORDER BY id LIMIT 100",
        )
        .bind(after)
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|r| {
            Ok(Self {
                id: r.try_get(0)?,
                size: r.try_get(1)?,
                inline: r.try_get(2)?,
                parts: r.try_get(3)?,
                sealed: r.try_get(4)?,
                facts: r.try_get(5)?,
            })
        })
        .collect()
    }

    fn local(&self) -> bool {
        self.inline.is_some() || self.parts > 0
    }

    fn object(&self) -> String {
        match self.sealed {
            Some(_) => sealed::sealed_key(&self.id),
            None => s3_key(&self.id),
        }
    }

    async fn key(&self, conn: &mut AnyConnection, ring: &Ring) -> Result<Option<MediaKey>> {
        let Some(kid) = self.sealed else {
            return Ok(None);
        };
        let key = MediaKey::named_on(ring, conn, u32::try_from(kid)?)
            .await?
            .ok_or_else(|| anyhow::anyhow!("upload key unavailable"))?;
        ensure!(
            self.facts
                .as_deref()
                .and_then(|bytes| key.open_facts(&self.id, bytes))
                .is_some(),
            "unreadable upload metadata"
        );
        Ok(Some(key))
    }

    async fn check(
        &self,
        conn: &mut AnyConnection,
        ring: &Ring,
        store: Option<&MediaStore>,
    ) -> Result<()> {
        ensure!(valid_id(&self.id), "invalid upload id");
        let size = u64::try_from(self.size)?;
        let key = self.key(conn, ring).await?;
        if let Some(len) = self.inline {
            ensure!(
                len == self.size && key.is_none() && self.parts == 0,
                "inconsistent inline data"
            );
        } else if self.local() {
            let total = chunks(size);
            ensure!(self.parts as u64 == total, "wrong number of chunks");
            let mut rows =
                sqlx::query("SELECT seq, data FROM media_chunks WHERE media_id=$1 ORDER BY seq")
                    .bind(&self.id)
                    .fetch(conn);
            for seq in 0..total {
                let row = rows
                    .try_next()
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("missing chunk"))?;
                ensure!(
                    row.try_get::<i64, _>(0)? == seq as i64,
                    "missing chunk {seq}"
                );
                let data: Vec<u8> = row.try_get(1)?;
                let plain = match &key {
                    Some(k) => k
                        .open_chunk(&self.id, seq, total, &data)
                        .map_err(|_| anyhow::anyhow!("unreadable chunk {seq}"))?,
                    None => data,
                };
                ensure!(
                    plain.len() == chunk_len(size, seq),
                    "wrong size for chunk {seq}"
                );
            }
        } else if size > 0 {
            let store =
                store.ok_or_else(|| anyhow::anyhow!("no local data or configured bucket"))?;
            let mut stream = store
                .current()
                .get_object_stream(self.object())
                .await
                .map_err(|_| anyhow::anyhow!("missing or inaccessible object"))?;
            ensure!(stream.status_code == 200, "object unavailable");
            let mut reader = key.map(|k| ObjectReader::new(&self.id, size, k));
            let mut received = 0;
            while let Some(bytes) = stream
                .bytes
                .try_next()
                .await
                .map_err(|_| anyhow::anyhow!("object read failed"))?
            {
                received += bytes.len() as u64;
                if let Some(reader) = reader.as_mut() {
                    reader
                        .feed(&bytes)
                        .map_err(|_| anyhow::anyhow!("unreadable object"))?;
                } else {
                    ensure!(received <= size, "oversized object");
                }
            }
            ensure!(
                reader
                    .as_ref()
                    .map_or(received == size, ObjectReader::finished),
                "incomplete object"
            );
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

async fn unreferenced(
    conn: &mut AnyConnection,
    store: &MediaStore,
    out: &mut impl Write,
) -> Result<u64> {
    let mut count = 0;
    for prefix in ["media/", "sealed/"] {
        let mut token = None;
        loop {
            let (page, status) = store
                .current()
                .list_page(prefix.to_owned(), None, token.clone(), None, Some(200))
                .await?;
            ensure!(status == 200, "Could not list upload objects");
            for object in page.contents {
                let Some(id) = object.key.strip_prefix(prefix).filter(|id| valid_id(id)) else {
                    continue;
                };
                let row = sqlx::query(
                    "SELECT seal_key, plain_object FROM media m WHERE id=$1 AND data IS NULL
                        AND NOT EXISTS (SELECT 1 FROM media_chunks WHERE media_id=m.id)",
                )
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?;
                let expected = match row {
                    None => false,
                    Some(row) => {
                        (prefix == "sealed/") == row.try_get::<Option<i64>, _>(0)?.is_some()
                            || prefix == "media/" && row.try_get::<Option<i64>, _>(1)?.is_some()
                    }
                };
                if !expected {
                    count += 1;
                    writeln!(out, "Unreferenced object {}", object.key)?;
                }
            }
            if !page.is_truncated {
                break;
            }
            ensure!(
                page.next_continuation_token.is_some() && page.next_continuation_token != token,
                "Incomplete upload listing"
            );
            token = page.next_continuation_token;
        }
    }
    Ok(count)
}

async fn verify(
    conn: &mut AnyConnection,
    ring: &Ring,
    store: Option<&MediaStore>,
    out: &mut impl Write,
) -> Result<u8> {
    let mut after = None;
    let mut checked = 0_u64;
    let mut problems = 0_u64;
    loop {
        let files = Upload::page(conn, after.as_deref()).await?;
        if files.is_empty() {
            break;
        }
        for file in files {
            checked += 1;
            if let Err(error) = file.check(conn, ring, store).await {
                problems += 1;
                writeln!(out, "Upload {:?}: {error}", file.id)?;
            }
            after = Some(file.id);
        }
    }
    let stray: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM media_chunks c WHERE NOT EXISTS
        (SELECT 1 FROM media WHERE id=c.media_id)",
    )
    .fetch_one(&mut *conn)
    .await?;
    if stray > 0 {
        writeln!(out, "{stray} unreferenced chunks")?;
        problems += stray as u64;
    }
    if let Some(store) = store {
        problems += unreferenced(conn, store, out).await?;
    }
    writeln!(out, "Checked {checked} uploads. Found {problems} problems.")?;
    Ok(u8::from(problems != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::each_db_keyed;
    use crate::crypt::media::Facts;

    #[tokio::test]
    async fn verify_checks_the_chunk_number_length_and_seal() {
        for (state, db) in each_db_keyed("check_objects").await {
            let mut conn = state.db.acquire().await.unwrap();
            let ring = crate::db::ring(&state.db);
            let key = sealed::key_on(&state.db, &mut conn).await.unwrap();
            let id = "ab".repeat(16);
            sqlx::query("INSERT INTO media(id, filename, mime, size, uploaded_at) VALUES($1, '', 'text/plain', 3, 1)")
                .bind(&id).execute(&mut *conn).await.unwrap();
            files::set_sealed(&mut conn, &id, &key, &Facts::default())
                .await
                .unwrap();
            for (seq, record, expected) in [
                (0, key.seal_chunk(&id, 0, 1, b"abc"), 0),
                (1, key.seal_chunk(&id, 0, 1, b"abc"), 1),
                (0, key.seal_chunk(&id, 0, 1, b"ab"), 1),
                (0, key.seal_chunk("other", 0, 1, b"abc"), 1),
                (0, Vec::new(), 1),
            ] {
                files::clear_chunks(&mut conn, &id).await.unwrap();
                if !record.is_empty() {
                    files::add_chunk(&mut conn, &id, seq, record).await.unwrap();
                }
                let mut output = Vec::new();
                assert_eq!(
                    verify(&mut conn, &ring, None, &mut output).await.unwrap(),
                    expected,
                    "{}",
                    String::from_utf8_lossy(&output)
                );
            }
            drop(conn);
            db.done(state).await;
        }
    }

    #[tokio::test]
    async fn cleanup_preview_and_sweep_use_the_same_deadlines_across_batches() {
        for (state, db) in each_db_keyed("clean_uploads").await {
            let at = MEDIA_TTL_SECS + 100;
            let mut tx = state.db.begin().await.unwrap();
            for i in 0..=SWEEP_BATCH + 2 {
                sqlx::query("INSERT INTO media(id, filename, mime, size, uploaded_at, ttl) VALUES($1, '', 'text/plain', 1, 100, $2)")
                    .bind(format!("{i:032x}"))
                    .bind(match i {0 => Some(0_i64), 1 => Some(MEDIA_TTL_SECS + 1), _ => None})
                    .execute(&mut *tx).await.unwrap();
                files::add_chunk(&mut tx, &format!("{i:032x}"), 0, vec![1])
                    .await
                    .unwrap();
            }
            assert_eq!(
                files::expired_count(&mut tx, at - 1, MEDIA_TTL_SECS)
                    .await
                    .unwrap(),
                0
            );
            assert_eq!(
                files::expired_count(&mut tx, at, MEDIA_TTL_SECS)
                    .await
                    .unwrap(),
                SWEEP_BATCH + 1
            );
            tx.commit().await.unwrap();
            assert_eq!(
                collect(&state.db, None, at).await.unwrap(),
                SWEEP_BATCH as u64 + 1
            );
            assert_eq!(collect(&state.db, None, at).await.unwrap(), 0);
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM media_chunks")
                    .fetch_one(&state.db)
                    .await
                    .unwrap(),
                2
            );
            db.done(state).await;
        }
    }
}
