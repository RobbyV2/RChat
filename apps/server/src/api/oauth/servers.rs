//! The account's own server memberships, restricted to the approved selection.
//! A join runs through the ordinary access and onboarding gates. Its additional
//! allowance and the new selection are committed with the membership.
use super::{client, principal::Principal};
use crate::{
    api::{
        ApiError, ApiErrorBody, Authed,
        access::{self, Proof, resolve_server},
        servers::{self, JoinReq},
    },
    db::User,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sqlx::{AnyConnection, Row};
use std::{collections::BTreeSet, sync::Arc};
use utoipa::ToSchema;

#[cfg(test)]
mod tests;

type Private<T> = ([(header::HeaderName, &'static str); 1], Json<T>);
fn private<T>(body: T) -> Private<T> {
    ([(header::CACHE_CONTROL, "no-store")], Json(body))
}

/// One approved server and the account's effective member rights.
#[derive(Serialize, ToSchema)]
pub struct ApprovedServer {
    /// Server key used for API requests.
    key: String,
    /// The server's display name.
    name: String,
    /// Address of the uploaded icon, when present.
    icon_url: Option<String>,
    /// The account created this server.
    owner: bool,
    /// Permissions as an ordinary member after moderation restrictions.
    permissions: i64,
}

/// The account's own membership of a server.
#[derive(Serialize, ToSchema)]
pub struct ApprovedMember {
    /// Unix seconds of joining.
    joined: i64,
    /// Assigned role names in descending order.
    roles: Vec<String>,
    /// The account is an administrator of this server.
    is_admin: bool,
}

fn application(user: &User) -> Result<(), ApiError> {
    if user
        .principal
        .grant()
        .is_some_and(|g| g.application.is_some())
    {
        Ok(())
    } else {
        Err(ApiError::insufficient_scope("servers"))
    }
}

/// List approved servers
///
/// Returns only servers selected by the person where they are still a member.
/// Requires the servers permission.
#[utoipa::path(get,path="/api/v1/oauth/servers",tag="Applications",responses(
    (status=200,body=Vec<ApprovedServer>,description="Approved server memberships"),
    (status=401,body=ApiErrorBody,description="Unknown access token"),
    (status=403,body=ApiErrorBody,description="The servers permission is required"),
    (status=404,body=ApiErrorBody,description="Sign-in is turned off"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn approved_servers(
    State(state): State<AppState>,
    Authed(user): Authed,
    headers: HeaderMap,
) -> Result<Private<Vec<ApprovedServer>>, ApiError> {
    application(&user)?;
    let issuer = client::issuer(&state, &headers).await?;
    let user = user.plain();
    let mut servers = Vec::new();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT server FROM members WHERE username=$1 ORDER BY joined_at,server",
    )
    .bind(&user.username)
    .fetch_all(&state.db)
    .await?;
    for key in rows.into_iter().filter(|key| user.principal.picks(key)) {
        let Some(access) = crate::api::allowed(
            resolve_server(&state.db, &key, Some(&user), &Proof::none()).await,
        )?
        else {
            continue;
        };
        if !access.is_member() {
            continue;
        }
        let lite = access.lite();
        servers.push(ApprovedServer {
            key,
            name: lite.display_name.clone(),
            icon_url: lite
                .icon_image
                .as_ref()
                .map(|id| format!("{issuer}/api/v1/avatars/{id}/128")),
            owner: lite.creator.as_ref() == Some(&user.username),
            permissions: access.perms(&state.db).await?,
        });
    }
    Ok(private(servers))
}

/// Read your own membership in an approved server
///
/// Requires servers and servers.members.read. Unknown, unapproved and
/// departed memberships all return the same answer.
#[utoipa::path(get,path="/api/v1/oauth/servers/{key}/member",tag="Applications",params(("key"=String,Path,description="Approved server key")),responses(
    (status=200,body=ApprovedMember,description="Your membership"),
    (status=401,body=ApiErrorBody,description="Unknown access token"),
    (status=403,body=ApiErrorBody,description="The membership permission is required"),
    (status=404,body=ApiErrorBody,description="No such membership"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn approved_member(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(key): Path<String>,
) -> Result<Private<ApprovedMember>, ApiError> {
    application(&user)?;
    let key = key.to_lowercase();
    if !user.principal.picks(&key) {
        return Err(access::not_found());
    }
    let rows = sqlx::query(
        "SELECT m.joined_at,m.is_admin,r.name FROM members m JOIN servers s ON m.server=s.name
        LEFT JOIN user_roles ur ON ur.server=m.server AND ur.username=m.username
        LEFT JOIN roles r ON r.id=ur.role_id AND r.server=m.server
        WHERE m.server=$1 AND m.username=$2 AND COALESCE(s.password_hash,'')<>'!purging'
        ORDER BY r.position DESC,r.id",
    )
    .bind(&key)
    .bind(&user.username)
    .fetch_all(&state.db)
    .await?;
    let member = rows.first().ok_or_else(access::not_found)?;
    let mut roles = Vec::new();
    for row in &rows {
        if let Some(name) = row.try_get::<Option<String>, _>("name")? {
            roles.push(name);
        }
    }
    Ok(private(ApprovedMember {
        joined: member.try_get("joined_at")?,
        is_admin: member.try_get::<i64, _>("is_admin")? != 0,
        roles,
    }))
}

pub(crate) async fn join(
    state: State<AppState>,
    user: Authed,
    name: Path<String>,
    body: Option<Json<JoinReq>>,
) -> Result<Response, ApiError> {
    let details = user.0.principal.has_scope("servers.read");
    let joined = servers::join_server(state, user, name, body).await?;
    Ok(if details {
        joined.into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    })
}

fn selected(names: Option<String>) -> Result<BTreeSet<String>, ApiError> {
    names
        .map(|v| serde_json::from_str(&v).map_err(ApiError::internal))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// The join permission is its own selection. Widen the local request's
/// ordinary gate by this key only and never carry site powers into a join.
pub(crate) async fn for_membership(
    state: &AppState,
    user: User,
    name: &str,
) -> Result<User, ApiError> {
    let Some(grant) = user.principal.grant().filter(|g| g.application.is_some()) else {
        return Ok(user);
    };
    let key = name.to_lowercase();
    let list: Option<String> =
        sqlx::query_scalar("SELECT joins FROM grants WHERE id=$1 AND revoked_at IS NULL")
            .bind(grant.id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(access::not_found)?;
    let joins = selected(list)?;
    if !grant.scopes.contains("servers.join") || (!joins.is_empty() && !joins.contains(&key)) {
        return Err(access::not_found());
    }
    let mut member = user.plain();
    if let Principal::Grant(grant) = &mut member.principal {
        Arc::make_mut(grant).servers = Some(BTreeSet::from([key]));
    }
    Ok(member)
}

pub(crate) async fn joined(
    conn: &mut AnyConnection,
    user: &User,
    server: &str,
    now: i64,
) -> Result<(), ApiError> {
    let Some(grant) = user.principal.grant().filter(|g| g.application.is_some()) else {
        return Ok(());
    };
    let (servers,joins,scope):(Option<String>,Option<String>,String)=sqlx::query_as(
        "UPDATE grants SET updated_at=$1 WHERE id=$2 AND uid=$3 AND revoked_at IS NULL RETURNING servers,joins,scopes")
        .bind(now).bind(grant.id).bind(user.uid).fetch_optional(&mut *conn).await?.ok_or_else(access::not_found)?;
    let joins = selected(joins)?;
    if !scope.split_ascii_whitespace().any(|s| s == "servers.join")
        || (!joins.is_empty() && !joins.contains(server))
    {
        return Err(access::not_found());
    }
    let day = now.div_euclid(86400);
    let used=sqlx::query("INSERT INTO application_joins(grant_id,day,count) VALUES($1,$2,1)
           ON CONFLICT(grant_id) DO UPDATE SET day=excluded.day,count=CASE WHEN application_joins.day=excluded.day THEN application_joins.count+1 ELSE 1 END
           WHERE application_joins.day<>excluded.day OR application_joins.count<10")
        .bind(grant.id).bind(day).execute(&mut *conn).await?.rows_affected();
    if used == 0 {
        return Err(ApiError::rate(
            "This application joined enough servers for you today",
            Some((86400 - now.rem_euclid(86400)) as u64),
        ));
    }
    let mut picks = selected(servers)?;
    if picks.insert(server.to_string()) {
        sqlx::query("UPDATE grants SET servers=$1 WHERE id=$2")
            .bind(serde_json::to_string(&picks).map_err(ApiError::internal)?)
            .bind(grant.id)
            .execute(conn)
            .await?;
    }
    Ok(())
}
