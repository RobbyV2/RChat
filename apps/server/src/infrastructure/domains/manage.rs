//! Browser management of aliases. Only trusted operator configuration can
//! activate a hostname. Pending addresses are never network destinations.
pub(super) mod auth;
#[cfg(test)]
pub(super) mod tests;

use super::{Address, MAX};
use crate::api::{
    ApiError, ApiErrorBody, PublicSettings, PublicSettingsExt as _,
    access::not_found,
    brand, instance_audit,
    reauth::{AuthedSession, ReAuthBody},
    sessions,
};
use crate::{state::AppState, ws::WsEvent};
use auth::{Approval, input};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, Row};
use std::collections::BTreeSet;
use utoipa::ToSchema;

/// Register a DNS name for review. This request cannot grant ownership.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainAdd {
    /// DNS name with optional port. HTTPS defaults to port 443.
    host: String,
    /// Optional private administrative label, up to 100 characters.
    label: Option<String>,
    /// Include in public discovery once activated. Defaults to true.
    listed: Option<bool>,
    /// Fresh confirmation of the new address and its metadata.
    reauth: ReAuthBody,
}

/// Change only the supplied settings of a site address.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainEdit {
    /// Private label of up to 100 characters. An empty string clears it.
    label: Option<String>,
    /// Include this active address in public discovery.
    listed: Option<bool>,
    /// Active access profile ID limiting sessions issued on this address.
    /// Send null to remove the cap. Omit to leave it unchanged.
    #[serde(default, deserialize_with = "present_cap")]
    cap_profile: Option<Option<i64>>,
    /// Fresh confirmation of the address identifier and requested edit.
    reauth: ReAuthBody,
}

fn present_cap<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(input).map(Some)
}

impl DomainEdit {
    fn target(&self, id: i64) -> serde_json::Value {
        // Keep the original signed bytes for metadata-only requests. Clearing
        // a cap must require a different proof from leaving it untouched.
        match self.cap_profile {
            None => json!(["edit", id.to_string(), self.label, self.listed]),
            Some(cap) => json!(["edit", id.to_string(), self.label, self.listed, cap]),
        }
    }
}

/// Retire an address and end its sessions.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainDisable {
    /// Must be "sign_out". Sessions cannot be moved to another address.
    sessions: String,
    /// Fresh confirmation of the address identifier and sign-out.
    reauth: ReAuthBody,
}

/// Result of one committed site address change.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DomainChange {
    /// Stable identifier in the site inventory.
    id: i64,
    /// Address state after the change: pending, active or disabled.
    state: String,
    /// Number of sessions ended by the change.
    signed_out: i64,
}

fn label(raw: &str) -> Result<Option<String>, ApiError> {
    let clean = brand::clean_text(raw, 0, 100, false).map_err(|e| ApiError::invalid(e, "label"))?;
    Ok((!clean.is_empty()).then_some(clean))
}

fn conflict(text: &'static str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, text)
}

struct Editable {
    state: String,
    listed: bool,
    label: Option<String>,
    cap: Option<i64>,
}

async fn editable(conn: &mut AnyConnection, id: i64) -> Result<Editable, ApiError> {
    let row = sqlx::query(
        "SELECT is_primary,source,state,listed,label,cap_profile_id FROM site_domains WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    let state: String = row.try_get("state")?;
    if row.try_get::<i64, _>("is_primary")? != 0
        || !matches!(row.try_get::<String, _>("source")?.as_str(), "site" | "env")
        || !matches!(state.as_str(), "active" | "pending")
    {
        return Err(conflict("This address cannot be changed here"));
    }
    Ok(Editable {
        state,
        listed: row.try_get::<i64, _>("listed")? == 1,
        label: row.try_get("label")?,
        cap: row.try_get("cap_profile_id")?,
    })
}

async fn commit(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Any>,
    approval: &Approval,
    action: &'static str,
    result: DomainChange,
    revoked: BTreeSet<String>,
    cap_change: Option<(Option<i64>, Option<i64>)>,
) -> Result<Json<DomainChange>, ApiError> {
    let mut detail =
        json!({"domain_id":result.id,"state":result.state,"signed_out":result.signed_out});
    if let Some((before, after)) = cap_change {
        detail["previous_cap_profile_id"] = json!(before);
        detail["cap_profile_id"] = json!(after);
    }
    instance_audit::record_in(
        &mut tx,
        approval.actor(),
        action,
        None,
        detail,
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    // Pending rows have no public presence and are not in the routing map.
    if result.state == "pending" {
        return Ok(Json(result));
    }
    for name in revoked {
        sessions::revoked(state, &name);
    }
    // Even if this copy fails to refresh, tell other copies about the
    // committed change. The normal settings watcher retries the local read.
    let refreshed = state.domains.reload(state).await;
    state.hub.broadcast(WsEvent::SettingsChanged {
        settings: PublicSettings::cached(&state.db).await,
    });
    if result.signed_out != 0 {
        crate::e2ee::sessions::ended(state).await;
    }
    if let Err(error) = refreshed {
        tracing::warn!("Could not refresh site addresses after a domain change: {error}");
        return Err(ApiError::unavailable(
            "Address saved. Refresh the domain list.",
            None,
        ));
    }
    Ok(Json(result))
}

/// Add a pending site address
///
/// Requires a direct administrator session and fresh confirmation. A phrase
/// signs purpose `domains` with compact JSON `["add",host,label or "",listed or true]`.
/// A pending address is never contacted, published or activated by this request.
#[utoipa::path(post,path="/api/v1/admin/domains",tag="Admin",request_body=DomainAdd,
    responses((status=200,description="Pending address created",body=DomainChange),
        (status=400,description="Invalid site or address settings",body=ApiErrorBody),
        (status=401,description="Confirm this change",body=ApiErrorBody),
        (status=404,description="Not a site administrator",body=ApiErrorBody),
        (status=409,description="Address already present or limit reached",body=ApiErrorBody),
        (status=429,description="Too many attempts",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_add_domain(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    body: Result<Json<DomainAdd>, JsonRejection>,
) -> Result<Json<DomainChange>, ApiError> {
    let DomainAdd {
        host,
        label: raw,
        listed,
        reauth,
    } = input(&state, &session, body).await?;
    let addr = Address::parse(&host)
        .ok_or_else(|| ApiError::invalid("Expected a DNS name with an optional port", "host"))?;
    let raw = raw.unwrap_or_default();
    let label = label(&raw)?;
    let listed = listed.unwrap_or(true);
    let approval = Approval::confirm(&state, session, reauth, ("add", host, raw, listed)).await?;
    let mut tx = approval.writer(&state).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM site_domains WHERE state<>'disabled'")
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX as i64 {
        return Err(conflict("The site address list is full"));
    }
    let id = sqlx::query_scalar(
        "INSERT INTO site_domains(host,port,label,listed,state,source,created_at)
         VALUES($1,$2,$3,$4,'pending','site',$5) ON CONFLICT(host,port) DO NOTHING RETURNING id",
    )
    .bind(addr.host)
    .bind(i64::from(addr.port))
    .bind(label)
    .bind(i64::from(listed))
    .bind(state.clock.unix())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| conflict("This address is already in the inventory"))?;
    commit(
        &state,
        tx,
        &approval,
        "domain.add",
        DomainChange {
            id,
            state: "pending".into(),
            signed_out: 0,
        },
        BTreeSet::new(),
        None,
    )
    .await
}

/// Edit a site address
///
/// Change the private label, listing flag or cap profile. A phrase signs purpose
/// `domains` and compact JSON `["edit",id as a string,label or null,listed or null]`.
/// When supplying `cap_profile`, append the numeric profile ID or null as the fifth
/// element. The cap applies to new and existing sessions issued on this address.
#[utoipa::path(patch,path="/api/v1/admin/domains/{id}",tag="Admin",request_body=DomainEdit,
    params(("id"=i64,Path,description="Address identifier from the site inventory.")),
    responses((status=200,description="Updated site address",body=DomainChange),
        (status=400,description="Invalid address edit",body=ApiErrorBody),
        (status=401,description="Confirm this change",body=ApiErrorBody),
        (status=404,description="Unknown address or not an administrator",body=ApiErrorBody),
        (status=409,description="Address cannot be edited here",body=ApiErrorBody),
        (status=429,description="Too many attempts",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_edit_domain(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    body: Result<Json<DomainEdit>, JsonRejection>,
) -> Result<Json<DomainChange>, ApiError> {
    let edit = input(&state, &session, body).await?;
    if edit.label.is_none() && edit.listed.is_none() && edit.cap_profile.is_none() {
        return Err(ApiError::invalid(
            "Change the label, listing or cap profile",
            "label",
        ));
    }
    let label = edit.label.as_deref().map(label).transpose()?;
    let target = edit.target(id);
    let approval = Approval::confirm(&state, session, edit.reauth, target).await?;
    let mut tx = approval.writer(&state).await?;
    let old = editable(&mut tx, id).await?;
    // The writer holds the site-admin and configuration locks shared by
    // profile retirement and file applies through this transaction's commit.
    if let Some(Some(profile)) = edit.cap_profile {
        super::caps::check_assignment(&mut tx, profile).await?;
    }
    let cap = edit.cap_profile.unwrap_or(old.cap);
    let listed = edit.listed.unwrap_or(old.listed);
    let label = label.unwrap_or_else(|| old.label.clone());
    let result = DomainChange {
        id,
        state: old.state,
        signed_out: 0,
    };
    if old.listed == listed && old.label == label && old.cap == cap {
        tx.rollback().await?;
        return Ok(Json(result));
    }
    let updated = sqlx::query(
        "UPDATE site_domains SET label=$1,listed=$2,cap_profile_id=$3 WHERE id=$4
         AND is_primary=0 AND source IN ('site','env') AND state IN ('active','pending')",
    )
    .bind(label)
    .bind(i64::from(listed))
    .bind(cap)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(not_found());
    }
    if listed
        && !old.listed
        && result.state == "active"
        && crate::infrastructure::cards::discovery(&state).is_some()
        && super::listed(&mut tx, &state.instance).await?.len() > 12
    {
        return Err(conflict("The address card is full. Remove a route first."));
    }
    commit(
        &state,
        tx,
        &approval,
        "domain.change",
        result,
        BTreeSet::new(),
        (old.cap != cap).then_some((old.cap, cap)),
    )
    .await
}

/// Disable a site address
///
/// Ends only sessions issued on this address. A phrase signs purpose `domains`
/// and compact JSON `["disable",id as a string,"sign_out"]`. The primary and
/// file-managed addresses cannot be disabled through this endpoint.
#[utoipa::path(post,path="/api/v1/admin/domains/{id}/disable",tag="Admin",request_body=DomainDisable,
    params(("id"=i64,Path,description="Address identifier from the site inventory.")),
    responses((status=200,description="Address disabled and sessions ended",body=DomainChange),
        (status=400,description="Invalid session action",body=ApiErrorBody),
        (status=401,description="Confirm this change",body=ApiErrorBody),
        (status=404,description="Unknown address or not an administrator",body=ApiErrorBody),
        (status=409,description="Address cannot be disabled here",body=ApiErrorBody),
        (status=429,description="Too many attempts",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_disable_domain(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    body: Result<Json<DomainDisable>, JsonRejection>,
) -> Result<Json<DomainChange>, ApiError> {
    let DomainDisable { sessions, reauth } = input(&state, &session, body).await?;
    if sessions != "sign_out" {
        return Err(ApiError::invalid(
            "Choose sign_out to end this address's sessions",
            "sessions",
        ));
    }
    let approval = Approval::confirm(
        &state,
        session,
        reauth,
        ("disable", id.to_string(), sessions),
    )
    .await?;
    let mut tx = approval.writer(&state).await?;
    editable(&mut tx, id).await?;
    // Acquire the domain row before deleting sessions. Issuance holds it
    // FOR SHARE on Postgres. A later start cannot revive a retired env seed.
    if sqlx::query("UPDATE site_domains SET state='disabled',source='site',verified_at=NULL,checked_at=NULL,
        addresses_at=NULL,check_error=NULL,address_error=NULL,address_answers='[]'
        WHERE id=$1 AND is_primary=0 AND source IN ('site','env') AND state IN ('active','pending')")
        .bind(id).execute(&mut *tx).await?.rows_affected()!=1 {
        return Err(not_found());
    }
    let mut revoked = BTreeSet::new();
    let mut signed_out = 0;
    {
        let mut names = sqlx::query_scalar::<_,String>(
            "DELETE FROM tokens WHERE token IN (SELECT token FROM domain_sessions WHERE domain_id=$1) RETURNING username"
        ).bind(id).fetch(&mut *tx);
        while let Some(name) = names.try_next().await? {
            signed_out += 1;
            revoked.insert(name);
        }
    }
    commit(
        &state,
        tx,
        &approval,
        "domain.disable",
        DomainChange {
            id,
            state: "disabled".into(),
            signed_out,
        },
        revoked,
        None,
    )
    .await
}
