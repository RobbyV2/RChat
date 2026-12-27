use super::{ApiError, Tx, schema, unavailable};
use crate::{db, infrastructure::placement::engines::Engines};
use anyhow::{Result, ensure};
use sqlx::any::AnyPoolOptions;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// DSNs are start configuration only. Each clone shares the same pools.
#[derive(Clone, Default)]
pub(crate) struct Pools(Arc<BTreeMap<String, Shard>>);

pub(super) struct Shard {
    db: db::Db,
    owner: String,
    pub(super) id: String,
}

impl Pools {
    pub(crate) async fn open(primary: &db::Db, engines: &Engines) -> Result<Self> {
        let count = engines.partitions();
        ensure!(
            matches!(count, 0 | 8 | 16 | 32 | 64),
            "Invalid APPS_PARTITIONS"
        );
        let mut opened = BTreeMap::new();
        for (i, (key, url)) in engines.external().enumerate() {
            // Discard the entire source error chain. A driver error can
            // include a DSN, credential, local path or server-supplied text.
            let shard = Shard::open(primary, key, url, count).await.map_err(|_| {
                anyhow::anyhow!(
                    "Cannot open app database {}. Check APPS_DATABASE_URL, availability and the database identity.",
                    i + 1
                )
            })?;
            opened.insert(key.to_owned(), shard);
        }
        Ok(Self(Arc::new(opened)))
    }

    pub(crate) async fn close(&self) {
        for shard in self.0.values() {
            shard.db.close().await;
        }
    }

    pub(super) fn get(&self, engine: &str) -> Result<&Shard, ApiError> {
        self.0
            .get(engine)
            .filter(|s| !s.db.is_closed())
            .ok_or_else(unavailable)
    }
}

impl Shard {
    async fn open(primary: &db::Db, engine: &str, url: &str, partitions: u32) -> Result<Self> {
        let sqlite = url.starts_with("sqlite:");
        ensure!(engine.starts_with("sql:db:"), "Invalid external engine");
        if sqlite {
            ensure!(
                db::sqlite_file(Some(url)).is_some(),
                "Expected a persistent file"
            );
        } else {
            let parsed = url::Url::parse(url)?;
            ensure!(
                matches!(parsed.scheme(), "postgres" | "postgresql")
                    && parsed.host_str().is_some()
                    && parsed.path().len() > 1
                    && parsed.fragment().is_none()
                    && !parsed.query_pairs().any(|(key, _)| {
                        let key = key.to_ascii_lowercase();
                        matches!(
                            key.as_str(),
                            "options"
                                | "search_path"
                                | "hostaddr"
                                | "host"
                                | "port"
                                | "dbname"
                                | "database"
                                | "service"
                        ) || key.starts_with("options[")
                    }),
                "Unsupported app database destination"
            );
        }
        let owner: String =
            sqlx::query_scalar("SELECT value FROM settings WHERE key='instance_id'")
                .fetch_one(primary)
                .await?;
        ensure!(!owner.is_empty(), "Missing instance identity");
        let expected: Option<String> =
            sqlx::query_scalar("SELECT database_id FROM app_sql_databases WHERE engine=$1")
                .bind(engine)
                .fetch_optional(primary)
                .await?;
        let limits = db::opened_limits(primary);
        let max = if sqlite {
            1
        } else {
            db::writer_connections(false, limits.database_max_connections)
        };
        let timeout = limits.database_statement_timeout_secs;
        let db = AnyPoolOptions::new()
            .max_connections(max)
            .acquire_timeout(Duration::from_secs(limits.acquire_timeout_secs()))
            .after_connect(move |conn, _| {
                Box::pin(async move {
                    if sqlite {
                        for sql in [
                            "PRAGMA foreign_keys=ON",
                            "PRAGMA busy_timeout=5000",
                            "PRAGMA secure_delete=ON",
                        ] {
                            sqlx::query(sql).execute(&mut *conn).await?;
                        }
                    } else {
                        // The credential's default schema can change on
                        // rotation. Never let that select a new set of tables.
                        sqlx::query("SET search_path = public, pg_temp")
                            .execute(&mut *conn)
                            .await?;
                        if timeout != 0 {
                            sqlx::query(sqlx::AssertSqlSafe(format!(
                                "SET statement_timeout = '{timeout}s'"
                            )))
                            .execute(&mut *conn)
                            .await?;
                        }
                    }
                    Ok(())
                })
            })
            .connect(url)
            .await?;
        let id = schema::initialize(&db, &owner, engine, expected.as_deref(), partitions).await?;
        Ok(Self { db, owner, id })
    }

    /// Verify every checked-out connection, including one reconnected
    /// after the database was moved or replaced while this copy was up.
    pub(super) async fn begin(&self, engine: &str) -> Result<Tx, ApiError> {
        let mut tx = db::begin_write(&self.db).await.map_err(|_| unavailable())?;
        sqlx::query(
            "SELECT 1 FROM rchat_app_database WHERE singleton=1 AND version=1
             AND owner_id=$1 AND engine=$2 AND database_id=$3",
        )
        .bind(&self.owner)
        .bind(engine)
        .bind(&self.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| unavailable())?;
        Ok(tx)
    }
}
