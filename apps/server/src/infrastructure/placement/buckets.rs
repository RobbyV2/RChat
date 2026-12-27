//! A file keeps its physical destination after a server moves or disappears.
//! The binding deliberately outlives the media row until both object names have
//! been removed. Failed cleanup remains retryable by a later jobs copy.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::ensure;
use s3::Bucket;
use sqlx::AnyConnection;

use crate::api::ApiError;
use crate::config::MediaStore;
use crate::db::Db;
use crate::state::AppState;

pub(crate) type Stores = BTreeMap<String, MediaStore>;

pub(crate) fn labels(raw: Option<&str>) -> anyhow::Result<Vec<String>> {
    let Some(raw) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(vec![]);
    };
    let mut names = BTreeSet::new();
    for name in raw.split(',').map(str::trim) {
        ensure!(
            valid(name) && names.insert(name.to_owned()),
            "S3_STORES needs distinct names of 1 to 32 lowercase letters, digits or underscores"
        );
    }
    ensure!(names.len() <= 64, "S3_STORES accepts at most 64 entries");
    Ok(names.into_iter().collect())
}

pub(super) fn valid(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name != "default"
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub(super) fn ensure_available(names: &[String], name: Option<&str>) -> Result<(), ApiError> {
    if let Some(name) = name
        && !names.iter().any(|s| s == name)
    {
        return Err(ApiError::invalid(
            format!("Add {name} to S3_STORES on every copy before assigning this store."),
            "store",
        ));
    }
    Ok(())
}

impl super::Config {
    pub(crate) fn with_stores(mut self, names: Vec<String>) -> Self {
        self.stores = names;
        self
    }
}

pub(crate) async fn check_retained(db: &Db, stores: &Stores) -> anyhow::Result<()> {
    let labels: Vec<String> = sqlx::query_scalar("SELECT store FROM media_store_refs UNION SELECT store FROM installed_apps WHERE store IS NOT NULL")
        .fetch_all(db)
        .await?;
    for label in labels {
        ensure!(
            stores.contains_key(&label),
            "Uploads or installed apps use {label}, which S3_STORES does not list."
        );
    }
    Ok(())
}

/// A placement snapshot for a single upload. Check it again in the insert
/// transaction so a slow upload cannot publish to the wrong destination.
pub(crate) struct Target<'a> {
    server: Option<&'a str>,
    store: Option<String>,
}

async fn assigned(conn: &mut AnyConnection, server: Option<&str>) -> sqlx::Result<Option<String>> {
    let Some(server) = server else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT g.store FROM placement_servers p JOIN placement_groups g ON g.key=p.group_key
         WHERE p.server=$1 AND g.store IS NOT NULL",
    )
    .bind(server)
    .fetch_optional(conn)
    .await
}

impl<'a> Target<'a> {
    pub(crate) async fn choose(
        state: &AppState,
        server: Option<&'a str>,
    ) -> Result<Self, ApiError> {
        let store = match server {
            Some(_) => assigned(&mut *state.db.acquire().await?, server).await?,
            None => None,
        };
        Ok(Self { server, store })
    }

    pub(crate) fn bucket(&self, state: &AppState) -> Result<Option<Arc<Bucket>>, ApiError> {
        select(state, self.store.as_deref())
    }

    pub(crate) async fn record(
        &self,
        conn: &mut AnyConnection,
        id: &str,
        at: i64,
    ) -> Result<(), ApiError> {
        if assigned(conn, self.server).await? != self.store {
            return Err(ApiError::conflict(
                axum::http::StatusCode::CONFLICT,
                "File store changed during upload. Upload again.",
            ));
        }
        if let Some(store) = &self.store {
            sqlx::query(
                "INSERT INTO media_store_refs(media_id,store,recorded_at) VALUES($1,$2,$3)",
            )
            .bind(id)
            .bind(store)
            .bind(at)
            .execute(conn)
            .await?;
        }
        Ok(())
    }
}

/// Do not reuse an upload id while a retired object's deletion is pending.
/// Check both namespaces in one round trip on the shared upload hot path.
pub(crate) async fn available(db: &Db, id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("SELECT 1 FROM media WHERE id=$1 UNION ALL SELECT 1 FROM media_store_refs WHERE media_id=$1 LIMIT 1")
        .bind(id).fetch_optional(db).await?.is_none())
}

pub(crate) async fn label(conn: &mut AnyConnection, id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT store FROM media_store_refs WHERE media_id=$1")
        .bind(id)
        .fetch_optional(conn)
        .await
}

fn select(state: &AppState, name: Option<&str>) -> Result<Option<Arc<Bucket>>, ApiError> {
    match name {
        Some(name) => state
            .named_stores
            .get(name)
            .map(|s| Some(s.current()))
            .ok_or_else(|| {
                ApiError::unavailable_by("This upload's file store is unavailable", "S3_STORES")
            }),
        None => Ok(state.bucket()),
    }
}

impl AppState {
    pub(crate) async fn bucket_for(&self, id: &str) -> Result<Option<Arc<Bucket>>, ApiError> {
        let name = label(&mut *self.db.acquire().await?, id).await?;
        select(self, name.as_deref())
    }
}
