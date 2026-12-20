//! Delegated site administration. The site and each application have separate
//! switches. Removing either one narrows existing authorizations permanently.
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use crate::{
    api::{
        ApiError, ApiErrorBody, OkResp,
        access::not_found,
        admin::SiteAdmin,
        applications, instance_audit, ok,
        reauth::{AuthedSession, Session},
        sessions,
    },
    db,
    state::AppState,
};

/// Lock the affected applications before narrowing the grants. An in-flight
/// consent, exchange or refresh must either finish first or see the new revision.
pub(crate) async fn remove_all(conn: &mut AnyConnection, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE applications SET rev=rev+1,updated_at=$1 WHERE kind='oauth' AND may_ask_admin=1 AND deleted_at IS NULL")
        .bind(now).execute(&mut *conn).await?;
    remove(conn, None, now).await
}

async fn remove(conn: &mut AnyConnection, app: Option<&str>, now: i64) -> sqlx::Result<()> {
    // The stored permissions are canonical, single-space-separated scope words.
    // Remove the word from the individual tokens as well as the shared grant. A
    // later consent must never give an old bearer or refresh token staff powers.
    sqlx::query(
        "UPDATE grants SET scopes=TRIM(REPLACE(' ' || scopes || ' ', ' admin ', ' ')),updated_at=$1
      WHERE kind='application' AND (app_id=$2 OR $2 IS NULL) AND revoked_at IS NULL
      AND ' ' || scopes || ' ' LIKE '% admin %'",
    )
    .bind(now)
    .bind(app)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE grant_tokens SET scopes=TRIM(REPLACE(' ' || scopes || ' ', ' admin ', ' ')),successor=NULL
      WHERE revoked_at IS NULL AND ' ' || scopes || ' ' LIKE '% admin %' AND grant_id IN (
        SELECT id FROM grants WHERE kind='application' AND (app_id=$1 OR $1 IS NULL) AND revoked_at IS NULL)")
        .bind(app).execute(conn).await?;
    Ok(())
}

pub(super) async fn is_admin(conn: &mut AnyConnection, uid: i64) -> sqlx::Result<bool> {
    let value: Option<i64> =
        sqlx::query_scalar("SELECT is_site_admin FROM users WHERE uid=$1 AND suspended_at IS NULL")
            .bind(uid)
            .fetch_optional(conn)
            .await?;
    Ok(value == Some(1))
}

#[derive(Deserialize, IntoParams)]
pub struct ApplicationQuery {
    /// Match part of the application name or client id.
    q: Option<String>,
    /// Continue after this application id.
    after: Option<String>,
}

/// An OAuth application visible in site administration. Contains no credentials or individual grants.
#[derive(Serialize, ToSchema)]
pub struct AdminApplication {
    /// Client identifier.
    id: String,
    /// Public name of the application.
    name: String,
    /// Whether the site administrator has approved requests for the optional admin scope.
    may_ask_admin: bool,
    /// True while this application cannot sign people in.
    paused: bool,
    /// True if the current application identity has been verified by this site.
    verified: bool,
    /// Number of active grants across all accounts.
    grants: i64,
}

/// List applications registered on this site
///
/// Search by name or client identifier. Pages contain at most 50 rows, ordered by id.
#[utoipa::path(get,path="/api/v1/admin/applications",tag="Admin",params(ApplicationQuery),responses(
    (status=200,body=Vec<AdminApplication>,description="Registered applications"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Not a site administrator")
),security(("bearer"=[])))]
pub(crate) async fn admin_list_applications(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Query(query): Query<ApplicationQuery>,
) -> Result<super::requests::Private<Vec<AdminApplication>>, ApiError> {
    SiteAdmin::of(session.user)?;
    let search = query.q.unwrap_or_default();
    let needle = crate::api::admin::like_pattern(&search.trim().to_lowercase(), false);
    let rows = sqlx::query("SELECT a.id,a.name,a.may_ask_admin,a.paused_at,a.verified_at,
        (SELECT COUNT(*) FROM grants g WHERE g.app_id=a.id AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$3)) AS grants
        FROM applications a WHERE a.id>$1 AND a.deleted_at IS NULL AND a.kind='oauth'
        AND (LOWER(a.name) LIKE $2 ESCAPE '\\' OR LOWER(a.id) LIKE $2 ESCAPE '\\') ORDER BY a.id LIMIT 50")
        .bind(query.after.unwrap_or_default()).bind(needle).bind(state.clock.unix()).fetch_all(&state.db).await?;
    let mut results = Vec::with_capacity(rows.len());
    for row in rows {
        results.push(AdminApplication {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            may_ask_admin: row.try_get::<i64, _>("may_ask_admin")? != 0,
            paused: row.try_get::<Option<i64>, _>("paused_at")?.is_some(),
            verified: row.try_get::<Option<i64>, _>("verified_at")?.is_some(),
            grants: row.try_get("grants")?,
        });
    }
    Ok(super::requests::private(results))
}

async fn mark(
    state: &AppState,
    session: &Session,
    id: &str,
    enabled: bool,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    sessions::hold_owner(&mut tx, state, session).await?;
    if !is_admin(&mut tx, session.user.uid).await? {
        return Err(not_found());
    }
    applications::lock(&mut tx, id).await?;
    let changed = sqlx::query("UPDATE applications SET may_ask_admin=$1,rev=rev+1,updated_at=$2 WHERE id=$3 AND may_ask_admin<>$1")
        .bind(i64::from(enabled)).bind(now).bind(id).execute(&mut *tx).await?.rows_affected();
    if changed != 0 {
        if !enabled {
            remove(&mut tx, Some(id), now).await?;
        }
        instance_audit::record_in(
            &mut tx,
            &session.user.username,
            "application.may_ask_admin",
            Some(id),
            json!({"enabled":enabled}),
            now,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(ok())
}

/// Allow an application to request site administration
///
/// This never grants a permission. The site switch and a site administrator's
/// explicit consent are required for each sign-in that uses this permission.
#[utoipa::path(post,path="/api/v1/admin/applications/{id}/may_ask_admin",tag="Admin",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="The app can request the permission when the site allows it"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Not a site administrator or no such application"),
    (status=429,body=ApiErrorBody,description="Too many requests in the strict bucket")
),security(("bearer"=[])))]
pub(crate) async fn admin_allow_admin_scope(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    mark(&state, &session, &id, true).await
}

/// Stop an application from requesting site administration
///
/// Existing authorizations lose the permission immediately.
#[utoipa::path(delete,path="/api/v1/admin/applications/{id}/may_ask_admin",tag="Admin",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="The permission is removed from grants and cannot be requested"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Not a site administrator or no such application"),
    (status=429,body=ApiErrorBody,description="Too many requests in the strict bucket")
),security(("bearer"=[])))]
pub(crate) async fn admin_disallow_admin_scope(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    mark(&state, &session, &id, false).await
}
