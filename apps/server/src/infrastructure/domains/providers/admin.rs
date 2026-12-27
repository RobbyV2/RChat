use axum::{
    Json,
    extract::{Path, State},
};
use serde::Serialize;
use utoipa::ToSchema;

use super::catalog::Catalog;
use crate::api::{
    ApiError, ApiErrorBody, access::not_found, admin::SiteAdmin,
    admin_users::protections::check_admin, reauth::AuthedSession,
};
use crate::state::AppState;

/// Registration addresses for one provider on a site domain.
#[derive(Serialize, ToSchema)]
pub(crate) struct DomainProvider {
    /// Configured provider identifier used in the callback path.
    id: String,
    /// Public name on the sign-in button.
    name: String,
    /// Exact redirect URI to register for this domain.
    callback: String,
    /// Exact post-logout redirect URI to register for this domain.
    post_logout: String,
    /// The primary's logout endpoint for this provider across the site.
    backchannel_logout: String,
    /// Other active origins currently offering the same provider.
    also_offered_on: Vec<String>,
}

/// Providers offered at one domain, in the site's configured display order.
#[derive(Serialize, ToSchema)]
pub(crate) struct DomainSso {
    /// Registration URLs only. Credentials and linked accounts are never returned.
    providers: Vec<DomainProvider>,
}

/// Inspect sign-in providers on one domain
///
/// Requires a direct site administrator session. The URLs are built from
/// configured addresses only. This request never contacts an identity provider.
#[utoipa::path(get,path="/api/v1/admin/domains/{id}/sso",tag="Admin",operation_id="admin_domain_sso",
    params(("id"=i64,Path,description="Site domain identifier")),
    responses(
        (status=200,description="Providers and their registration addresses",body=DomainSso),
        (status=401,description="A signed-in session is required",body=ApiErrorBody),
        (status=404,description="Not a site administrator, or unknown or inactive address",body=ApiErrorBody),
        (status=429,description="Too many requests",body=ApiErrorBody),
        (status=503,description="Provider settings unavailable",body=ApiErrorBody)
    ),security(("bearer"=[])))]
pub(crate) async fn admin_domain_sso(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<DomainSso>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut conn = state.db.acquire().await?;
    check_admin(&mut conn, &session).await?;
    let catalog = Catalog::read(&mut conn, state.clock.unix()).await?;
    let current = catalog
        .rows
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(not_found)?;
    let primary = state
        .instance
        .public_url
        .as_ref()
        .filter(|url| {
            url.scheme() == "https"
                && catalog
                    .primary()
                    .is_some_and(|row| row.addr.origin() == url.origin().ascii_serialization())
        })
        .ok_or_else(not_found)?;
    let api = state.instance.api_url.as_ref().map_or_else(
        || format!("{}/api", primary.origin().ascii_serialization()),
        |url| url.as_str().trim_end_matches('/').to_owned(),
    );
    let origin = current.addr.origin();
    let mut providers = Vec::new();
    for cfg in &state.sso.config.providers {
        if !catalog.offered(current, cfg) {
            continue;
        }
        let id = &cfg.id;
        let callback = if current.primary {
            format!("{api}/auth/oidc/{id}/callback")
        } else {
            format!("{origin}/api/auth/oidc/{id}/callback")
        };
        providers.push(DomainProvider {
            id: id.clone(),
            name: cfg.name.clone(),
            callback,
            post_logout: format!("{origin}/login"),
            backchannel_logout: format!("{api}/auth/oidc/{id}/backchannel_logout"),
            also_offered_on: catalog
                .rows
                .iter()
                .filter(|row| row.id != current.id && catalog.offered(row, cfg))
                .map(|row| row.addr.origin())
                .collect(),
        });
    }
    Ok(Json(DomainSso { providers }))
}
