//! Placement, alternate site addresses, storage and paired-device transport.
//! Only the site administrator sees the combined operational settings.

pub(crate) mod cards;
pub(crate) mod domains;
pub(crate) mod hidden;
pub(crate) mod mesh;
pub(crate) mod placement;
pub(crate) mod stores;
pub(crate) mod waku;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderValue, header},
    response::Response,
    routing::{get, post},
};
use rchat_settings::items as st;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::api::{
    ApiError, ApiErrorBody,
    admin::SiteAdmin,
    admin_users::protections::check_admin,
    controls::{ConfigRecords, Control},
    instance_audit,
    reauth::AuthedSession,
    two_factor::requirements::hold_site_admins,
};
use crate::{db, state::AppState};

/// Device keys, policy details and operator inventories stay out of caches.
async fn private(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(mesh::routes())
        .route("/names/{name}", get(cards::resolve))
        .layer(axum::middleware::map_response(private))
        .merge(stores::routes())
}

pub(crate) fn strict_routes() -> Router<AppState> {
    Router::new()
        .merge(waku::routes())
        .route("/auth/handoff/pair", get(domains::handoff::handoff_pair))
        .route("/auth/handoff", post(domains::handoff::handoff_mint))
        .route(
            "/auth/handoff/exchange",
            post(domains::handoff::handoff_exchange),
        )
        .route(
            "/mesh/settings",
            get(mesh::gateway::mesh_settings).put(mesh::gateway::set_mesh_settings),
        )
        .layer(axum::middleware::map_response(private))
}

// Split deployments forward the entire /media prefix to media copies.
pub(crate) fn media_routes() -> Router<AppState> {
    Router::new()
        .route("/media/{id}/where", get(stores::handlers::media_where))
        .layer(axum::middleware::map_response(private))
}

pub(crate) fn strict_media_routes() -> Router<AppState> {
    Router::new()
        .merge(stores::destinations::routes())
        .merge(stores::public::routes())
        .merge(stores::tiers::warm::routes())
        .layer(axum::middleware::map_response(private))
}

pub(crate) fn admin_routes() -> Router<AppState> {
    placement::routes()
        .route("/admin/networks/hidden", get(hidden::admin_hidden_mirrors))
        .route(
            "/admin/networks/hidden/verify",
            post(hidden::admin_verify_hidden),
        )
        .route(
            "/admin/networks/ens/{name}",
            get(cards::ens::admin_resolve_ens),
        )
        .route(
            "/admin/domains/{id}/sso",
            get(domains::providers::admin_domain_sso),
        )
        .route(
            "/admin/domains",
            get(domains::admin::admin_domains).post(domains::manage::admin_add_domain),
        )
        .route(
            "/admin/domains/{id}",
            get(domains::admin::admin_domain).patch(domains::manage::admin_edit_domain),
        )
        .route(
            "/admin/domains/{id}/disable",
            post(domains::manage::admin_disable_domain),
        )
        .route(
            "/admin/domains/{id}/check",
            post(domains::verify::admin_check_domain),
        )
        .route("/admin/networks/card/renew", post(cards::renew))
        .route(
            "/admin/infrastructure",
            get(admin_infrastructure).patch(admin_update_infrastructure),
        )
        .layer(axum::middleware::map_response(private))
}

/// Placement policy configured for the copy serving this request.
#[derive(Default, Clone, Serialize, ToSchema)]
pub(crate) struct CopyConfig {
    /// Tags advertised by this copy as key=value pairs.
    tags: Vec<String>,
    /// Whether this copy only takes work from matching groups.
    dedicated: bool,
    /// Operator-assigned copy name, or null when generated at startup.
    id: Option<String>,
}

impl From<&placement::Config> for CopyConfig {
    fn from(config: &placement::Config) -> Self {
        Self {
            tags: config.tags(),
            dedicated: config.dedicated(),
            id: config.id(),
        }
    }
}

/// Startup settings for signed cards and name lookups.
#[derive(Serialize, ToSchema)]
struct AddressConfig {
    /// Whether signed card publication is configured.
    enabled: bool,
    /// Whether this copy can look up ArNS names using configured gateways.
    arns: bool,
    /// Days between automatic renewals of signed address cards.
    renew_days: u32,
}

/// Effective site controls for paired mesh devices.
#[derive(Serialize, ToSchema)]
pub(crate) struct MeshOptions {
    /// Allow device pairing for permitted spaces.
    pub(crate) mesh: bool,
    /// Accept messages from paired devices.
    pub(crate) mesh_uplink: bool,
    /// Minimum interval between radio transmissions, in seconds.
    pub(crate) mesh_rate_secs: u32,
    /// Days in the delayed delivery window.
    pub(crate) mesh_days_kept: u32,
    /// Days of keys to prepare for offline reading.
    pub(crate) mesh_days_ahead: u32,
    /// Hourly limit on held messages per account and space.
    pub(crate) mesh_held_per_hour: u32,
    /// Maximum submitted messages per minute per gateway.
    pub(crate) mesh_uplink_per_min: u32,
}

const MESH_KEYS: &[&str] = &[
    st::MESH.key(),
    st::MESH_UPLINK.key(),
    st::MESH_RATE_SECS.key(),
    st::MESH_DAYS_KEPT.key(),
    st::MESH_DAYS_AHEAD.key(),
    st::MESH_HELD_PER_HOUR.key(),
    st::MESH_UPLINK_PER_MIN.key(),
];

/// Mesh requests must observe the latest stored decision on every copy. An
/// unreadable setting refuses the operation instead of granting a default.
pub(crate) async fn mesh_options(state: &AppState) -> Result<MeshOptions, ApiError> {
    let values = db::instance::settings_among(&state.db, MESH_KEYS).await?;
    let read = |key: &'static str| {
        let c = Control::find(key).expect("registered mesh control");
        let value = values.get(key).map_or(c.default, String::as_str);
        c.parse(value).map_err(|e| ApiError::unavailable_by(e, key))
    };
    let number = |key| {
        read(key)?
            .parse()
            .map_err(|_| ApiError::unavailable_by("Invalid mesh setting", key))
    };
    Ok(MeshOptions {
        mesh: read(st::MESH.key())? == "1",
        mesh_uplink: read(st::MESH_UPLINK.key())? == "1",
        mesh_rate_secs: number(st::MESH_RATE_SECS.key())?,
        mesh_days_kept: number(st::MESH_DAYS_KEPT.key())?,
        mesh_days_ahead: number(st::MESH_DAYS_AHEAD.key())?,
        mesh_held_per_hour: number(st::MESH_HELD_PER_HOUR.key())?,
        mesh_uplink_per_min: number(st::MESH_UPLINK_PER_MIN.key())?,
    })
}

/// Site infrastructure information visible to an administrator.
#[derive(Serialize, ToSchema)]
pub(crate) struct Infrastructure {
    /// Listed site authorities, including the primary address when configured.
    domains: Vec<String>,
    /// Placement settings for the responding copy.
    copies: CopyConfig,
    /// Active backend, ready destinations, site placement rows and number of server overrides.
    storage: stores::StorageStatus,
    /// Settings for address cards and name resolution.
    addresses: AddressConfig,
    /// Previously published live card, or null before publication.
    card: Option<cards::CardInfo>,
    /// Current site mesh settings.
    mesh: MeshOptions,
    /// Keys managed by a config file or pinned in the environment.
    locked: Vec<String>,
}

async fn status(state: &AppState) -> Result<Json<Infrastructure>, ApiError> {
    let records = ConfigRecords::load(&state.db).await?;
    let domains = domains::listed(&mut *state.db.acquire().await?, &state.instance).await?;
    let locked = MESH_KEYS
        .iter()
        .copied()
        .chain([st::STORAGE_PLACEMENT.key()])
        .chain(stores::tiers::KEYS.iter().copied())
        .filter_map(Control::find)
        .filter(|c| records.file(c) || records.pins(c))
        .map(|c| c.key.to_owned())
        .collect();
    Ok(Json(Infrastructure {
        domains,
        copies: (*state.copy_config).clone(),
        storage: stores::status(state).await?,
        addresses: AddressConfig {
            enabled: cards::discovery(state).is_some(),
            arns: state.cards.arns(),
            renew_days: state.cards.renew_days(),
        },
        card: cards::status(state).await?,
        mesh: mesh_options(state).await?,
        locked,
    }))
}

/// Inspect this site's infrastructure settings
///
/// Requires a direct site administrator session. The response contains no gateway
/// credentials, storage connection strings, message content or pairing keys.
#[utoipa::path(get, path = "/api/v1/admin/infrastructure", tag = "Admin",
    responses((status = 200, description = "Current infrastructure settings", body = Infrastructure),
              (status = 404, description = "Not a site administrator", body = ApiErrorBody),
              (status = 503, description = "Settings unavailable", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_infrastructure(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<Infrastructure>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    check_admin(&mut *state.db.acquire().await?, &session).await?;
    status(&state).await
}

/// A partial change to site-wide placement and mesh controls.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InfrastructureEdit {
    /// Version 1 JSON table of site storage rules, or "default" for shipped rules.
    storage_placement: Option<String>,
    /// Enable the site's Filecoin tier policy. This does not authorize a transfer.
    filecoin: Option<bool>,
    /// Minimum original file size for warm storage in MiB, 0 to 1024.
    filecoin_min_mib: Option<u32>,
    /// Maximum committed monthly rate in USDFC, 0 to 1000000000. Zero blocks new commitments.
    filecoin_spend_cap_month: Option<u32>,
    /// Allow pairing in spaces which have mesh enabled.
    mesh: Option<bool>,
    /// Allow receipt of messages from paired devices.
    mesh_uplink: Option<bool>,
    /// Minimum interval in seconds between radio transmissions, 10 to 3600.
    mesh_rate_secs: Option<u32>,
    /// Days to accept delayed messages, 1 to 90.
    mesh_days_kept: Option<u32>,
    /// Days of keys to prepare in advance, 1 to 30.
    mesh_days_ahead: Option<u32>,
    /// Maximum held messages per account and space per hour, 10 to 100000.
    mesh_held_per_hour: Option<u32>,
    /// Maximum submitted messages per gateway per minute, 1 to 6000.
    mesh_uplink_per_min: Option<u32>,
}

impl InfrastructureEdit {
    fn changes(self) -> impl Iterator<Item = (&'static str, String)> {
        [
            (st::STORAGE_PLACEMENT.key(), self.storage_placement),
            (st::FILECOIN.key(), self.filecoin.map(|v| v.to_string())),
            (
                st::FILECOIN_MIN_MIB.key(),
                self.filecoin_min_mib.map(|v| v.to_string()),
            ),
            (
                st::FILECOIN_SPEND_CAP_MONTH.key(),
                self.filecoin_spend_cap_month.map(|v| v.to_string()),
            ),
            (st::MESH.key(), self.mesh.map(|v| v.to_string())),
            (
                st::MESH_UPLINK.key(),
                self.mesh_uplink.map(|v| v.to_string()),
            ),
            (
                st::MESH_RATE_SECS.key(),
                self.mesh_rate_secs.map(|v| v.to_string()),
            ),
            (
                st::MESH_DAYS_KEPT.key(),
                self.mesh_days_kept.map(|v| v.to_string()),
            ),
            (
                st::MESH_DAYS_AHEAD.key(),
                self.mesh_days_ahead.map(|v| v.to_string()),
            ),
            (
                st::MESH_HELD_PER_HOUR.key(),
                self.mesh_held_per_hour.map(|v| v.to_string()),
            ),
            (
                st::MESH_UPLINK_PER_MIN.key(),
                self.mesh_uplink_per_min.map(|v| v.to_string()),
            ),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
    }
}

/// Update mesh and storage settings
///
/// Applies the whole edit in one transaction. A pinned or invalid control
/// rejects all changes. Only the site administrator can edit these controls.
#[utoipa::path(patch, path = "/api/v1/admin/infrastructure", tag = "Admin",
    request_body = InfrastructureEdit,
    responses((status = 200, description = "Current infrastructure settings", body = Infrastructure),
              (status = 400, description = "Invalid or locked control", body = ApiErrorBody),
              (status = 404, description = "Not a site administrator", body = ApiErrorBody),
              (status = 503, description = "Settings unavailable", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_update_infrastructure(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(edit): Json<InfrastructureEdit>,
) -> Result<Json<Infrastructure>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = db::begin_write(&state.db).await?;
    hold_site_admins(&mut tx).await?;
    check_admin(&mut tx, &session).await?;
    let records = ConfigRecords::load_on(&mut tx).await?;
    let now = state.clock.unix();
    for (key, raw) in edit.changes() {
        let control = Control::find(key).expect("registered infrastructure control");
        records.editable(control)?;
        let value = control.parse(&raw).map_err(|e| ApiError::invalid(e, key))?;
        let old = db::instance::setting(&mut *tx, key).await?;
        let prior = old.as_deref().unwrap_or(control.default);
        if prior == value {
            continue;
        }
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(&value).execute(&mut *tx).await?;
        let detail = if key == st::STORAGE_PLACEMENT.key() {
            json!({"key":key,"custom":value != control.default})
        } else {
            json!({"key":key, "from":prior, "to":value})
        };
        instance_audit::record_in(
            &mut tx,
            &session.user.username,
            "settings.change",
            Some(key),
            detail,
            now,
        )
        .await?;
    }
    tx.commit().await?;
    status(&state).await
}

#[cfg(test)]
mod tests;
