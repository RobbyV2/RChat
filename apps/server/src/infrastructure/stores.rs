//! Hosted storage decisions. Both the offer and the write use the same policy.
//! A public store needs a complete write, key, delete and read path before it
//! can be ready. In particular a running gateway alone cannot accept uploads.

use axum::http::StatusCode;
use rchat_placement::{
    Ask, Class, Level, Placement, Refusal, Row, RowsError, Scope, Site, Store, Uploader, decide,
    parse_rows, refusal_text, shipped_site,
};
use serde::Serialize;
use sqlx::AnyConnection;
use utoipa::ToSchema;

use crate::api::ApiError;
use crate::db;
use crate::state::AppState;

pub(crate) mod destinations;
pub(crate) mod handlers;
mod media;
pub(crate) mod public;
mod rows;
#[cfg(test)]
mod tests;
pub(crate) mod tiers;

pub(crate) use handlers::routes;
pub(crate) use media::{
    MediaPlacement, UploadedMedia, at_send, level, prepare, record, require_instance, upload_plan,
};

const CONTROL: &str = rchat_settings::items::STORAGE_PLACEMENT.key();

fn problem(error: RowsError) -> &'static str {
    match error {
        RowsError::Malformed => "Choose a version 1 storage table with one row per file type",
        RowsError::Missing(_) => "The site needs a storage rule for every file type",
        RowsError::Invalid(_, reason) => reason,
    }
}

/// Check a site edit with the same parser that supplies the upload decision.
pub(crate) fn validate_site(raw: &str) -> Result<(), &'static str> {
    if raw == "default" {
        return Ok(());
    }
    parse_rows(raw.as_bytes(), Scope::Site)
        .map(|_| ())
        .map_err(problem)
}

/// An absent setting or the explicit default inherits the shipped rules. Bad data must never
/// silently re-enable a destination the operator might have disabled.
fn configured(raw: Option<&str>, max: u64) -> Result<Site, ApiError> {
    let mut site = shipped_site(max);
    site.ready = [Store::Instance].into();
    if let Some(raw) = raw.filter(|raw| *raw != "default") {
        site.rows = parse_rows(raw.as_bytes(), Scope::Site)
            .map_err(|error| ApiError::unavailable_by(problem(error), CONTROL))?;
    }
    Ok(site)
}

async fn site(conn: &mut AnyConnection, max: u64) -> Result<Site, ApiError> {
    let raw = db::instance::setting(conn, CONTROL).await?;
    configured(raw.as_deref(), max)
}

/// Only the upload preference and saved preference come from the client.
/// Each handler fixes or restricts the file class before applying the choices.
#[derive(Clone, Copy, Default)]
pub(crate) struct Choice {
    /// An explicit destination. A refusal here must reach the uploader.
    pub(crate) store: Option<Store>,
    /// An account preference that can fall back to an allowed default.
    pub(crate) saved: Option<Store>,
}

/// The site and the narrowing of an already resolved place. A DM or an
/// account-wide file has no server row.
pub(crate) struct Policy {
    site: Site,
    place: Option<Vec<(Class, Row)>>,
}

impl Policy {
    /// Read current rules on the caller's connection, including inside the
    /// transaction that claims an earlier upload for a message.
    pub(crate) async fn load(
        conn: &mut AnyConnection,
        server: Option<&str>,
        max: u64,
    ) -> Result<Self, ApiError> {
        let site = site(conn, max).await?;
        let place = match server {
            Some(server) => Some(rows::read(conn, server).await?),
            None => None,
        };
        Ok(Self { site, place })
    }

    fn ask(&self, class: Class, level: Level, size: u64, choice: Choice) -> Ask<'_> {
        Ask {
            class,
            site: Some(&self.site),
            place: self.place.as_deref(),
            p2p: false,
            level,
            // Neither publicity nor an uploader-owned node is established by
            // a query string. No hosted byte upload grants either capability.
            public_place: false,
            own_node: false,
            saved: choice.saved,
            this_upload: choice.store,
            uploader: Uploader::Account,
            size,
        }
    }

    /// Decide using the final byte count after any photo metadata stripping.
    pub(crate) fn placement(
        &self,
        class: Class,
        level: Level,
        size: usize,
        choice: Choice,
    ) -> Result<Placement, ApiError> {
        let placement = decide(&self.ask(class, level, size as u64, choice)).map_err(refused)?;
        require_instance(&placement, size)?;
        Ok(placement)
    }
}

fn refused(refusal: Refusal) -> ApiError {
    let text = refusal_text(&refusal);
    match refusal {
        Refusal::TooLarge { .. } => ApiError::limit(
            StatusCode::PAYLOAD_TOO_LARGE,
            text,
            &rchat_settings::items::UPLOAD_MAX_MIB,
        ),
        Refusal::Paused { .. } | Refusal::NoStore => ApiError::unavailable_by(text, CONTROL),
        Refusal::Unavailable { .. } | Refusal::Guest => {
            ApiError::unavailable_at(StatusCode::FORBIDDEN, text)
        }
    }
}

/// Active hosted storage and the site's versioned placement rules.
#[derive(Serialize, ToSchema)]
pub(crate) struct StorageStatus {
    /// Backend used by instance media, either database or s3.
    backend: &'static str,
    /// Stores that accept hosted writes when a file type allows them.
    #[schema(value_type = Vec<String>)]
    ready: Vec<Store>,
    /// Rules in the same format accepted by the storage placement setting.
    placement: SiteStorage,
    /// Servers whose own preferred destination is superseded by a site force.
    overridden_servers: i64,
    /// Effective tier schedules and service availability, visible only to the site operator.
    filecoin: tiers::FilecoinStatus,
}

/// All site rules, including types that cannot be delegated to a server.
#[derive(Serialize, ToSchema)]
struct SiteStorage {
    /// Format version, currently 1.
    v: u8,
    /// One row per file type.
    rows: Vec<SiteStorageRule>,
}

/// A site rule can also request IPFS pinning and storage tiers.
#[derive(Serialize, ToSchema)]
struct SiteStorageRule {
    /// The allowed, preferred and required destinations.
    #[serde(flatten)]
    rule: rows::ServerStorageRule,
    /// Optional tier schedule for IPFS files. This never enables spending.
    tiers: Option<StorageTiers>,
    /// Whether the site requested a second pin with a configured service.
    also_pin_remote: bool,
}

/// Tier schedule for files that have not been read.
#[derive(Serialize, ToSchema)]
struct StorageTiers {
    /// Days before the first warm copy is due.
    warm_after_days: u16,
    /// Days before a cold copy is due, or null to keep warm copies.
    cold_after_days: Option<u16>,
}

/// Return the effective rules without addresses, object names or credentials.
pub(crate) async fn status(state: &AppState) -> Result<StorageStatus, ApiError> {
    let mut conn = state.db.acquire().await?;
    let site = site(&mut conn, state.limits.upload_bytes() as u64).await?;
    let overridden_servers = rows::overrides(&mut conn, &site).await?;
    let rows = site
        .rows
        .iter()
        .map(|(class, row)| SiteStorageRule {
            rule: rows::ServerStorageRule::new(*class, row),
            tiers: row.tiers.map(|tiers| StorageTiers {
                warm_after_days: tiers.warm_after_days,
                cold_after_days: tiers.cold_after_days,
            }),
            also_pin_remote: row.also_pin_remote,
        })
        .collect();
    Ok(StorageStatus {
        backend: if state.bucket().is_some() {
            "s3"
        } else {
            "database"
        },
        filecoin: tiers::status(&mut conn, &state.filecoin, &site, state.clock.unix()).await?,
        ready: site.ready.into_iter().collect(),
        placement: SiteStorage { v: 1, rows },
        overridden_servers,
    })
}

/// Uploads extend the ordinary media reference. Keep the shared reference
/// type for existing SDKs and mark the additional response field optional.
pub(crate) struct PlacementSchema;

impl utoipa::Modify for PlacementSchema {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::{Ref, RefOr, Schema};

        let Some(RefOr::T(Schema::Object(media))) = doc
            .components
            .as_mut()
            .and_then(|c| c.schemas.get_mut("MediaRef"))
        else {
            return;
        };
        let mut placement = Ref::from_schema_name("MediaPlacement");
        placement.description = "Storage information returned with a successful upload.".into();
        media
            .properties
            .insert("placement".into(), RefOr::Ref(placement));
    }
}
