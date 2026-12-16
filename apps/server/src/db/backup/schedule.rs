//! Only a successful encrypted backup may retire a previous one. The root keys stay
//! out of the archive and have to be backed up separately, as with "db backup".
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use super::{Recipient, backup, folder, recipients};
use crate::config::AppConfig;

pub(crate) struct Schedule {
    file: PathBuf,
    targets: Vec<Recipient>,
    every: Duration,
    keep: usize,
}

impl Schedule {
    pub(crate) fn load(config: &AppConfig) -> Result<Option<Self>> {
        let hours = config.limits.sqlite_backup_hours;
        if hours == 0 {
            return Ok(None);
        }
        let Some(file) = crate::db::sqlite_file(config.database_url()) else {
            bail!(
                "SQLITE_BACKUP_HOURS requires a SQLite file. On Postgres use pg_dump or managed backups."
            );
        };
        let targets = recipients(&config.backup_recipients)
            .map_err(|_| anyhow::anyhow!("BACKUP_RECIPIENTS expects age X25519 public keys"))?;
        if targets.is_empty() {
            bail!("Set BACKUP_RECIPIENTS before enabling SQLITE_BACKUP_HOURS");
        }
        Ok(Some(Self {
            file,
            targets,
            every: Duration::from_secs(hours * 3600),
            keep: config.limits.sqlite_backup_keep,
        }))
    }

    /// Multiple databases may use the same directory. Group rotation by the stable
    /// instance id, without writing it or a database URL into a file name.
    fn directory(&self, id: &str) -> PathBuf {
        let key = hex::encode(&Sha256::digest(id.as_bytes())[..12]);
        folder(&self.file).join("backups").join(key)
    }

    async fn write(&self, dir: &Path, now: i64) -> Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        for folder in [folder(dir), dir] {
            match builder.create(folder) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !folder.symlink_metadata()?.is_dir() {
                        bail!("Automatic backup path is not a directory");
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        let out = dir.join(format!("rchat-{now:020}.age"));
        backup(&self.file, &out, &self.targets, None).await?;
        for (at, path) in archives(dir)?.into_iter().rev().skip(self.keep) {
            // Never delete the new copy on a backwards clock step.
            if at < now {
                std::fs::remove_file(path).context("could not remove a previous backup")?;
            }
        }
        Ok(())
    }

    pub(crate) async fn run(self, id: String) {
        let dir = self.directory(&id);
        let schedule = Arc::new(self);
        // A restart neither postpones an overdue backup nor makes another on every boot.
        let latest = archives(&dir).ok().and_then(|mut files| files.pop());
        let elapsed = latest
            .map(|(at, _)| Duration::from_secs(crate::db::now().saturating_sub(at).max(0) as u64))
            .unwrap_or(schedule.every);
        let mut wait = schedule.every.saturating_sub(elapsed);
        loop {
            tokio::time::sleep(wait).await;
            let copy = schedule.clone();
            let dest = dir.clone();
            // Compression, hashing and age encryption are synchronous. Keep that work off
            // the HTTP workers and await it before scheduling the next copy.
            let result = tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current().block_on(copy.write(&dest, crate::db::now()))
            })
            .await;
            wait = match result {
                Ok(Ok(())) => {
                    tracing::info!("Encrypted SQLite backup complete");
                    schedule.every
                }
                error => {
                    tracing::error!("SQLite backup or retention failed: {error:?}");
                    Duration::from_secs(15 * 60)
                }
            };
        }
    }
}

/// A manual archive, partial file, directory or symbolic link is never a candidate.
fn archives(dir: &Path) -> Result<Vec<(i64, PathBuf)>> {
    let mut files = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        let Some(stamp) = name
            .to_str()
            .and_then(|s| s.strip_prefix("rchat-"))
            .and_then(|s| s.strip_suffix(".age"))
            .filter(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<i64>().ok())
        else {
            continue;
        };
        if item.file_type()?.is_file() {
            files.push((stamp, item.path()));
        }
    }
    files.sort_unstable_by_key(|(stamp, _)| *stamp);
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use age::secrecy::ExposeSecret;

    #[test]
    fn a_schedule_never_writes_a_plaintext_backup() {
        let config = AppConfig::from_map(&[("SQLITE_BACKUP_HOURS", "1")]).unwrap();
        assert!(Schedule::load(&config).is_err());
        assert!(Schedule::load(&AppConfig::defaults()).unwrap().is_none());
        let config = AppConfig::from_map(&[
            ("DATABASE_URL", "postgres://db/app"),
            ("SQLITE_BACKUP_HOURS", "1"),
        ])
        .unwrap();
        assert!(Schedule::load(&config).is_err());
    }

    #[tokio::test]
    async fn rotation_keeps_only_the_latest_complete_automatic_archives() {
        let file = crate::db::temp_db_path("schedule");
        let db = crate::db::open(file.to_str()).await.unwrap();
        #[allow(deprecated)]
        let identity = age::x25519::Identity::generate();
        let user = identity.to_public().to_string();
        let config = AppConfig::from_map(&[
            ("DATABASE_URL", file.to_str().unwrap()),
            ("SQLITE_BACKUP_HOURS", "1"),
            ("SQLITE_BACKUP_KEEP", "2"),
            ("BACKUP_RECIPIENTS", user.as_str()),
        ])
        .unwrap();
        let schedule = Schedule::load(&config).unwrap().unwrap();
        let dir = file.with_extension("db.backups").join("test");
        schedule.write(&dir, 100).await.unwrap();
        for name in [
            "manual.age",
            "rchat-1.age",
            "rchat-00000000000000000000.age.partial",
        ] {
            std::fs::write(dir.join(name), b"leave this file").unwrap();
        }
        schedule.write(&dir, 200).await.unwrap();
        schedule.write(&dir, 300).await.unwrap();
        assert!(schedule.write(&dir, 300).await.is_err());
        let files = archives(&dir).unwrap();
        assert_eq!(files.iter().map(|f| f.0).collect::<Vec<_>>(), [200, 300]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
        let ids = super::super::identities(identity.to_string().expose_secret()).unwrap();
        let manifest = super::super::open(&files[1].1, &ids, None, &[]).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].path, super::super::DATABASE);
        crate::db::close(&db).await;
    }
}
