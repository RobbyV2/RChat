//! Automatic retention is part of the stored collection definition. The
//! owner approves a specific preview before changing a rule or pruning now.
//! Rows and usage counters always move together under the installation lock.
use super::{App, AppRecord, collection, usage};
use crate::api::{
    ApiError, ApiErrorBody, Authed, Settings, SettingsExt as _,
    access::not_found,
    apps::{Actor, Tx, bump, encode, installation, log, placement},
    seal, sealed,
};
use crate::{db, state::AppState};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

#[cfg(test)]
mod tests;

const DAY: i64 = 86_400_000;
const BATCH: usize = 128;

/// The retention rule for one collection. No rule means keep all records.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppKeep {
    /// One of all, newest, for or until_done.
    keep: String,
    /// Number of newest records to retain.
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<i64>,
    /// Age from creation in days, combined with hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    days: Option<i64>,
    /// Additional hours to keep.
    #[serde(skip_serializing_if = "Option::is_none")]
    hours: Option<i64>,
    /// Unmasked yes-or-no field that indicates completion.
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    /// Days since the last change of a completed record.
    #[serde(skip_serializing_if = "Option::is_none")]
    after_days: Option<i64>,
}

fn invalid() -> ApiError {
    ApiError::invalid("Choose a valid collection retention rule.", "prune")
}

impl AppKeep {
    fn check(&self, coll: &Value) -> Result<(), ApiError> {
        let ok = match (
            self.keep.as_str(),
            self.n,
            self.days,
            self.hours,
            self.field.as_deref(),
            self.after_days,
        ) {
            ("all", None, None, None, None, None) => true,
            ("newest", Some(1..=100_000_000), None, None, None, None) => true,
            ("for", None, days, hours, None, None) => {
                (0..=36_500).contains(&days.unwrap_or_default())
                    && (0..=876_000).contains(&hours.unwrap_or_default())
                    && days.unwrap_or_default() + hours.unwrap_or_default() > 0
            }
            ("until_done", None, None, None, Some(field), days) => {
                (0..=36_500).contains(&days.unwrap_or_default())
                    && coll["see"] == "true"
                    && !super::has_mask(coll, field)
                    && coll["fields"].as_array().is_some_and(|items| {
                        items
                            .iter()
                            .any(|f| f["name"] == field && f["type"] == "bool")
                    })
            }
            _ => false,
        };
        if ok { Ok(()) } else { Err(invalid()) }
    }
}

pub(in crate::api::apps) fn keep(coll: &Value) -> Result<AppKeep, ApiError> {
    let Some(value) = coll.get("prune") else {
        return Ok(AppKeep {
            keep: "all".to_string(),
            n: None,
            days: None,
            hours: None,
            field: None,
            after_days: None,
        });
    };
    let rule: AppKeep = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if serde_json::to_value(&rule).map_err(ApiError::internal)? != *value {
        return Err(invalid());
    }
    rule.check(coll)?;
    Ok(rule)
}

#[derive(Serialize)]
struct Candidate {
    id: String,
    version: i64,
}

async fn candidates(
    conn: &mut AnyConnection,
    sqlite: bool,
    app: i64,
    collection: &str,
    rule: &AppKeep,
    now: i64,
) -> Result<Vec<Candidate>, ApiError> {
    let take = (BATCH + 1) as i64;
    let rows = match rule.keep.as_str() {
        "all" => return Ok(Vec::new()),
        "newest" => {
            sqlx::query(
                "SELECT id,version FROM app_records WHERE app=$1 AND collection=$2
            ORDER BY created_at DESC,id DESC LIMIT $3 OFFSET $4",
            )
            .bind(app)
            .bind(collection)
            .bind(take)
            .bind(rule.n.ok_or_else(invalid)?)
            .fetch_all(conn)
            .await?
        }
        "for" => {
            let cutoff = now.saturating_sub(
                (rule.days.unwrap_or(0) * 24 + rule.hours.unwrap_or(0)) * 3_600_000,
            );
            sqlx::query("SELECT id,version FROM app_records WHERE app=$1 AND collection=$2 AND created_at<=$3
             ORDER BY created_at,id LIMIT $4").bind(app).bind(collection).bind(cutoff).bind(take)
                .fetch_all(conn).await?
        }
        "until_done" => {
            let cutoff = now.saturating_sub(rule.after_days.unwrap_or(0) * DAY);
            let field = rule.field.as_deref().ok_or_else(invalid)?;
            let sql = if sqlite {
                "SELECT id,version FROM app_records WHERE app=$1 AND collection=$2 AND updated_at<=$3
                    AND json_type(data,'$.' || $4)='true' ORDER BY updated_at,id LIMIT $5"
            } else {
                "SELECT id,version FROM app_records WHERE app=$1 AND collection=$2 AND updated_at<=$3
                    AND (CAST(data AS JSONB)->CAST($4 AS TEXT))=CAST('true' AS JSONB) ORDER BY updated_at,id LIMIT $5"
            };
            sqlx::query(sql)
                .bind(app)
                .bind(collection)
                .bind(cutoff)
                .bind(field)
                .bind(take)
                .fetch_all(conn)
                .await?
        }
        _ => return Err(invalid()),
    };
    rows.into_iter()
        .map(|r| {
            Ok(Candidate {
                id: r.try_get(0)?,
                version: r.try_get(1)?,
            })
        })
        .collect()
}

// Load at most one complete record at a time. Deletion cascades to documents,
// version history, replies, private marks, direct grants and index keys.
async fn prune(conn: &mut AnyConnection, app: &App, rows: &[Candidate]) -> Result<usize, ApiError> {
    let mut usage = usage::Usage::default();
    let mut deleted = 0;
    for row in rows.iter().take(BATCH) {
        let Some(record): Option<AppRecord> = super::load(conn, app, &row.id).await? else {
            return Err(stale());
        };
        let result = sqlx::query("DELETE FROM app_records WHERE app=$1 AND id=$2 AND version=$3")
            .bind(app.id)
            .bind(&row.id)
            .bind(row.version)
            .execute(&mut *conn)
            .await?;
        if result.rows_affected() != 1 {
            return Err(stale());
        }
        usage.include(&record, -1);
        deleted += 1;
    }
    if deleted > 0 {
        usage.apply(conn, app).await?;
        bump(conn, app.id).await?;
    }
    Ok(deleted)
}

fn stale() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "The retention preview changed. Review it again.",
    )
}

/// Current storage for one collection. Totals include hidden records.
#[derive(Serialize, ToSchema)]
pub struct AppCollectionSpace {
    /// Collection name from the current definition.
    collection: String,
    /// Total number of stored records.
    records: i64,
    /// Number of bytes in textual field values.
    text_bytes: i64,
    /// Current retention rule.
    prune: AppKeep,
}

/// Manager-only usage totals without record ids or values.
#[derive(Serialize, ToSchema)]
pub struct AppUsage {
    /// Current definition revision.
    revision: i64,
    /// One entry per collection.
    collections: Vec<AppCollectionSpace>,
    /// Number of document checkpoints.
    versions: i64,
}

/// Read workspace storage usage.
///
/// Only managers can inspect storage across collections. This response contains no record data.
#[utoipa::path(get,path="/api/v1/apps/{app}/usage",tag="Apps",
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Current workspace totals",body=AppUsage),(status=404,description="Workspace unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_usage(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AppUsage>, ApiError> {
    let (mut tx, app, actor) = installation(&state, &user, id).await?;
    placement::require_primary(&state, &mut tx, id).await?;
    actor.require_manager()?;
    if app.state == "removed" {
        return Err(not_found());
    }
    let rows: Vec<(String, i64, i64)> =
        sqlx::query_as("SELECT collection,records,text_bytes FROM app_record_usage WHERE app=$1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let mut collections = Vec::new();
    for coll in app.definition["collections"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let name = coll["name"].as_str().ok_or_else(invalid)?;
        let (records, text_bytes) = rows
            .iter()
            .find(|r| r.0 == name)
            .map_or((0, 0), |r| (r.1, r.2));
        collections.push(AppCollectionSpace {
            collection: name.to_owned(),
            records,
            text_bytes,
            prune: keep(coll)?,
        });
    }
    let versions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_doc_versions WHERE app=$1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(AppUsage {
        revision: app.revision,
        collections,
        versions,
    }))
}

/// Changes are previewed first. Approve the exact preview with its opaque confirmation.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppRetention {
    /// The installation revision being changed.
    revision: i64,
    /// A collection in the current definition.
    collection: String,
    /// Rule to apply.
    prune: AppKeep,
    /// Set true to preview without deleting records or changing settings.
    dry_run: bool,
    /// Opaque confirmation returned by the preview.
    confirmation: Option<String>,
}

/// A bounded retention preview or completed change.
#[derive(Serialize, ToSchema)]
pub struct AppRetentionResult {
    /// Resulting installation revision.
    revision: i64,
    /// Number selected for this batch, at most 128.
    matched: usize,
    /// Whether the same rule currently selects additional records.
    more: bool,
    /// Number permanently removed in this transaction.
    removed: usize,
    /// Set only on previews. It binds the installation, caller, rule and selected versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    confirmation: Option<String>,
}

fn receipt(
    actor: &Actor,
    uid: i64,
    app: &App,
    request: &AppRetention,
    standing: bool,
    rows: &[Candidate],
) -> Result<String, ApiError> {
    let input = serde_json::to_vec(&(
        uid,
        app.id,
        app.revision,
        &request.collection,
        &request.prune,
        standing,
        rows,
    ))
    .map_err(ApiError::internal)?;
    let digest = hex::encode(rchat_crypto::hash::sha256(&input));
    Ok(sealed::seal(
        &actor.pepper,
        "app-retention-v1",
        &[&actor.name],
        &[&digest],
    ))
}

async fn review(
    state: &AppState,
    user: &crate::db::User,
    id: i64,
    req: AppRetention,
    standing: bool,
) -> Result<Json<AppRetentionResult>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, mut app, actor) = installation(state, user, id).await?;
    placement::require_primary(state, &mut tx, id).await?;
    actor.require_manager()?;
    if app.state != "on" {
        return Err(not_found());
    }
    app.match_revision(req.revision)?;
    let coll = collection(&app, &req.collection)?;
    req.prune.check(coll)?;
    let rows = candidates(
        &mut tx,
        db::is_sqlite(&state.db),
        id,
        &req.collection,
        &req.prune,
        actor.now,
    )
    .await?;
    let confirmation = receipt(&actor, user.uid, &app, &req, standing, &rows)?;
    let mut removed = 0;
    if !req.dry_run {
        if req.confirmation.as_deref() != Some(&confirmation) {
            return Err(stale());
        }
        if standing {
            let coll = app.definition["collections"]
                .as_array_mut()
                .and_then(|list| list.iter_mut().find(|c| c["name"] == req.collection))
                .ok_or_else(not_found)?;
            coll["prune"] = serde_json::to_value(&req.prune).map_err(ApiError::internal)?;
            let raw = encode(&app.definition, &settings)?;
            sqlx::query("UPDATE installed_apps SET definition=$1,revision=revision+1,previous=NULL,previous_until=NULL WHERE id=$2").bind(raw).bind(id).execute(&mut *tx).await?;
            app.revision += 1;
            crate::api::apps::remote::invalidate(&mut tx, id).await?;
            log(&mut tx, &app, &actor, "retention").await?;
        } else {
            removed = prune(&mut tx, &app, &rows).await?;
            if removed > 0 {
                log(&mut tx, &app, &actor, "pruned").await?;
            }
        }
    }
    tx.commit().await?;
    Ok(Json(AppRetentionResult {
        revision: app.revision,
        matched: rows.len().min(BATCH),
        more: rows.len() > BATCH,
        removed,
        confirmation: req.dry_run.then_some(confirmation),
    }))
}

/// Preview or prune one batch of old records.
///
/// This is a one-time operation. Confirming permanently removes up to 128 records including their documents.
#[utoipa::path(post,path="/api/v1/apps/{app}/usage/shrink",tag="Apps",request_body=AppRetention,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Retention preview or deletion result",body=AppRetentionResult),(status=404,description="App unavailable",body=ApiErrorBody),(status=409,description="Preview changed",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_shrink(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<AppRetention>,
) -> Result<Json<AppRetentionResult>, ApiError> {
    review(&state, &user, id, req, false).await
}

/// Preview or set a collection's automatic retention.
///
/// A confirmed rule applies to existing and future records. Keep all turns automatic pruning off.
#[utoipa::path(put,path="/api/v1/apps/{app}/rules",tag="Apps",request_body=AppRetention,
    params(("app"=i64,Path,description="Installation number")),
    responses((status=200,description="Retention preview or saved rule",body=AppRetentionResult),(status=404,description="App unavailable",body=ApiErrorBody),(status=409,description="Preview changed",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn app_retention(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<AppRetention>,
) -> Result<Json<AppRetentionResult>, ApiError> {
    review(&state, &user, id, req, true).await
}

async fn one(
    state: &AppState,
    id: i64,
    server: Option<String>,
    dm: Option<i64>,
) -> Result<(), ApiError> {
    let db = &state.db;
    let mut tx: Tx = db::begin_write(db).await?;
    let storage = match (&server, dm) {
        (Some(name), None) => {
            db::lock_server(&mut tx, name).await?;
            seal::copy_place(&mut tx, db::is_sqlite(db), seal::Source::Server(name)).await?
        }
        (None, Some(dm)) => seal::dm_place(&mut tx, db::is_sqlite(db), dm).await?,
        _ => return Ok(()),
    };
    if storage.floor().is_some() || db::ring(db).required() {
        return Ok(());
    }
    let Some(row)=sqlx::query("SELECT id,server,dm,definition,revision FROM installed_apps WHERE id=$1 AND state='on'
        AND NOT EXISTS (SELECT 1 FROM e2ee_spaces e WHERE e.state='on' AND (e.server=installed_apps.server OR e.dm_id=installed_apps.dm))")
        .bind(id).fetch_optional(&mut *tx).await? else{return Ok(());};
    if row.try_get::<Option<String>, _>("server")? != server
        || row.try_get::<Option<i64>, _>("dm")? != dm
    {
        return Ok(());
    }
    placement::require_primary(state, &mut tx, id).await?;
    let raw: String = row.try_get("definition")?;
    let app = App {
        id,
        server: server.unwrap_or_default(),
        dm,
        definition: serde_json::from_str(&raw).map_err(ApiError::internal)?,
        revision: row.try_get("revision")?,
        state: "on".into(),
        ..Default::default()
    };
    let now = state.clock.unix_ms();
    let mut remaining = BATCH;
    for coll in app.definition["collections"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if remaining == 0 {
            break;
        }
        let rule = keep(coll)?;
        if rule.keep == "all" {
            continue;
        }
        let name = coll["name"].as_str().ok_or_else(invalid)?;
        let rows = candidates(&mut tx, db::is_sqlite(db), id, name, &rule, now).await?;
        remaining -= prune(&mut tx, &app, &rows[..rows.len().min(remaining)]).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// One bounded pass in installation order under the normal jobs lease.
pub(crate) async fn sweep(state: &AppState) -> Result<(), ApiError> {
    if !Settings::cached(&state.db).await.workspace_apps {
        return Ok(());
    }
    let mut after = 0i64;
    loop {
        let page:Vec<(i64,Option<String>,Option<i64>)>=sqlx::query_as("SELECT id,server,dm FROM installed_apps WHERE state='on' AND id>$1 AND definition LIKE '%\"prune\"%' ORDER BY id LIMIT 32")
            .bind(after).fetch_all(&state.db).await?;
        if page.is_empty() {
            return Ok(());
        }
        for (id, server, dm) in page {
            after = id;
            if let Err(e) = one(state, id, server, dm).await {
                tracing::warn!(app = id, "Could not apply app retention: {}", e.error());
            }
            tokio::task::yield_now().await;
        }
    }
}
