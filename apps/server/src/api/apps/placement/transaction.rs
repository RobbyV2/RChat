//! Only the data connection is exposed. On an external installation the
//! primary transaction is exclusively a guard and is always rolled back.
use super::super::{App, User};
use super::{ApiError, AppState, Tx, eligible, not_found, route, schema, unavailable};
use sqlx::{Any, AnyConnection, Transaction};
use std::ops::{Deref, DerefMut};

pub(in crate::api::apps) type DataTx = DataTransaction<'static>;

// Primary also accepts a borrowed savepoint in the isolated store tests.
pub(in crate::api::apps) struct DataTransaction<'a>(Inner<'a>);

enum Inner<'a> {
    Primary(Transaction<'a, Any>),
    // Drop rolls the data transaction back before releasing the gate.
    External { data: Tx, gate: Tx },
}

impl<'a> From<Transaction<'a, Any>> for DataTransaction<'a> {
    fn from(tx: Transaction<'a, Any>) -> Self {
        Self(Inner::Primary(tx))
    }
}

impl Deref for DataTransaction<'_> {
    type Target = AnyConnection;

    fn deref(&self) -> &AnyConnection {
        match &self.0 {
            Inner::Primary(tx) => tx,
            Inner::External { data, .. } => data,
        }
    }
}

impl DerefMut for DataTransaction<'_> {
    fn deref_mut(&mut self) -> &mut AnyConnection {
        match &mut self.0 {
            Inner::Primary(tx) => tx,
            Inner::External { data, .. } => data,
        }
    }
}

impl DataTransaction<'_> {
    pub(in crate::api::apps) fn external(&self) -> bool {
        matches!(self.0, Inner::External { .. })
    }

    pub(in crate::api::apps) async fn rollback(self) -> Result<(), ApiError> {
        match self.0 {
            Inner::Primary(tx) => tx.rollback().await?,
            Inner::External { data, gate } => {
                data.rollback().await.map_err(|_| unavailable())?;
                gate.rollback().await?;
            }
        }
        Ok(())
    }

    pub(in crate::api::apps) async fn commit(self) -> Result<(), ApiError> {
        match self.0 {
            Inner::Primary(tx) => Ok(tx.commit().await?),
            Inner::External { data, mut gate } => {
                // Cancellation of the HTTP handler must not release the
                // gate while the driver is still waiting on COMMIT.
                tokio::spawn(async move {
                    sqlx::query("SELECT 1").execute(&mut *gate).await?;
                    data.commit().await.map_err(|_| unavailable())?;
                    // Data is durable. Failure to release this read-only
                    // guard cannot turn a successful write into a retry.
                    if gate.rollback().await.is_err() {
                        tracing::warn!("Could not release the app access transaction");
                    }
                    Ok(())
                })
                .await
                .map_err(|_| unavailable())?
            }
        }
    }
}

/// Called after membership, app state, and (in DMs) opening consent.
/// Never reverse the order: primary place -> installation -> user -> shard.
pub(in crate::api::apps) async fn data(
    state: &AppState,
    mut gate: Tx,
    app: &App,
    user: &User,
) -> Result<DataTx, ApiError> {
    let Some(binding) = route(state, &mut gate, app.id).await? else {
        return Ok(gate.into());
    };
    eligible(state, &binding.engine, &app.definition)?;
    if gate.backend_name() == "PostgreSQL" {
        // Purges start by locking the account. Do not wait in the opposite
        // order behind a purge already holding that lock.
        sqlx::query(
            "SELECT 1 FROM users WHERE username=$1 AND uid=$2
             AND suspended_at IS NULL AND password_hash<>'!purging' FOR SHARE NOWAIT",
        )
        .bind(&user.username)
        .bind(user.uid)
        .fetch_optional(&mut *gate)
        .await?
        .ok_or_else(not_found)?;
    }
    // A replacement account must not acquire the old author's rights.
    if sqlx::query("SELECT 1 FROM app_sql_erasures WHERE engine=$1 AND database_id=$2 LIMIT 1")
        .bind(&binding.engine)
        .bind(&binding.shard.id)
        .fetch_optional(&mut *gate)
        .await?
        .is_some()
    {
        return Err(unavailable());
    }
    let mut data = binding.shard.begin(&binding.engine).await?;
    // Installation writes only the primary. First access creates an FK
    // parent on the shard, never a definition, record or placeholder row.
    let root: Option<String> = sqlx::query_scalar("SELECT token FROM app_sql_roots WHERE app=$1")
        .bind(app.id)
        .fetch_optional(&mut *data)
        .await
        .map_err(|_| unavailable())?;
    match root {
        Some(token) if token != binding.token => return Err(unavailable()),
        Some(_) => {}
        None => {
            schema::require_empty(&mut data, app.id).await?;
            sqlx::query("INSERT INTO app_sql_roots(app,token) VALUES($1,$2)")
                .bind(app.id)
                .bind(&binding.token)
                .execute(&mut *data)
                .await
                .map_err(|_| unavailable())?;
        }
    }
    Ok(DataTransaction(Inner::External { data, gate }))
}
