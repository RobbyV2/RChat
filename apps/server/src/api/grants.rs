//! A person can inspect and narrow their application grants even when the site
//! stops offering new sign-ins. A new permission always goes through consent.
pub(crate) mod activity;
pub(crate) mod record;
#[cfg(test)]
mod tests;

use super::{
    ApiError, ApiErrorBody, OkResp,
    access::not_found,
    applications::{self, ApplicationCard},
    ok,
    reauth::{AuthedSession, Session},
    sessions,
};
use crate::{db, state::AppState, ws::WsEvent};
use axum::{
    Json,
    extract::{Path, State},
    http::header,
};
use rchat_identity::scopes;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row, any::AnyRow};
use std::collections::HashMap;
use utoipa::ToSchema;

type Private<T> = ([(header::HeaderName, &'static str); 1], Json<T>);
fn private<T>(value: T) -> Private<T> {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

/// A sign-in remembered for one application. Contains no credentials.
#[derive(Serialize, ToSchema)]
pub struct ConnectedApplication {
    /// Stable number for managing this grant.
    id: i64,
    /// Current identity, including the owner names and verification status.
    application: ApplicationCard,
    /// Current permissions in the order approved.
    scopes: Vec<String>,
    /// Application encryption device, once approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    e2ee_device_id: Option<String>,
    /// Unix seconds when a pending encryption review expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted_review_until: Option<i64>,
    /// Servers the application may use.
    servers: Vec<String>,
    /// Servers the application may join or leave for this person.
    joins: Vec<String>,
    /// Live sign-ins, counting each rotating token family once.
    devices: i64,
    /// Unix seconds when this person first approved the application.
    granted_at: i64,
    /// Unix seconds of the last recorded use, if any.
    last_used_at: Option<i64>,
}

fn list(row: &AnyRow, name: &str) -> Result<Vec<String>, ApiError> {
    Ok(row
        .try_get::<Option<String>, _>(name)?
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(ApiError::internal)?
        .unwrap_or_default())
}

async fn connected(
    conn: &mut AnyConnection,
    state: &AppState,
    uid: i64,
    id: Option<i64>,
    instance_name: &str,
) -> Result<Vec<ConnectedApplication>, ApiError> {
    let now = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(now);
    let owner_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.app_id,u.display_name FROM application_members m JOIN users u ON u.uid=m.uid
         JOIN grants g ON g.app_id=m.app_id WHERE g.uid=$1 AND g.revoked_at IS NULL
           AND m.role='owner' AND m.state='active' AND m.seat='' ORDER BY m.added_at,u.uid",
    )
    .bind(uid)
    .fetch_all(&mut *conn)
    .await?;
    let mut owners = HashMap::<String, Vec<String>>::new();
    for (app, owner) in owner_rows {
        owners.entry(app).or_default().push(owner);
    }
    let rows=sqlx::query(
        "SELECT a.*,g.id AS grant_id,g.scopes AS granted,g.servers,g.joins,g.created_at AS granted_at,g.last_used_at,g.e2ee_device_id,
          (SELECT MAX(p.expires_at) FROM auth_pending p WHERE p.kind='e2ee_access_review' AND p.uid=g.uid AND p.app_id=g.app_id
             AND p.lookup='e2ee:' || CAST(g.id AS TEXT) AND p.expires_at>$2) AS encrypted_review_until,
          (SELECT COUNT(*) FROM proxy_sessions ps WHERE ps.grant_id=g.id AND ps.expires_at>$2 AND ps.last_seen_at>$2-43200)
          + (SELECT COUNT(DISTINCT s.sid) FROM grant_sessions s JOIN grant_tokens t ON t.sid=s.sid AND t.grant_id=s.grant_id
           WHERE s.grant_id=g.id AND t.revoked_at IS NULL AND t.expires_at>$2 AND t.used_at IS NULL
             AND (t.offline=1 OR (s.ended_at IS NULL AND EXISTS(
               SELECT 1 FROM tokens original JOIN users account ON account.username=original.username
               WHERE COALESCE(original.session_id,original.token)=s.token_id AND account.uid=g.uid
               AND original.created_at>=$3 AND (original.created_at>=$4 OR original.last_used_at>=$4))))) AS devices
         FROM grants g JOIN applications a ON a.id=g.app_id
         WHERE g.uid=$1 AND g.kind='application' AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$2)
           AND a.deleted_at IS NULL AND ($5=0 OR g.id=$5) ORDER BY COALESCE(g.last_used_at,g.created_at) DESC,g.id DESC")
        .bind(uid).bind(now).bind(born).bind(used).bind(id.unwrap_or(0)).fetch_all(conn).await?;
    rows.iter()
        .map(|row| {
            let id: String = row.try_get("id")?;
            let (names, run_by) = if row.try_get::<String, _>("kind")? == "proxy" {
                (vec![], instance_name.to_owned())
            } else {
                (owners.remove(&id).unwrap_or_default(), String::new())
            };
            Ok(ConnectedApplication {
                id: row.try_get("grant_id")?,
                application: ApplicationCard::from_row(row, id, names, run_by)?,
                scopes: row
                    .try_get::<String, _>("granted")?
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect(),
                servers: list(row, "servers")?,
                joins: list(row, "joins")?,
                e2ee_device_id: row.try_get("e2ee_device_id")?,
                encrypted_review_until: row.try_get("encrypted_review_until")?,
                devices: row.try_get("devices")?,
                granted_at: row.try_get("granted_at")?,
                last_used_at: row.try_get("last_used_at")?,
            })
        })
        .collect()
}

pub(crate) fn changed(state: &AppState, username: &str) {
    state.hub.broadcast(WsEvent::GrantsChanged {
        username: username.to_owned(),
    });
}

async fn owner(
    conn: &mut AnyConnection,
    state: &AppState,
    session: &Session,
    id: i64,
) -> Result<String, ApiError> {
    sessions::hold_owner(conn, state, session).await?;
    let app:String=sqlx::query_scalar("SELECT app_id FROM grants WHERE id=$1 AND uid=$2 AND kind='application' AND revoked_at IS NULL")
        .bind(id).bind(session.user.uid).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    applications::lock_consent(conn, &app).await?;
    Ok(app)
}

/// List connected applications
///
/// Includes only the current account's live grants. Sign-out keeps a grant in
/// this list. Removing an application forgets the grant.
#[utoipa::path(get,path="/api/v1/me/grants",tag="Account",responses(
    (status=200,body=Vec<ConnectedApplication>,description="Applications by most recent use"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required")
),security(("bearer"=[])))]
pub(crate) async fn connected_applications(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Private<Vec<ConnectedApplication>>, ApiError> {
    let policy = super::policy::Policy::cached(&state.db).await;
    let mut conn = state.db.acquire().await?;
    Ok(private(
        connected(
            &mut conn,
            &state,
            session.user.uid,
            None,
            &policy.brand.instance_name,
        )
        .await?,
    ))
}

/// Narrow a grant. Omitted lists stay unchanged.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NarrowGrant {
    /// Keep these granted permissions, including openid and profile.
    scopes: Option<Vec<String>>,
    /// Keep these previously approved servers.
    servers: Option<Vec<String>>,
    /// Keep these previously approved server joins.
    joins: Option<Vec<String>>,
}

fn subset(
    current: Vec<String>,
    asked: Option<Vec<String>>,
    field: &str,
) -> Result<Vec<String>, ApiError> {
    let Some(asked) = asked else {
        return Ok(current);
    };
    if asked.len() > current.len() || asked.iter().any(|s| !current.contains(s)) {
        return Err(ApiError::invalid(
            "Adding access requires a new approval",
            field,
        ));
    }
    let kept: Vec<_> = current
        .into_iter()
        .filter(|item| asked.contains(item))
        .collect();
    if kept.len() != asked.len() {
        return Err(ApiError::invalid("Choose each item once", field));
    }
    Ok(kept)
}

/// Keep previously issued credentials narrow even after a later approval.
/// Restoring an application setting also must not restore access to old tokens.
pub(crate) async fn narrow_tokens(
    conn: &mut AnyConnection,
    grant: i64,
    permissions: &str,
) -> Result<(), ApiError> {
    let issued: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT scopes FROM grant_tokens WHERE grant_id=$1 AND revoked_at IS NULL",
    )
    .bind(grant)
    .fetch_all(&mut *conn)
    .await?;
    for original in issued {
        let kept: Vec<_> = original
            .split_ascii_whitespace()
            .filter(|old| permissions.split_ascii_whitespace().any(|s| s == *old))
            .collect();
        let reduced = kept.join(" ");
        if reduced != original {
            sqlx::query(
                "UPDATE grant_tokens SET scopes=$1,offline=$2,successor=NULL
                WHERE grant_id=$3 AND scopes=$4 AND revoked_at IS NULL",
            )
            .bind(reduced)
            .bind(i64::from(kept.contains(&"offline_access")))
            .bind(grant)
            .bind(original)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Reduce an application's access
///
/// Remove permissions or approved servers. Adding access requires a new approval.
/// Removing the servers or join permission also clears the matching selection.
#[utoipa::path(patch,path="/api/v1/me/grants/{id}",tag="Account",params(("id"=i64,Path,description="Grant number")),request_body=NarrowGrant,responses(
    (status=200,body=ConnectedApplication,description="Narrowed grant"),
    (status=400,body=ApiErrorBody,description="Invalid selection or additional access"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required"),
    (status=404,body=ApiErrorBody,description="No such grant of this account")
),security(("bearer"=[])))]
pub(crate) async fn narrow_grant(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    Json(req): Json<NarrowGrant>,
) -> Result<Private<ConnectedApplication>, ApiError> {
    let policy = super::policy::Policy::cached(&state.db).await;
    let mut tx = db::begin_write(&state.db).await?;
    let app = owner(&mut tx, &state, &session, id).await?;
    let uid = session.user.uid;
    let mut grant = connected(&mut tx, &state, uid, Some(id), &policy.brand.instance_name)
        .await?
        .pop()
        .ok_or_else(not_found)?;
    grant.scopes = subset(grant.scopes, req.scopes, "scopes")?;
    let has = |s: &str| grant.scopes.iter().any(|scope| scope == s);
    if !has("openid") || !has("profile") || scopes::normalize_ticks(&grant.scopes) != grant.scopes {
        return Err(ApiError::invalid(
            "Keep sign-in, profile and the permissions this selection needs",
            "scopes",
        ));
    }
    grant.servers = subset(grant.servers, req.servers, "servers")?;
    if has("servers.join")
        && !grant.joins.is_empty()
        && req.joins.as_ref().is_some_and(Vec::is_empty)
    {
        return Err(ApiError::invalid(
            "Turn off the join permission to remove all joins",
            "joins",
        ));
    }
    grant.joins = subset(grant.joins, req.joins, "joins")?;
    if !has("servers") {
        grant.servers.clear();
    }
    if !has("servers.join") {
        grant.joins.clear();
    }
    let permissions = grant.scopes.join(" ");
    let now = state.clock.unix();
    sqlx::query("UPDATE grants SET scopes=$1,servers=$2,joins=$3,updated_at=$4 WHERE id=$5 AND uid=$6 AND revoked_at IS NULL")
        .bind(&permissions).bind(serde_json::to_string(&grant.servers).map_err(ApiError::internal)?)
        .bind(serde_json::to_string(&grant.joins).map_err(ApiError::internal)?).bind(now).bind(id).bind(uid).execute(&mut *tx).await?;
    narrow_tokens(&mut tx, id, &permissions).await?;
    if !grant.scopes.iter().any(|s| s == "encrypted.read") {
        crate::e2ee::application::disable(&mut tx, None, Some(id), now).await?;
    }
    cancel_codes(&mut tx, uid, &app).await?;
    let grant = connected(&mut tx, &state, uid, Some(id), &policy.brand.instance_name)
        .await?
        .pop()
        .ok_or_else(not_found)?;
    tx.commit().await?;
    sessions::revoked(&state, &session.user.username);
    changed(&state, &session.user.username);
    Ok(private(grant))
}

async fn cancel_codes(conn: &mut AnyConnection, uid: i64, app: &str) -> Result<(), ApiError> {
    sqlx::query(
        "DELETE FROM auth_pending WHERE kind IN ('code','device','e2ee_access_review') AND uid=$1 AND app_id=$2",
    )
    .bind(uid)
    .bind(app)
    .execute(conn)
    .await?;
    Ok(())
}

async fn end(
    state: &AppState,
    session: &Session,
    id: i64,
    remove: bool,
    hooks: bool,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    let app = owner(&mut tx, state, session, id).await?;
    let uid = session.user.uid;
    let now = state.clock.unix();
    let result=sqlx::query("UPDATE grants SET updated_at=$1, revoked_at=CASE WHEN $2=1 THEN $1 ELSE NULL END,
        ended_reason=CASE WHEN $2=1 THEN 'removed' ELSE NULL END WHERE id=$3 AND uid=$4 AND revoked_at IS NULL")
        .bind(now).bind(i64::from(remove)).bind(id).bind(uid).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Err(not_found());
    }
    for statement in [
        "UPDATE grant_tokens SET revoked_at=$1,successor=NULL WHERE grant_id=$2 AND revoked_at IS NULL",
        "UPDATE grant_sessions SET ended_at=$1 WHERE grant_id=$2 AND ended_at IS NULL",
    ] {
        sqlx::query(statement)
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM proxy_sessions WHERE grant_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    cancel_codes(&mut tx, uid, &app).await?;
    super::oauth::backchannel::end(&mut tx, id, None, remove, now).await?;
    if remove {
        crate::e2ee::application::disable(&mut tx, None, Some(id), now).await?;
    }
    if remove && hooks {
        super::webhooks::application::remove(&mut tx, id, &session.user.username, &app).await?;
    }
    tx.commit().await?;
    sessions::revoked(state, &session.user.username);
    changed(state, &session.user.username);
    Ok(ok())
}

/// Sign out of an application everywhere
///
/// Ends the application's sign-ins and all refresh credentials while retaining
/// the approved permissions. Your RChat sessions stay signed in.
#[utoipa::path(post,path="/api/v1/me/grants/{id}/sign_out",tag="Account",params(("id"=i64,Path,description="Grant number")),responses(
    (status=200,body=OkResp,description="Application signed out"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required"),
    (status=404,body=ApiErrorBody,description="No such grant of this account")
),security(("bearer"=[])))]
pub(crate) async fn sign_out_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    end(&state, &session, id, false, false).await
}

#[derive(Deserialize)]
pub(crate) struct RemoveOptions {
    webhooks: Option<bool>,
}

/// Remove a connected application
///
/// Ends every sign-in and removes the approved permissions. Messages the
/// application sent remain in their conversations.
#[utoipa::path(delete,path="/api/v1/me/grants/{id}",tag="Account",params(("id"=i64,Path,description="Grant number"),("webhooks"=Option<bool>,Query,description="Also delete webhooks it added. Defaults to true.")),responses(
    (status=200,body=OkResp,description="Application removed"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required"),
    (status=404,body=ApiErrorBody,description="No such grant of this account")
),security(("bearer"=[])))]
pub(crate) async fn remove_connection(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    axum::extract::Query(options): axum::extract::Query<RemoveOptions>,
) -> Result<Json<OkResp>, ApiError> {
    end(&state, &session, id, true, options.webhooks.unwrap_or(true)).await
}
