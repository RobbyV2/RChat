//! Read-only inventory for the operator. File-managed and unlisted addresses
//! are visible here even when they are absent from public discovery.
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::Address;
use crate::api::{
    ApiError, ApiErrorBody,
    access::not_found,
    admin::SiteAdmin,
    admin_users::protections::check_admin,
    reauth::{AuthedSession, Session},
};
use crate::state::AppState;

/// How one configured address serves accounts of this site.
#[derive(Serialize, ToSchema)]
pub(crate) struct AdminDomain {
    /// Stable database identifier retained when the address is disabled.
    pub(super) id: i64,
    /// DNS name and the port when it differs from 443.
    host: String,
    /// Whether this address is the primary instance origin.
    primary: bool,
    /// Operator-facing label, if set.
    label: Option<String>,
    /// Origin of the configuration, one of primary, env, file or site.
    source: String,
    /// Current state, one of active, pending or disabled.
    state: String,
    /// Whether this address is included in discovery on other active domains.
    listed: bool,
    /// Sessions currently associated with this domain.
    sessions: i64,
    /// Accounts originally registered at this address.
    accounts: i64,
    /// Time of the latest domain check, in Unix seconds, or null if never checked.
    checked_at: Option<i64>,
    /// Most recent successful verification in Unix seconds, or null if unavailable.
    verified_at: Option<i64>,
    /// Whether an operator forced activation of the domain.
    forced: bool,
    /// When the domain was added in Unix seconds.
    created_at: i64,
    /// Access profile assigned at registration, or null for the default.
    signup_profile: Option<String>,
    /// Profile limiting sessions issued on this address, if configured.
    cap_profile: Option<String>,
    /// Stable profile identifier to use when editing this address.
    cap_profile_id: Option<i64>,
    /// Admission policy for existing accounts.
    signin_rule: String,
    /// Names of settings changed specifically for this domain.
    overrides: Vec<String>,
}

/// A bounded page of configured addresses, including disabled records.
#[derive(Serialize, ToSchema)]
pub(crate) struct AdminDomains {
    /// Up to 64 domains in order of creation.
    pub(crate) domains: Vec<AdminDomain>,
    /// Pass this identifier as after for the next page. Null ends the list.
    next: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct DomainPage {
    pub(crate) after: Option<i64>,
}

async fn inventory(
    state: &AppState,
    session: &Session,
    after: i64,
    only: Option<i64>,
) -> Result<AdminDomains, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut conn = state.db.acquire().await?;
    check_admin(&mut conn, session).await?;
    if after < 0 {
        return Err(ApiError::invalid(
            "Expected a positive domain identifier",
            "after",
        ));
    }
    // Use a bounded scan over address ids. Both counts have a supporting
    // domain_id index. The response never includes an account or a token.
    let rows = sqlx::query(
        "SELECT d.id,d.host,d.port,d.is_primary,d.label,d.source,d.state,d.listed,
                d.checked_at,d.verified_at,d.forced,d.created_at,d.signin_rule,p.name AS profile,
                cap.name AS cap_profile,d.cap_profile_id,
                (SELECT COUNT(*) FROM domain_sessions WHERE domain_id=d.id) AS sessions,
                (SELECT COUNT(*) FROM domain_accounts WHERE domain_id=d.id) AS accounts
         FROM site_domains d LEFT JOIN profiles p ON d.signup_profile_id=p.id
         LEFT JOIN profiles cap ON cap.id=d.cap_profile_id
         WHERE d.id>$1 AND (CAST($2 AS BIGINT) IS NULL OR d.id=$2)
         ORDER BY d.id LIMIT 65",
    )
    .bind(after)
    .bind(only)
    .fetch_all(&mut *conn)
    .await?;
    let more = rows.len() > 64;
    let mut domains = Vec::with_capacity(rows.len().min(64));
    for row in rows.into_iter().take(64) {
        let addr = Address {
            host: row.try_get("host")?,
            port: u16::try_from(row.try_get::<i64, _>("port")?).map_err(ApiError::internal)?,
        };
        domains.push(AdminDomain {
            id: row.try_get("id")?,
            host: addr.authority(),
            primary: row.try_get::<i64, _>("is_primary")? != 0,
            label: row.try_get("label")?,
            source: row.try_get("source")?,
            state: row.try_get("state")?,
            listed: row.try_get::<i64, _>("listed")? != 0,
            sessions: row.try_get("sessions")?,
            accounts: row.try_get("accounts")?,
            checked_at: row.try_get("checked_at")?,
            verified_at: row.try_get("verified_at")?,
            forced: row.try_get::<i64, _>("forced")? != 0,
            created_at: row.try_get("created_at")?,
            signup_profile: row.try_get("profile")?,
            cap_profile: row.try_get("cap_profile")?,
            cap_profile_id: row.try_get("cap_profile_id")?,
            signin_rule: row.try_get("signin_rule")?,
            overrides: Vec::new(),
        });
    }
    let last = domains.last().map(|d| d.id);
    if let Some(end) = last {
        let first = domains[0].id;
        for row in sqlx::query("SELECT domain_id,key FROM domain_settings WHERE domain_id BETWEEN $1 AND $2 ORDER BY domain_id,key")
            .bind(first).bind(end).fetch_all(&mut *conn).await? {
            let id=row.try_get::<i64,_>("domain_id")?;
            if let Ok(index)=domains.binary_search_by_key(&id,|d|d.id){
                domains[index].overrides.push(row.try_get("key")?);
            }
        }
    }
    Ok(AdminDomains {
        domains,
        next: last.filter(|_| more),
    })
}

/// List site domains
///
/// Site administrators can inspect configured addresses and count their
/// associated accounts and sessions without disclosing the identities.
#[utoipa::path(get,path="/api/v1/admin/domains",tag="Admin",
    params(("after"=Option<i64>,Query,description="Domain identifier returned as next by the previous page.")),
    responses((status=200,description="Configured site addresses",body=AdminDomains),
        (status=400,description="Invalid paging identifier",body=ApiErrorBody),
        (status=404,description="Not a site administrator",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_domains(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Query(page): Query<DomainPage>,
) -> Result<Json<AdminDomains>, ApiError> {
    Ok(Json(
        inventory(&state, &session, page.after.unwrap_or_default(), None).await?,
    ))
}

/// Inspect a site domain
///
/// Return the current state and effective policy references of one configured
/// site address. This request does not perform a network check.
#[utoipa::path(get,path="/api/v1/admin/domains/{id}",tag="Admin",
    params(("id"=i64,Path,description="Domain identifier listed by this site.")),
    responses((status=200,description="Configured site address",body=AdminDomain),
        (status=404,description="Unknown domain or not a site administrator",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_domain(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<AdminDomain>, ApiError> {
    inventory(&state, &session, 0, Some(id))
        .await?
        .domains
        .pop()
        .map(Json)
        .ok_or_else(not_found)
}
