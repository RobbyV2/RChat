//! Review a proposed definition under the same installation lock as an
//! update. Only schema paths and aggregate storage counts leave this module.

use super::{Actor, App, dm, encode, installation, placement, rules};
use crate::api::{
    ApiError, ApiErrorBody, Authed, Settings, SettingsExt as _, access::not_found, sealed,
};
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::AnyConnection;
use utoipa::ToSchema;

mod diff;
mod policy;
#[cfg(test)]
mod tests;

const RECEIPT: &str = "app-migration-v1";
const VALID_MS: i64 = 15 * 60 * 1000;

/// Proposed replacement of an installed definition.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppMigrationRequest {
    /// Current installation revision.
    pub revision: i64,
    /// Complete proposed format 1 definition.
    #[schema(value_type = Object)]
    pub definition: Value,
}

/// Manager-only migration metadata. No record or membership samples are returned.
#[derive(Debug, Serialize, ToSchema)]
pub struct AppMigrationPreview {
    /// Revision against which this definition was checked.
    pub revision: i64,
    /// Existing records gaining at least one new default, counted once per record.
    pub default_records: i64,
    /// Number of new index declarations, including those on new collections.
    pub new_indexes: usize,
    /// Changed definition paths in stable order.
    pub changes: Vec<String>,
    /// Changed paths requiring explicit review before the update.
    pub risks: Vec<String>,
    /// For a risky change, return this token with the exact definition within 15 minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<String>,
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn name(value: &Value) -> &str {
    // All named lists have been checked by the definition validator.
    value["name"].as_str().unwrap_or_default()
}

fn named<'a>(parent: &'a Value, key: &str, id: &str) -> Option<&'a Value> {
    items(parent, key).iter().find(|item| name(item) == id)
}

fn new_indexes<'a>(before: &'a Value, after: &'a Value) -> impl Iterator<Item = &'a Value> {
    items(after, "indexes")
        .iter()
        .filter(move |index| named(before, "indexes", name(index)).is_none())
}

fn visible_key(coll: &Value, key: &str) -> bool {
    let key = key.strip_prefix('-').unwrap_or(key);
    matches!(key, "id" | "created" | "updated" | "version")
        || !items(coll, "see_fields").iter().any(|mask| {
            (mask["fields"] == "*" || items(mask, "fields").iter().any(|field| field == key))
                && !policy::unconditional(&mask["rule"])
        })
}

/// Existing indexes keep their names, ordered keys and uniqueness. A new
/// unique constraint can report a collision even to a writer who cannot read
/// the conflicting row, so its whole key and every row must be visible.
pub(super) fn check_indexes(before: &Value, after: &Value) -> Result<(), ApiError> {
    for index in items(before, "indexes") {
        if named(after, "indexes", name(index)).is_none_or(|next| {
            next["keys"] != index["keys"] || (next["unique"] == true) != (index["unique"] == true)
        }) {
            return Err(ApiError::invalid(
                "Keep existing indexes, their key order and their uniqueness.",
                "indexes",
            ));
        }
    }
    let access_changed =
        before["see"] != after["see"] || before["see_fields"] != after["see_fields"];
    for index in items(after, "indexes")
        .iter()
        .filter(|index| index["unique"] == true)
    {
        // A later update must not be able to hide the constraint that an
        // earlier update was allowed to add to a public collection.
        if !access_changed && named(before, "indexes", name(index)).is_some() {
            continue;
        }
        if !policy::unconditional(&after["see"])
            || items(index, "keys")
                .iter()
                .any(|key| !key.as_str().is_some_and(|key| visible_key(after, key)))
        {
            return Err(ApiError::invalid(
                "Keep all records and unique index keys visible.",
                "indexes",
            ));
        }
    }
    Ok(())
}

// Retirement leaves the declaration and its stored values in place. A marker
// is metadata and never permits a removal, retype or default replacement.
fn retirement(schema: &Value) -> Result<(), ApiError> {
    if schema.get("retired").is_some_and(|v| !v.is_boolean()) {
        return Err(ApiError::invalid("Expected a retirement flag.", "retired"));
    }
    for child in items(schema, "fields")
        .iter()
        .chain(items(schema, "indexes"))
    {
        retirement(child)?;
    }
    if let Some(item) = schema.get("of") {
        retirement(item)?;
    }
    Ok(())
}

/// Called during preview and again on update. Unique keys are maintained on
/// writes, so they can be introduced without a backfill only on empty collections.
pub(super) async fn check_data(
    conn: &mut AnyConnection,
    app: &App,
    next: &Value,
) -> Result<(), ApiError> {
    let mut require_empty = Vec::new();
    for coll in items(next, "collections") {
        retirement(coll)?;
        let old = named(&app.definition, "collections", name(coll)).unwrap_or(&Value::Null);
        if old.is_null() {
            check_indexes(old, coll)?;
        }
        if new_indexes(old, coll).any(|index| index["unique"] == true) {
            require_empty.push(name(coll));
        }
    }
    for collection in require_empty {
        // Index-only existence check, including when an aggregate is missing.
        if sqlx::query("SELECT 1 FROM app_records WHERE app=$1 AND collection=$2 LIMIT 1")
            .bind(app.id)
            .bind(collection)
            .fetch_optional(&mut *conn)
            .await?
            .is_some()
        {
            return Err(ApiError::invalid(
                "Add a unique index only to an empty collection.",
                "indexes",
            ));
        }
    }
    Ok(())
}

fn fingerprint(app: &App, next: &Value) -> Result<String, ApiError> {
    let data = serde_json::to_vec(&(app.id, app.revision, next)).map_err(ApiError::internal)?;
    Ok(hex::encode(rchat_crypto::hash::sha256(&data)))
}

fn stale() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "Review and confirm this app update again.",
    )
}

/// Recompute the required review on the server, even when a client skips preview.
pub(super) fn check_approval(
    app: &App,
    actor: &Actor,
    next: &Value,
    confirmation: Option<&str>,
) -> Result<(), ApiError> {
    actor.require_manager()?;
    if diff::between(&app.definition, next).risks.is_empty() {
        return Ok(());
    }
    let digest = fingerprint(app, next)?;
    let parts = sealed::open(
        &actor.pepper,
        RECEIPT,
        &[&actor.name, &digest],
        confirmation.ok_or_else(stale)?,
        1,
    )
    .map_err(|_| stale())?;
    let expires: i64 = parts[0].parse().map_err(|_| stale())?;
    if actor.now >= expires || expires > actor.now.saturating_add(VALID_MS) {
        return Err(stale());
    }
    Ok(())
}

async fn preview(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    request: AppMigrationRequest,
) -> Result<AppMigrationPreview, ApiError> {
    actor.require_manager()?;
    if app.state == "removed" {
        return Err(not_found());
    }
    app.match_revision(request.revision)?;
    let next = &request.definition;
    encode(next, settings)?;
    if app.dm.is_some() {
        dm::allowed(next)?;
    }
    rules::upgrade(&app.definition, next)?;
    check_data(conn, app, next).await?;
    let diff = diff::between(&app.definition, next);
    let mut default_records = 0;
    if !diff.defaults.is_empty() {
        // A new top-level field cannot already have a stored value. Use only
        // the same per-collection totals available to the storage manager.
        let counts: Vec<(String, i64)> =
            sqlx::query_as("SELECT collection,records FROM app_record_usage WHERE app=$1")
                .bind(app.id)
                .fetch_all(conn)
                .await?;
        for (collection, count) in counts {
            if diff.defaults.contains(&collection) {
                default_records += count;
            }
        }
    }
    let confirmation = if diff.risks.is_empty() {
        None
    } else {
        let digest = fingerprint(app, next)?;
        let expires = actor.now.saturating_add(VALID_MS).to_string();
        Some(sealed::seal(
            &actor.pepper,
            RECEIPT,
            &[&actor.name, &digest],
            &[&expires],
        ))
    };
    Ok(AppMigrationPreview {
        revision: app.revision,
        default_records,
        new_indexes: diff.new_indexes,
        changes: diff.changes.into_iter().collect(),
        risks: diff.risks.into_iter().collect(),
        confirmation,
    })
}

/// Preview a compatible workspace definition update.
///
/// Managers can check schema and access changes without reading individual
/// records. Previewing never changes the installation or starts a migration.
#[utoipa::path(post, path = "/api/v1/apps/{app}/migration", operation_id = "app_migration", tag = "Apps",
    params(("app" = i64, Path, description = "Installation number")),
    request_body = AppMigrationRequest,
    responses((status = 200, description = "Migration metadata", body = AppMigrationPreview),
        (status = 400, description = "Incompatible definition", body = ApiErrorBody),
        (status = 404, description = "Installation unavailable", body = ApiErrorBody),
        (status = 409, description = "Revision changed", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn app_migration(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(request): Json<AppMigrationRequest>,
) -> Result<Json<AppMigrationPreview>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (mut tx, app, actor) = installation(&state, &user, id).await?;
    actor.require_manager()?;
    placement::require_primary(&state, &mut tx, id).await?;
    let result = preview(&mut tx, &app, &actor, &settings, request).await?;
    tx.commit().await?;
    Ok(Json(result))
}
