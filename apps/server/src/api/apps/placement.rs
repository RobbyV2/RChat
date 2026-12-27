//! Pin an installation to the primary or one dedicated SQL database.
//! A group move, a changed load or a missing node must never select a
//! different database for an existing installation.
//!
//! The caller owns the server or DM lock and the writer transaction. Keep
//! both through projection, mutation and commit. External data requests
//! write only their shard. Identity joins and audited changes stay local.

use super::{ApiError, AppState, Tx, not_found};
use crate::{db, infrastructure::placement::engines::Allocation};
use axum::http::StatusCode;
use serde_json::Value;
use sqlx::{AnyConnection, Row, any::AnyRow};

mod cleanup;
mod pools;
mod schema;
mod transaction;
pub(crate) use cleanup::queue_erasure;
pub(crate) use pools::Pools;
pub(super) use transaction::{DataTransaction, DataTx, data};

#[cfg(test)]
mod physical_tests;
#[cfg(test)]
mod tests;

fn unavailable() -> ApiError {
    ApiError::unavailable("This app's database is unavailable on this copy.", None)
}

fn unsupported() -> ApiError {
    ApiError::app(
        StatusCode::FORBIDDEN,
        "This operation requires an app stored in the instance database.",
    )
}

fn external(engine: &str) -> bool {
    engine.starts_with("sql:db:")
}

fn check(state: &AppState, engine: &str, store: Option<&str>) -> Result<(), ApiError> {
    state.hub.placement().app_engines().require(engine)?;
    if external(engine) {
        state.app_pools.get(engine)?;
    }
    if store.is_some_and(|name| !state.named_stores.contains_key(name)) {
        return Err(ApiError::unavailable_by(
            "This app's file store is unavailable on this copy.",
            "S3_STORES",
        ));
    }
    Ok(())
}

/// Reject definitions needing primary identity joins or primary writes
/// during a data operation. Never redirect those installs to the primary.
pub(super) fn eligible(state: &AppState, engine: &str, definition: &Value) -> Result<(), ApiError> {
    if !external(engine) {
        return Ok(());
    }
    state.app_pools.get(engine)?;
    if ["privileges", "grants", "links", "share_links"]
        .iter()
        .any(|key| {
            definition
                .get(*key)
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        })
        || definition["collections"]
            .as_array()
            .is_none_or(|collections| {
                collections
                    .iter()
                    .any(|coll| coll.get("thread").is_some() || coll.get("prune").is_some())
            })
    {
        return Err(unsupported());
    }
    Ok(())
}

/// Only for a new installation, after the place and install-limit checks.
pub(super) async fn allocate(
    state: &AppState,
    tx: &mut Tx,
    server: Option<&str>,
) -> Result<Allocation, ApiError> {
    let route = state
        .hub
        .placement()
        .app_engines()
        .allocate(tx, server)
        .await?;
    check(state, &route.engine, route.store.as_deref())?;
    Ok(route)
}

/// Only the primary changes at install. The binding intentionally survives
/// cascades for server/DM/account deletion until cleanup is acknowledged.
pub(super) async fn bind(
    state: &AppState,
    tx: &mut Tx,
    id: i64,
    engine: &str,
) -> Result<(), ApiError> {
    if !external(engine) {
        return Ok(());
    }
    let shard = state.app_pools.get(engine)?;
    shard
        .begin(engine)
        .await?
        .rollback()
        .await
        .map_err(|_| unavailable())?;
    // Two copies can open distinct files at the same configured path
    // before the first install. Only one physical identity can win.
    sqlx::query(
        "INSERT INTO app_sql_databases(engine,database_id) VALUES($1,$2)
         ON CONFLICT DO NOTHING",
    )
    .bind(engine)
    .bind(&shard.id)
    .execute(&mut **tx)
    .await?;
    let inserted = sqlx::query(
        "INSERT INTO app_sql_bindings(app,engine,database_id,token)
         SELECT $1,$2,$3,$4 FROM installed_apps WHERE id=$1 AND engine=$2
           AND EXISTS (SELECT 1 FROM app_sql_databases WHERE engine=$2 AND database_id=$3)",
    )
    .bind(id)
    .bind(engine)
    .bind(&shard.id)
    .bind(crate::identity::random_id())
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(unavailable());
    }
    Ok(())
}

struct Binding<'a> {
    shard: &'a pools::Shard,
    engine: String,
    token: String,
}

/// The caller has already accepted the place. Lock the installation
/// against retention cleanup too. SQLite already reserved the writer.
async fn route<'a>(
    state: &'a AppState,
    conn: &mut AnyConnection,
    id: i64,
) -> Result<Option<Binding<'a>>, ApiError> {
    let sql = if conn.backend_name() == "PostgreSQL" {
        "SELECT a.engine,a.store,b.engine AS bound,b.database_id,b.token
         FROM installed_apps a LEFT JOIN app_sql_bindings b ON b.app=a.id WHERE a.id=$1 FOR SHARE OF a"
    } else {
        "SELECT a.engine,a.store,b.engine AS bound,b.database_id,b.token
         FROM installed_apps a LEFT JOIN app_sql_bindings b ON b.app=a.id WHERE a.id=$1"
    };
    let row = sqlx::query(sql)
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
    require_row(state, &row)?;
    let engine: String = row.try_get("engine")?;
    let bound: Option<String> = row.try_get("bound")?;
    if !external(&engine) && bound.is_none() {
        return Ok(None);
    }
    let shard = state.app_pools.get(&engine)?;
    if bound.as_deref() != Some(engine.as_str())
        || row.try_get::<Option<String>, _>("database_id")?.as_deref() != Some(shard.id.as_str())
    {
        return Err(unavailable());
    }
    Ok(Some(Binding {
        shard,
        engine,
        token: row.try_get("token")?,
    }))
}

pub(super) async fn require(
    state: &AppState,
    conn: &mut AnyConnection,
    id: i64,
) -> Result<(), ApiError> {
    if let Some(binding) = route(state, conn, id).await? {
        binding
            .shard
            .begin(&binding.engine)
            .await?
            .rollback()
            .await
            .map_err(|_| unavailable())?;
    }
    Ok(())
}

pub(super) async fn require_primary(
    state: &AppState,
    conn: &mut AnyConnection,
    id: i64,
) -> Result<(), ApiError> {
    if route(state, conn, id).await?.is_some() {
        return Err(unsupported());
    }
    Ok(())
}

/// Lists already selected the visible installations under the place lock.
pub(super) fn require_row(state: &AppState, row: &AnyRow) -> Result<(), ApiError> {
    let engine: String = row.try_get("engine")?;
    let store: Option<String> = row.try_get("store")?;
    check(state, &engine, store.as_deref())
}

/// DM-wide deletion can run even when opening an app is forbidden. Check
/// *all* placements under the participant locks before deleting any row.
pub(super) async fn require_dm(state: &AppState, tx: &mut Tx, dm: i64) -> Result<(), ApiError> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM installed_apps WHERE dm=$1 AND server IS NULL ORDER BY id",
    )
    .bind(dm)
    .fetch_all(&mut **tx)
    .await?;
    for id in ids {
        require(state, tx, id).await?;
    }
    Ok(())
}

async fn ready_for_expiry(
    state: &AppState,
    engine: &str,
    store: Option<&str>,
) -> Result<(), ApiError> {
    check(state, engine, store)?;
    if external(engine) {
        let shard = state.app_pools.get(engine)?;
        if sqlx::query(
            "SELECT 1 FROM installed_apps a WHERE a.engine=$1 AND NOT EXISTS
             (SELECT 1 FROM app_sql_bindings b WHERE b.app=a.id AND b.engine=$1 AND b.database_id=$2)
             LIMIT 1",
        )
        .bind(engine)
        .bind(&shard.id)
        .fetch_optional(&state.db)
        .await?
        .is_some()
        {
            return Err(unavailable());
        }
        shard
            .begin(engine)
            .await?
            .rollback()
            .await
            .map_err(|_| unavailable())?;
    }
    Ok(())
}

/// The database-only sweep can handle the unnamed primary. Named buckets
/// need this copy's configuration. A missing bucket stays intact and gets
/// reported without blocking expiry on the others.
pub(crate) async fn sweep(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix_ms();
    let pending: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT engine,store FROM installed_apps
         WHERE (engine<>'sql' OR store IS NOT NULL) AND removed_until<=$1
         UNION SELECT engine,store FROM installed_apps
         WHERE (engine<>'sql' OR store IS NOT NULL) AND previous_until<=$1",
    )
    .bind(now)
    .fetch_all(&state.db)
    .await?;
    let mut refusal = None;
    for (engine, store) in pending {
        if let Err(error) = ready_for_expiry(state, &engine, store.as_deref()).await {
            refusal = Some(error);
            continue;
        }
        // The first query only schedules work. Recheck the exact placement
        // and deadline in the mutation in case of a concurrent restore.
        for sql in [
            "DELETE FROM installed_apps
             WHERE engine=$1 AND (store=$2 OR (store IS NULL AND $2 IS NULL))
               AND state='removed' AND removed_until<=$3 AND id IN
             (SELECT id FROM installed_apps WHERE engine=$1 AND (store=$2 OR (store IS NULL AND $2 IS NULL))
              AND state='removed' AND removed_until<=$3 ORDER BY removed_until,id LIMIT $4)",
            "UPDATE installed_apps SET previous=NULL,previous_until=NULL
             WHERE engine=$1 AND (store=$2 OR (store IS NULL AND $2 IS NULL))
               AND previous_until<=$3 AND id IN
             (SELECT id FROM installed_apps WHERE engine=$1 AND (store=$2 OR (store IS NULL AND $2 IS NULL))
              AND previous_until<=$3 ORDER BY previous_until,id LIMIT $4)",
        ] {
            loop {
                let mut tx = db::begin_write(&state.db).await?;
                let expired = sqlx::query(sql)
                    .bind(&engine)
                    .bind(store.as_deref())
                    .bind(now)
                    .bind(db::PURGE_BATCH)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
                tx.commit().await?;
                if expired < db::PURGE_BATCH as u64 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
    }
    cleanup::sweep(state).await?;
    refusal.map_or(Ok(()), Err)
}
