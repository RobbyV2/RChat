//! Only an empty, dedicated database may be initialized. Never run the
//! instance migrations here or try to repair a partially missing shard.
use super::{ApiError, unavailable};
use crate::{db, identity};
use anyhow::{Result, ensure};
use sqlx::{AnyConnection, AssertSqlSafe};

const LOCK: i64 = 0x7263_6861_7401;
const FORMAT: i64 = 1;
const HEADER: &str = "CREATE TABLE rchat_app_database (
    singleton {INT} PRIMARY KEY CHECK (singleton=1),
    version {INT} NOT NULL, owner_id TEXT NOT NULL, engine TEXT NOT NULL,
    database_id TEXT NOT NULL, partitions {INT} NOT NULL
)";
const ROOT: &str = "CREATE TABLE IF NOT EXISTS app_sql_roots (
    app {INT} PRIMARY KEY, token TEXT NOT NULL
);";

// Keep the exact record, quota, index and document schema used by the
// instance. Only the FK root changes. There are no member tables here.
const TABLES: &[&str] = &[
    "app_sql_roots",
    "app_records",
    "app_record_unique",
    "app_record_usage",
    "app_docs",
    "app_doc_versions",
];

fn statements(sqlite: bool, partitions: u32) -> Result<Vec<String>> {
    ensure!(
        matches!(partitions, 0 | 8 | 16 | 32 | 64),
        "Invalid app partition count"
    );
    ensure!(!sqlite || partitions == 0, "SQLite cannot be partitioned");
    let integer = if sqlite { "INTEGER" } else { "BIGINT" };
    let mut output = vec![HEADER.replace("{INT}", integer)];
    let mut names = Vec::new();
    let ddl = [
        ROOT,
        include_str!("../records.sql"),
        include_str!("../office.sql"),
    ]
    .concat()
    .replace(
        "REFERENCES installed_apps(id)",
        "REFERENCES app_sql_roots(app)",
    )
    .replace("{INT}", integer)
    .replace("{BYTES}", if sqlite { "BLOB" } else { "BYTEA" });
    for stmt in ddl.split(';').map(str::trim).filter(|q| !q.is_empty()) {
        if let Some(rest) = stmt.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            let (name, _) = rest
                .split_once('(')
                .ok_or_else(|| anyhow::anyhow!("Invalid app schema"))?;
            let name = name.trim();
            names.push(name);
            if partitions > 0 {
                output.push(format!("{stmt} PARTITION BY HASH (app)"));
                for i in 0..partitions {
                    output.push(format!(
                        "CREATE TABLE {name}_h{i} PARTITION OF {name} FOR VALUES WITH (MODULUS {partitions}, REMAINDER {i})"
                    ));
                }
                continue;
            }
        }
        output.push(stmt.to_owned());
    }
    ensure!(
        names == TABLES,
        "App schema needs an explicit shard migration"
    );
    output.push("CREATE INDEX app_records_author ON app_records(author)".to_owned());
    Ok(output)
}

/// A missing root is valid for a new installation, or after an acknowledged
/// removal lost its response. Do not attach pre-existing rows or declare
/// deletion complete if the database has lost a foreign-key constraint.
pub(super) async fn require_empty(conn: &mut AnyConnection, app: i64) -> Result<(), ApiError> {
    let any = sqlx::query(
        "SELECT 1 FROM app_sql_roots WHERE app=$1
         UNION ALL SELECT 1 FROM app_records WHERE app=$1
         UNION ALL SELECT 1 FROM app_record_usage WHERE app=$1
         UNION ALL SELECT 1 FROM app_record_unique WHERE app=$1
         UNION ALL SELECT 1 FROM app_docs WHERE app=$1
         UNION ALL SELECT 1 FROM app_doc_versions WHERE app=$1 LIMIT 1",
    )
    .bind(app)
    .fetch_optional(conn)
    .await
    .map_err(|_| unavailable())?;
    if any.is_some() {
        return Err(unavailable());
    }
    Ok(())
}

async fn catalog(conn: &mut AnyConnection, sqlite: bool) -> Result<Vec<String>> {
    let sql = if sqlite {
        "SELECT name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%'"
    } else {
        "SELECT CAST(c.relname AS TEXT) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname=current_schema() AND c.relkind IN ('r','p','v','m','f')"
    };
    Ok(sqlx::query_scalar(sql).fetch_all(conn).await?)
}

pub(super) async fn initialize(
    db: &db::Db,
    owner: &str,
    engine: &str,
    expected: Option<&str>,
    partitions: u32,
) -> Result<String> {
    let sqlite = db::is_sqlite(db);
    let mut tx = db::begin_write(db).await?;
    if !sqlite {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock($1)")
            .bind(LOCK)
            .execute(&mut *tx)
            .await?;
        ensure!(
            sqlx::query(
                "SELECT 1 FROM pg_class c JOIN pg_namespace n ON c.relnamespace=n.oid
                         WHERE c.relname='installed_apps' AND n.nspname NOT LIKE 'pg_%' LIMIT 1"
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_none(),
            "This database already hosts the instance"
        );
    }
    let objects = catalog(&mut tx, sqlite).await?;
    let id = if objects.is_empty() {
        ensure!(
            expected.is_none(),
            "Previously allocated database is missing"
        );
        // Partitioning is a PostgreSQL creation option. Existing layouts
        // are never altered to match a later environment setting.
        let count = if sqlite { 0 } else { partitions };
        for sql in statements(sqlite, count)? {
            sqlx::query(AssertSqlSafe(sql)).execute(&mut *tx).await?;
        }
        let id = identity::random_id();
        sqlx::query(
            "INSERT INTO rchat_app_database(singleton,version,owner_id,engine,database_id,partitions)
             VALUES(1,$1,$2,$3,$4,$5)",
        )
        .bind(FORMAT)
        .bind(owner)
        .bind(engine)
        .bind(&id)
        .bind(i64::from(count))
        .execute(&mut *tx)
        .await?;
        id
    } else {
        ensure!(
            objects.iter().any(|name| name == "rchat_app_database")
                && !objects.iter().any(|name| name == "installed_apps")
                && TABLES.iter().all(|&name| objects.iter().any(|n| n == name)),
            "Unknown or incomplete app database"
        );
        let (id, count): (String, i64) = sqlx::query_as(
            "SELECT database_id,partitions FROM rchat_app_database
             WHERE singleton=1 AND version=$1 AND owner_id=$2 AND engine=$3",
        )
        .bind(FORMAT)
        .bind(owner)
        .bind(engine)
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            !id.is_empty() && expected.is_none_or(|pinned| pinned == id),
            "Wrong app database"
        );
        ensure!(
            matches!(count, 0 | 8 | 16 | 32 | 64) && (!sqlite || count == 0),
            "Invalid shard layout"
        );
        if !sqlite {
            for name in TABLES {
                let children: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM pg_inherits i JOIN pg_class p ON p.oid=i.inhparent
                     JOIN pg_namespace n ON p.relnamespace=n.oid
                     WHERE n.nspname=current_schema() AND p.relname=$1",
                )
                .bind(*name)
                .fetch_one(&mut *tx)
                .await?;
                ensure!(children == count, "Incomplete app partitions");
            }
        }
        id
    };
    tx.commit().await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_data_table_has_all_fresh_hash_partitions() {
        for count in [0, 8, 16, 32, 64] {
            let sql = statements(false, count).unwrap().join(";\n");
            assert!(!sql.contains("installed_apps"));
            assert!(sql.contains("REFERENCES app_sql_roots(app)"));
            assert!(sql.contains("state BYTEA"));
            assert_eq!(
                sql.matches("PARTITION BY HASH (app)").count(),
                if count == 0 { 0 } else { TABLES.len() }
            );
            for table in TABLES {
                for n in 0..count {
                    assert!(sql.contains(&format!(
                        "CREATE TABLE {table}_h{n} PARTITION OF {table} FOR VALUES WITH (MODULUS {count}, REMAINDER {n})"
                    )));
                }
            }
        }
        assert!(statements(false, 7).is_err());
        assert!(statements(true, 8).is_err());
    }
}
