//! A running instance shares the lock with other copies. Moving its data needs it alone.

use super::{SCHEMA_VERSION, migrate, pool};
use crate::config::AppConfig;
use anyhow::{Context, Result, ensure};
use sqlx::{AnyConnection, Connection};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

const MOVE_LOCK: i64 = 0x7263_6861_7402;
const BUSY: &str = "The database is in use. Stop every server and wait for other moves to finish.";

/// The coordination file next to a SQLite database.
pub fn sqlite_lock_path(path: &Path) -> PathBuf {
    let mut lock = path.as_os_str().to_owned();
    lock.push(".rchat.lock");
    lock.into()
}

fn lock_file(path: &Path, exclusive: bool) -> Result<File> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let lock = sqlite_lock_path(&canonical);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock)?;
    if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .context(BUSY)?;
    Ok(file)
}

async fn postgres(conn: &mut AnyConnection, exclusive: bool) -> Result<()> {
    let query = if exclusive {
        "SELECT CAST(CASE WHEN pg_try_advisory_lock($1) THEN 1 ELSE 0 END AS BIGINT)"
    } else {
        "SELECT CAST(CASE WHEN pg_try_advisory_lock_shared($1) THEN 1 ELSE 0 END AS BIGINT)"
    };
    let held: i64 = sqlx::query_scalar(query)
        .bind(MOVE_LOCK)
        .fetch_one(conn)
        .await?;
    ensure!(held == 1, BUSY);
    Ok(())
}

pub(crate) struct Online {
    _file: Option<File>,
    _session: Option<AnyConnection>,
}

pub(crate) async fn online(url: Option<&str>) -> Result<Online> {
    let address = pool::connect_url(url);
    if address.starts_with("sqlite:") {
        return Ok(Online {
            _file: super::sqlite_file(url)
                .map(|path| lock_file(&path, false))
                .transpose()?,
            _session: None,
        });
    }
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect(&address).await?;
    postgres(&mut conn, false).await?;
    Ok(Online {
        _file: None,
        _session: Some(conn),
    })
}

pub(crate) struct Offline {
    pub(crate) conn: AnyConnection,
    _file: Option<File>,
}

impl Offline {
    pub(super) async fn target(url: &str) -> Result<Self> {
        Self::connect(Some(url), true).await
    }

    async fn open(url: Option<&str>) -> Result<Self> {
        Self::connect(url, false).await
    }

    async fn connect(url: Option<&str>, create: bool) -> Result<Self> {
        let address = pool::connect_url(url);
        let file = if address.starts_with("sqlite:") {
            let path =
                super::sqlite_file(url).context("A move requires a SQLite database file.")?;
            ensure!(
                create || path.is_file(),
                "The source database file does not exist."
            );
            Some(lock_file(&path, true)?)
        } else {
            None
        };
        sqlx::any::install_default_drivers();
        let mut conn = AnyConnection::connect(&address).await?;
        if file.is_some() {
            sqlx::query("PRAGMA foreign_keys=ON")
                .execute(&mut conn)
                .await?;
        } else {
            postgres(&mut conn, true).await?;
        }
        Ok(Self { conn, _file: file })
    }

    pub(crate) async fn source(config: &AppConfig) -> Result<Self> {
        ensure!(
            crate::server::probe::health(config, true).await.is_err(),
            BUSY
        );
        let mut db = Self::open(config.database_url()).await?;
        ensure!(
            migrate::schema_version(&mut db.conn).await? == SCHEMA_VERSION,
            "Run server db migrate before moving data."
        );
        Ok(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn locks(url: &str) {
        let db = super::super::open(Some(url)).await.unwrap();
        let first = online(Some(url)).await.unwrap();
        let second = online(Some(url)).await.unwrap();
        assert!(Offline::open(Some(url)).await.is_err());
        drop(first);
        assert!(Offline::open(Some(url)).await.is_err());
        drop(second);
        let held = Offline::open(Some(url)).await.unwrap();
        assert!(online(Some(url)).await.is_err());
        assert!(Offline::open(Some(url)).await.is_err());
        drop(held);
        drop(online(Some(url)).await.unwrap());
        super::super::close(&db).await;
    }

    #[tokio::test]
    async fn only_an_idle_instance_allows_a_move() {
        let file = super::super::temp_db_path("offline");
        locks(file.to_str().unwrap()).await;
        if let Some(pg) = crate::api::test_util::pg_temp("offline").await {
            locks(&pg.url).await;
        }
    }
}
