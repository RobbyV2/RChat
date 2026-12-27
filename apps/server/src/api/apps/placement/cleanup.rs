//! User requests only change the instance. A background worker erases
//! external data first and acknowledges it on the primary second. Both
//! operations are retryable after a crash between those commits.
use super::{ApiError, AppState, db, schema, unavailable};
use sqlx::{Any, Transaction};

/// Called from the same transaction which retires the account. Never put
/// a database address or object credential in the durable work list.
pub(crate) async fn queue_erasure(
    tx: &mut Transaction<'_, Any>,
    username: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO app_sql_erasures(engine,database_id,username)
         SELECT DISTINCT engine,database_id,$1 FROM app_sql_bindings WHERE 1=1
         ON CONFLICT(engine,database_id,username) DO NOTHING",
    )
    .bind(username)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn sweep(state: &AppState) -> Result<(), ApiError> {
    let pending: Vec<(String, String)> = sqlx::query_as(
        "SELECT engine,database_id FROM app_sql_erasures
         UNION SELECT engine,database_id FROM app_sql_bindings b
         WHERE NOT EXISTS (SELECT 1 FROM installed_apps a WHERE a.id=b.app)",
    )
    .fetch_all(&state.db)
    .await?;
    let mut refusal = None;
    for (engine, id) in pending {
        if let Err(e) = clean(state, &engine, &id).await {
            refusal = Some(e);
        }
    }
    refusal.map_or(Ok(()), Err)
}

async fn clean(state: &AppState, engine: &str, id: &str) -> Result<(), ApiError> {
    state.hub.placement().app_engines().require(engine)?;
    let shard = state.app_pools.get(engine)?;
    if shard.id != id {
        return Err(unavailable());
    }
    let sqlite = db::is_sqlite(&state.db);
    loop {
        let mut gate = db::begin_write(&state.db).await?;
        // Serialize author cleanup against the other copies' acknowledgements.
        // Never reuse a stale list of names after a replacement has signed up.
        let names: Vec<String> = sqlx::query_scalar(if sqlite {
            "SELECT username FROM app_sql_erasures WHERE engine=$1 AND database_id=$2
             ORDER BY username LIMIT 32"
        } else {
            "SELECT username FROM app_sql_erasures WHERE engine=$1 AND database_id=$2
             ORDER BY username LIMIT 32 FOR UPDATE SKIP LOCKED"
        })
        .bind(engine)
        .bind(id)
        .fetch_all(&mut *gate)
        .await?;
        let gone: Vec<(i64, String)> = sqlx::query_as(if sqlite {
            "SELECT app,token FROM app_sql_bindings b WHERE engine=$1 AND database_id=$2
             AND NOT EXISTS (SELECT 1 FROM installed_apps a WHERE a.id=b.app)
             ORDER BY app LIMIT 32"
        } else {
            "SELECT app,token FROM app_sql_bindings b WHERE engine=$1 AND database_id=$2
             AND NOT EXISTS (SELECT 1 FROM installed_apps a WHERE a.id=b.app)
             ORDER BY app LIMIT 32 FOR UPDATE OF b SKIP LOCKED"
        })
        .bind(engine)
        .bind(id)
        .fetch_all(&mut *gate)
        .await?;
        if names.is_empty() && gone.is_empty() {
            return Ok(());
        }
        let mut data = shard.begin(engine).await?;
        for name in &names {
            for sql in [
                "UPDATE app_records SET author='' WHERE author=$1",
                "UPDATE app_doc_versions SET author='' WHERE author=$1",
            ] {
                sqlx::query(sql)
                    .bind(name)
                    .execute(&mut *data)
                    .await
                    .map_err(|_| unavailable())?;
            }
        }
        for (app, token) in &gone {
            sqlx::query("DELETE FROM app_sql_roots WHERE app=$1 AND token=$2")
                .bind(app)
                .bind(token)
                .execute(&mut *data)
                .await
                .map_err(|_| unavailable())?;
            // No root is normal after a retry or for an unopened install.
            // A different root at the same id must never be erased or hidden.
            schema::require_empty(&mut data, *app).await?;
        }
        data.commit().await.map_err(|_| unavailable())?;
        for name in names {
            sqlx::query(
                "DELETE FROM app_sql_erasures WHERE engine=$1 AND database_id=$2 AND username=$3",
            )
            .bind(engine)
            .bind(id)
            .bind(name)
            .execute(&mut *gate)
            .await?;
        }
        for (app, token) in gone {
            sqlx::query(
                "DELETE FROM app_sql_bindings WHERE app=$1 AND token=$2
                 AND NOT EXISTS (SELECT 1 FROM installed_apps WHERE id=$1)",
            )
            .bind(app)
            .bind(token)
            .execute(&mut *gate)
            .await?;
        }
        gate.commit().await?;
        tokio::task::yield_now().await;
    }
}
