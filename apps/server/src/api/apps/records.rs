//! The caller resolves access, locks the installation and screens submitted
//! field values with the current site settings before writing.
//! All paths that disclose a record, including the write echo, use the same projection.

use super::{Actor, App, rules};
use crate::api::{ApiError, access::not_found};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyConnection, Row, any::AnyRow};
use std::collections::BTreeMap;
use utoipa::{IntoParams, ToSchema};

mod ids;
mod page;
mod references;
pub(crate) mod storage;
#[cfg(test)]
mod tests;
mod unique;
mod usage;
mod write;

/// A visible record of an installed app.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AppRecord {
    /// Stable record id within this installation.
    pub id: String,
    /// Collection name from the app definition.
    pub collection: String,
    /// Creator's username, or an empty string when the app hides the author.
    pub author: String,
    /// Creation time in Unix milliseconds.
    pub created_at: i64,
    /// Last edit time in Unix milliseconds.
    pub updated_at: i64,
    /// Starts at one. Supply this version to update or delete the record.
    pub version: i64,
    /// Fields the caller may read, including their declared defaults.
    #[schema(value_type = Object)]
    pub values: Value,
}

/// A newest-first list or search of one collection.
#[derive(Debug, Serialize, Deserialize, ToSchema, IntoParams)]
#[serde(deny_unknown_fields)]
#[schema(as = AppRecordQuery)]
#[into_params(parameter_in = Query)]
pub struct Query {
    /// Collection name from the app definition.
    pub collection: String,
    /// Opaque continuation from the preceding page of this list.
    pub cursor: Option<String>,
    /// Maximum records to return, from 1 to 200. Defaults to 50.
    pub limit: Option<i64>,
    /// Case-insensitive substring of a declared search field, up to 256 bytes.
    pub q: Option<String>,
}

/// One bounded walk through a collection. A sparse page can be empty and still have more.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = AppRecordPage)]
pub struct Page {
    /// Matching records in descending creation order.
    pub records: Vec<AppRecord>,
    /// Opaque continuation for this caller and list, or null at the end.
    #[schema(required)]
    pub cursor: Option<String>,
    /// Whether the client should continue the scan.
    pub more: bool,
}

/// A batch of changes to one installation. A failed operation rolls back the entire batch.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = AppWriteRequest)]
pub struct WriteRequest {
    /// Between 1 and 500 operations, applied in order.
    pub writes: Vec<Write>,
}

/// One record change. Record ids may also be written as `cid:<collection>:<cid>`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
#[schema(as = AppWrite)]
pub enum Write {
    /// Create a record authored by the caller.
    Create {
        /// Name of the destination collection.
        collection: String,
        /// Initial record fields.
        #[schema(value_type = Object)]
        values: Value,
        /// Optional client id of 1 to 64 ASCII letters, digits, dashes or underscores.
        cid: Option<String>,
    },
    /// Change fields of a record at the supplied version.
    Update {
        /// Record to edit.
        id: String,
        /// Version seen by the caller.
        version: i64,
        /// Fields to replace. A null removes a value.
        #[schema(value_type = Object)]
        values: Value,
    },
    /// Remove a record at the supplied version.
    Delete {
        /// Record to remove.
        id: String,
        /// Version seen by the caller.
        version: i64,
    },
}

/// Result of a successful batch.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = AppWritten)]
pub struct Written {
    /// Client ids from creates mapped to their stored record ids.
    pub ids: BTreeMap<String, String>,
    /// Final versions of the changed records still visible to the writer.
    pub records: Vec<AppRecord>,
}

fn collection<'a>(app: &'a App, name: &str) -> Result<&'a Value, ApiError> {
    app.definition["collections"]
        .as_array()
        .and_then(|items| items.iter().find(|c| c["name"] == name))
        .ok_or_else(not_found)
}

fn has_mask(coll: &Value, name: &str) -> bool {
    coll["see_fields"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|mask| {
            mask["fields"] == "*"
                || mask["fields"]
                    .as_array()
                    .is_some_and(|keys| keys.iter().any(|key| key == name))
        })
}

impl AppRecord {
    fn from_row(row: &AnyRow) -> Result<Self, ApiError> {
        let data: String = row.try_get("data")?;
        Ok(Self {
            id: row.try_get("id")?,
            collection: row.try_get("collection")?,
            author: row.try_get("author")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            version: row.try_get("version")?,
            values: serde_json::from_str(&data).map_err(ApiError::internal)?,
        })
    }

    fn visible_values(&self, app: &App, actor: &Actor) -> Option<Value> {
        rules::visible(
            &app.definition,
            &self.collection,
            &actor.for_record(&self.id),
            &self.author,
            &self.values,
        )
    }

    fn project(mut self, app: &App, actor: &Actor) -> Option<Self> {
        let values = self.visible_values(app, actor)?;
        if has_mask(collection(app, &self.collection).ok()?, "author")
            && !rules::author_visible(
                &app.definition,
                &self.collection,
                &actor.for_record(&self.id),
                &self.author,
                &self.values,
            )
        {
            self.author.clear();
        }
        self.values = values;
        Some(self)
    }
}

// Only for internal rule checks. A raw record must never be returned to the caller.
async fn load(
    conn: &mut AnyConnection,
    app: &App,
    id: &str,
) -> Result<Option<AppRecord>, ApiError> {
    if id.is_empty() || id.len() > 128 || id.contains('\0') {
        return Ok(None);
    }
    sqlx::query(
        "SELECT id,collection,author,created_at,updated_at,version,data FROM app_records
         WHERE app=$1 AND id=$2",
    )
    .bind(app.id)
    .bind(id)
    .fetch_optional(conn)
    .await?
    .as_ref()
    .map(AppRecord::from_row)
    .transpose()
}

pub(super) async fn read(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    id: &str,
) -> Result<AppRecord, ApiError> {
    let id = ids::resolve(app, actor, id)?;
    load(conn, app, &id)
        .await?
        .and_then(|row| row.project(app, actor))
        .ok_or_else(not_found)
}

/// Check the same field rules as a write without changing its version or returning hidden fields.
pub(super) async fn check_update(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    id: &str,
    patch: &Value,
) -> Result<(), ApiError> {
    let id = ids::resolve(app, actor, id)?;
    let row = load(conn, app, &id).await?.ok_or_else(not_found)?;
    rules::update(
        &app.definition,
        &row.collection,
        &actor.for_record(&row.id),
        &row.author,
        &row.values,
        patch,
    )?;
    Ok(())
}

pub(super) async fn query(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: Query,
) -> Result<Page, ApiError> {
    page::query(conn, app, actor, req).await
}

/// Apply changes inside the caller's transaction. Propagate any error so the
/// entire transaction, including any document changes, is rolled back.
pub(super) async fn write(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: WriteRequest,
) -> Result<Written, ApiError> {
    write::apply(conn, app, actor, req).await
}
