//! Copy between the two database backends, using one transaction on each side.
use super::{migrate, offline::Offline, schema};
use crate::config::AppConfig;
use crate::crypt::secrets::Supplied;
use anyhow::{Context, Result, ensure};
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, AssertSqlSafe, Connection, Row};

pub(super) async fn run(config: &AppConfig, to: &str) -> Result<String> {
    ensure!(!to.trim().is_empty(), "Specify a destination database.");
    ensure!(
        !to.contains("://")
            || ["postgres://", "postgresql://", "sqlite://"]
                .iter()
                .any(|scheme| to.starts_with(scheme)),
        "Specify a Postgres URL or a SQLite file."
    );
    let mut source = Offline::source(config).await?;
    let sqlite = source.conn.backend_name() == "SQLite";
    ensure!(
        sqlite != super::sqlite_file(Some(to)).is_some(),
        "Choose the other database backend."
    );
    let mut target = Offline::target(to).await.map_err(|_| anyhow::anyhow!("Cannot open the destination exclusively. Check its address and stop any running servers."))?;
    let mut read = source.conn.begin().await?;
    if !sqlite {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *read)
            .await?;
    }
    let mut write = target.conn.begin().await?;
    let result = copy(&mut read, &mut write, sqlite).await;
    read.rollback().await?;
    let summary = match result {
        Ok(summary) => summary,
        Err(error) => {
            write.rollback().await?;
            return Err(error);
        }
    };
    write.commit().await?;
    Ok(summary)
}

async fn copy(
    source: &mut AnyConnection,
    target: &mut AnyConnection,
    sqlite: bool,
) -> Result<String> {
    let empty = if sqlite {
        "SELECT 1 FROM pg_class WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('r','p','v','m','S','f') LIMIT 1"
    } else {
        "SELECT 1 FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' LIMIT 1"
    };
    ensure!(
        sqlx::query(empty)
            .fetch_optional(&mut *target)
            .await?
            .is_none(),
        "The destination must be empty."
    );
    migrate::init_schema(target, !sqlite, None, None, Supplied::default()).await?;
    let tables = tables();
    if sqlite {
        // An escalation can link two reports in both directions.
        defer_links(target, true).await?;
        sqlx::query("SET CONSTRAINTS ALL DEFERRED")
            .execute(&mut *target)
            .await?;
    } else {
        sqlx::query("PRAGMA defer_foreign_keys=ON")
            .execute(&mut *target)
            .await?;
    }
    for &(name, _) in tables.iter().rev() {
        sqlx::query(AssertSqlSafe(format!("DELETE FROM \"{name}\"")))
            .execute(&mut *target)
            .await?;
    }
    // Revisions and update times are part of the copied data. Inserting each
    // profile setting is not an edit. Suspend these triggers in the import
    // transaction only; a rollback restores the destination automatically.
    revision_triggers(target, !sqlite, false).await?;
    let mut checks = Vec::new();
    let mut rows = 0;
    for (name, identity) in tables {
        let table = Table::read(
            if sqlite { &mut *source } else { &mut *target },
            name,
            identity,
        )
        .await?;
        let copied = table
            .scan(source, sqlite, Some(target))
            .await
            .with_context(|| format!("Copy failed in {name}"))?;
        rows += copied.count;
        table.set_sequence(source, target, sqlite).await?;
        checks.push((table, copied));
    }
    revision_triggers(target, !sqlite, true).await?;
    if sqlite {
        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *target)
            .await?;
        defer_links(target, false).await?;
        // A reply can sort before its root. Run the normal date trigger again
        // now that every referenced message is present.
        sqlx::query("UPDATE messages SET thread_root_id=thread_root_id WHERE thread_root_id IS NOT NULL AND search_root_at IS NULL")
            .execute(&mut *target).await?;
    } else {
        ensure!(
            sqlx::query("PRAGMA foreign_key_check")
                .fetch_optional(&mut *target)
                .await?
                .is_none(),
            "An imported reference is missing."
        );
    }
    for (table, expected) in &checks {
        let stored = table.scan(target, !sqlite, None).await?;
        ensure!(
            stored == *expected,
            "Row count or SHA-256 mismatch in {}",
            table.name
        );
    }
    // Search progress belongs to the backend that built the index. In Postgres the
    // insert triggers have already materialized the reply dates checked above.
    sqlx::query("DELETE FROM settings WHERE key IN ('messages_fts_channel_next','messages_fts_channel_done','trigger_version','search_sealed')")
        .execute(&mut *target).await?;
    if sqlite {
        sqlx::query("INSERT INTO settings(key,value) VALUES('messages_fts_channel_next','0')")
            .execute(&mut *target)
            .await?;
        let version = migrate::trigger_version(schema::POSTGRES_TRIGGERS);
        sqlx::query("INSERT INTO settings(key, value) VALUES('trigger_version',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(version).execute(&mut *target).await?;
    } else {
        // SQLite builds its own search index on startup. Its edits do not maintain
        // these Postgres projections, so they must never be carried back as current.
        sqlx::query("UPDATE messages SET grams=NULL, search_root_at=NULL WHERE grams IS NOT NULL OR search_root_at IS NOT NULL")
            .execute(&mut *target).await?;
    }
    Ok(format!(
        "Copied and verified {rows} rows in {} tables. Keep the source and root keys until the new server has been checked.",
        checks.len()
    ))
}

async fn revision_triggers(conn: &mut AnyConnection, sqlite: bool, enabled: bool) -> Result<()> {
    for table in ["profile_servers", "profile_values", "user_policy"] {
        if sqlite && enabled {
            let prefix = format!("CREATE TRIGGER IF NOT EXISTS {table}_rev_insert ");
            let sql = schema::SQLITE_TRIGGERS
                .iter()
                .copied()
                .find(|s| s.starts_with(&prefix))
                .context("Missing policy revision trigger")?;
            sqlx::query(sql).execute(&mut *conn).await?;
        } else {
            let sql = if sqlite {
                format!("DROP TRIGGER {table}_rev_insert")
            } else {
                let mode = if enabled { "ENABLE" } else { "DISABLE" };
                format!("ALTER TABLE {table} {mode} TRIGGER {table}_rev")
            };
            sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

pub(super) fn tables() -> Vec<(&'static str, bool)> {
    schema::schema(true)
        .split(';')
        .filter_map(|stmt| {
            let definition = stmt.trim().strip_prefix("CREATE TABLE IF NOT EXISTS ")?;
            let (name, _) = definition.split_once('(')?;
            Some((name.trim(), definition.contains("AUTOINCREMENT")))
        })
        .collect()
}

async fn defer_links(conn: &mut AnyConnection, deferred: bool) -> Result<()> {
    let links = sqlx::query("SELECT CAST(t.relname AS TEXT), CAST(c.conname AS TEXT)
        FROM pg_constraint c JOIN pg_class t ON t.oid=c.conrelid
        WHERE t.relnamespace=current_schema()::regnamespace AND c.contype='f' AND c.conrelid=c.confrelid")
        .fetch_all(&mut *conn).await?;
    let mode = if deferred {
        "DEFERRABLE"
    } else {
        "NOT DEFERRABLE"
    };
    for row in links {
        let table = identifier(row.try_get(0)?)?;
        let constraint = identifier(row.try_get(1)?)?;
        sqlx::query(AssertSqlSafe(format!(
            "ALTER TABLE {table} ALTER CONSTRAINT {constraint} {mode}"
        )))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

fn identifier(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "Unexpected database identifier"
    );
    Ok(format!("\"{name}\""))
}

#[derive(PartialEq, Eq)]
enum Kind {
    Number,
    Text,
    Bytes,
    Grams,
}

struct Column {
    name: String,
    kind: Kind,
    key: i64,
}

struct Table {
    name: &'static str,
    columns: Vec<Column>,
    identity: bool,
}

#[derive(PartialEq, Eq)]
struct Summary {
    count: u64,
    hash: [u8; 32],
}

impl Table {
    async fn read(conn: &mut AnyConnection, name: &'static str, identity: bool) -> Result<Self> {
        let mut columns = Vec::new();
        for row in sqlx::query("SELECT name, type, pk FROM pragma_table_info($1) ORDER BY cid")
            .bind(name)
            .fetch_all(conn)
            .await?
        {
            let column: &str = row.try_get(0)?;
            let kind = match row.try_get::<&str, _>(1)? {
                "INTEGER" => Kind::Number,
                "TEXT" => Kind::Text,
                "BLOB" if name == "messages" && column == "grams" => Kind::Grams,
                "BLOB" => Kind::Bytes,
                _ => anyhow::bail!("Unsupported column type in {name}"),
            };
            columns.push(Column {
                name: identifier(column)?,
                kind,
                key: row.try_get(2)?,
            });
        }
        ensure!(
            columns.iter().any(|c| c.key == 1),
            "No primary key in {name}"
        );
        Ok(Self {
            name,
            columns,
            identity,
        })
    }

    fn select(&self, sqlite: bool, copying: bool) -> String {
        let fields = self
            .columns
            .iter()
            .map(|c| match c.kind {
                // The Postgres insert trigger derives this from the thread root. Check
                // what it should store against the actual destination value.
                Kind::Number if sqlite && copying && self.name == "messages" && c.name == "\"search_root_at\"" =>
                    "(SELECT root.created_at FROM messages root WHERE root.id = messages.thread_root_id)".to_owned(),
                Kind::Grams => "CAST(grams AS TEXT)".to_owned(),
                _ => c.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(",");
        let mut keys: Vec<_> = self.columns.iter().filter(|c| c.key > 0).collect();
        keys.sort_by_key(|c| c.key);
        let keys = keys
            .iter()
            .map(|c| {
                let collation = match (&c.kind, sqlite) {
                    (Kind::Text, true) => " COLLATE BINARY",
                    (Kind::Text, false) => " COLLATE \"C\"",
                    _ => "",
                };
                format!("{}{collation} NULLS FIRST", c.name)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("SELECT {fields} FROM \"{}\" ORDER BY {keys}", self.name)
    }

    fn insert(&self, sqlite: bool) -> String {
        let names = self
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let values = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let value = format!("${}", i + 1);
                match (&c.kind, sqlite) {
                    (Kind::Grams, false) => format!("CAST(CAST({value} AS TEXT) AS INTEGER[])"),
                    (Kind::Grams, true) => format!("CAST({value} AS BLOB)"),
                    _ => value,
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        let keep_ids = if self.identity && !sqlite {
            " OVERRIDING SYSTEM VALUE"
        } else {
            ""
        };
        format!(
            "INSERT INTO \"{}\" ({names}){keep_ids} VALUES({values})",
            self.name
        )
    }

    async fn scan(
        &self,
        conn: &mut AnyConnection,
        sqlite: bool,
        mut write: Option<&mut AnyConnection>,
    ) -> Result<Summary> {
        let select = self.select(sqlite, write.is_some());
        let insert = self.insert(!sqlite);
        let mut rows = sqlx::query(AssertSqlSafe(select)).fetch(conn);
        let mut hash = Sha256::new();
        let mut count = 0;
        while let Some(row) = rows.try_next().await? {
            let mut stmt = sqlx::query(AssertSqlSafe(insert.as_str()));
            for (i, col) in self.columns.iter().enumerate() {
                stmt = match col.kind {
                    Kind::Number => {
                        let n: Option<i64> = row.try_get(i)?;
                        add(
                            &mut hash,
                            n.map(i64::to_be_bytes).as_ref().map(|v| v.as_slice()),
                        );
                        stmt.bind(n)
                    }
                    Kind::Text | Kind::Grams => {
                        let text: Option<String> = row.try_get(i)?;
                        add(&mut hash, text.as_deref().map(str::as_bytes));
                        stmt.bind(text)
                    }
                    Kind::Bytes => {
                        let bytes: Option<Vec<u8>> = row.try_get(i)?;
                        add(&mut hash, bytes.as_deref());
                        stmt.bind(bytes)
                    }
                };
            }
            if let Some(target) = write.as_deref_mut() {
                stmt.execute(target).await?;
            }
            count += 1;
        }
        Ok(Summary {
            count,
            hash: hash.finalize().into(),
        })
    }

    async fn set_sequence(
        &self,
        source: &mut AnyConnection,
        target: &mut AnyConnection,
        sqlite: bool,
    ) -> Result<()> {
        if !self.identity {
            return Ok(());
        }
        let key = &self
            .columns
            .iter()
            .find(|c| c.key == 1)
            .context("Missing identity column")?
            .name;
        let highest: Option<i64> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT MAX({key}) FROM \"{}\"",
            self.name
        )))
        .fetch_one(&mut *target)
        .await?;
        let column = key.trim_matches('"');
        let prior = if sqlite {
            sqlx::query_scalar::<_, i64>(
                "SELECT CAST(seq AS BIGINT) FROM sqlite_sequence WHERE name=$1",
            )
            .bind(self.name)
            .fetch_optional(source)
            .await?
        } else {
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT pg_sequence_last_value(CAST(pg_get_serial_sequence($1,$2) AS regclass))",
            )
            .bind(self.name)
            .bind(column)
            .fetch_one(source)
            .await?
        };
        let high = highest.unwrap_or(0).max(prior.unwrap_or(0));
        if sqlite {
            sqlx::query("SELECT setval(CAST(pg_get_serial_sequence($1,$2) AS regclass), GREATEST(CAST($3 AS BIGINT), 1), $3 > 0)")
                .bind(self.name).bind(column).bind(high).execute(target).await?;
        } else {
            sqlx::query("DELETE FROM sqlite_sequence WHERE name=$1")
                .bind(self.name)
                .execute(&mut *target)
                .await?;
            sqlx::query("INSERT INTO sqlite_sequence(name,seq) VALUES($1,$2)")
                .bind(self.name)
                .bind(high)
                .execute(target)
                .await?;
        }
        Ok(())
    }
}

fn add(hash: &mut Sha256, data: Option<&[u8]>) {
    match data {
        None => hash.update(u64::MAX.to_be_bytes()),
        Some(bytes) => {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_digests_distinguish_nulls_empty_values_and_field_boundaries() {
        fn digest(data: &[Option<&[u8]>]) -> [u8; 32] {
            let mut hash = Sha256::new();
            for value in data {
                add(&mut hash, *value);
            }
            hash.finalize().into()
        }
        assert_ne!(digest(&[Some(b"")]), digest(&[None]));
        assert_ne!(
            digest(&[Some(b"a"), Some(b"bc")]),
            digest(&[Some(b"ab"), Some(b"c")])
        );
    }

    #[tokio::test]
    async fn a_round_trip_preserves_rows_and_unused_account_numbers() {
        let Some(pg) = crate::api::test_util::pg_temp("db_move").await else {
            return;
        };
        let start = crate::db::temp_db_path("move_from");
        let end = crate::db::temp_db_path("move_to");
        let from = start.to_str().unwrap();
        let to = end.to_str().unwrap();
        let config = |url: &str| {
            AppConfig::from_map(&[("DATABASE_URL", url), ("SERVER_PORT", "0")]).unwrap()
        };
        let db = crate::db::open(Some(from)).await.unwrap();
        crate::db::NewUser::plain("alex").add(&db).await;
        sqlx::query("INSERT INTO profile_values(profile_id,key,value) SELECT id,'letters','false' FROM profiles WHERE is_default=1")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'calls','false',1 FROM users WHERE username='alex'")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO account_uids(uid,created_at) VALUES(700,1)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM account_uids WHERE uid=700")
            .execute(&db)
            .await
            .unwrap();
        let data = vec![0_u8, 1, 0, 255, 192, 128];
        sqlx::query("INSERT INTO media(id,filename,mime,size,data,uploaded_at) VALUES('test','sample','image/png',6,$1,2)")
            .bind(data.clone()).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO messages(id,author,content,created_at,thread_root_id) VALUES(10,'alex','root',17,NULL),(11,'alex','reply',21,10),(8,'alex','early',23,10)")
            .execute(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO room_events(server, channel_id, kind, title, location, starts_at, ends_at, created_at)
             SELECT server, id, 'external', 'Picnic', 'Park café', 100, 200, 10 FROM channels WHERE server='rchat'",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('move_failure',$1)")
            .bind("invalid\0text")
            .execute(&db)
            .await
            .unwrap();
        crate::db::close(&db).await;
        assert!(run(&config(from), &pg.url).await.is_err());
        let db = crate::db::open(Some(from)).await.unwrap();
        sqlx::query("DELETE FROM settings WHERE key='move_failure'")
            .execute(&db)
            .await
            .unwrap();
        crate::db::close(&db).await;
        assert!(run(&config(from), to).await.is_err());
        assert!(!end.exists());
        run(&config(from), &pg.url).await.unwrap();
        assert!(run(&config(from), &pg.url).await.is_err());
        let db = crate::db::open(Some(&pg.url)).await.unwrap();
        let root_at: i64 = sqlx::query_scalar("SELECT search_root_at FROM messages WHERE id=11")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(root_at, 17);
        let early: i64 = sqlx::query_scalar("SELECT search_root_at FROM messages WHERE id=8")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(early, 17);
        crate::db::NewUser::plain("dana").add(&db).await;
        let dana: i64 = sqlx::query_scalar("SELECT uid FROM users WHERE username='dana'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(dana > 700);
        crate::db::close(&db).await;
        assert!(
            run(&config(&pg.url), "mysql://example/other")
                .await
                .is_err()
        );
        run(&config(&pg.url), to).await.unwrap();
        assert!(run(&config(&pg.url), to).await.is_err());
        let db = crate::db::open(Some(to)).await.unwrap();
        crate::db::NewUser::plain("sam").add(&db).await;
        let sam: i64 = sqlx::query_scalar("SELECT uid FROM users WHERE username='sam'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(sam > dana);
        let reply: (i64, Option<i64>) =
            sqlx::query_as("SELECT thread_root_id,search_root_at FROM messages WHERE id=11")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(reply, (10, None));
        let event: (String, Option<String>, i64, i64) = sqlx::query_as(
            "SELECT kind, location, starts_at, ends_at FROM room_events WHERE title='Picnic'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(
            event,
            ("external".into(), Some("Park café".into()), 100, 200)
        );
        assert_eq!(crate::db::media::inline(&db, "test").await.unwrap(), data);
        crate::db::close(&db).await;
    }
}
