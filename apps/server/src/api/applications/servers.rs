//! Owners request a relationship and a server manager decides independently.
//! Both directions use the canonical server key, with foreign keys tracking
//! renames and removal. A pending seat never contributes to a vote.
use super::*;
use crate::api::{
    access::{self, Proof, perms::Perm},
    audit as log,
};
use proposals::{ApplicationOutcome, Command, Effects};
use rchat_identity::owners::{ApplicationMember, Change};

#[cfg(test)]
mod tests;

/// The server whose managers should receive the request.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicationServer {
    /// Server name, as returned by the joined servers list.
    server: String,
}

/// An application and its current relationship to a server.
#[derive(Serialize, ToSchema)]
pub struct ServerApplication {
    /// Client identifier.
    id: String,
    /// Registered application name.
    name: String,
    /// Server key.
    server: String,
    /// Either seat or endorsement.
    kind: String,
    /// Pending, active or lapsed. Lapsed endorsements need fresh confirmation.
    status: String,
    /// Unix seconds when the application requested this relationship.
    requested_at: i64,
    /// Whether the current manager can cast the server's vote.
    can_vote: bool,
}

pub(super) async fn managers(
    conn: &mut AnyConnection,
    members: &[ApplicationMember],
    settings: &Settings,
) -> Result<Vec<i64>, ApiError> {
    if let Some(server) = members
        .iter()
        .find_map(|m| m.seat.as_deref()?.strip_prefix("server:"))
    {
        return Ok(access::server_managers_in(conn, server, settings).await?);
    }
    Ok(Vec::new())
}

async fn resolve(
    state: &AppState,
    user: &User,
    server: &str,
    manage: bool,
) -> Result<String, ApiError> {
    let plain = user.plain();
    let opened = access::resolve_server(
        &state.db,
        &server.trim().to_lowercase(),
        Some(&plain),
        &Proof::none(),
    )
    .await?;
    opened.member()?;
    if manage && opened.perms(&state.db).await? & Perm::DeleteServer as i64 == 0 {
        return Err(not_found());
    }
    Ok(opened.name().to_owned())
}

pub(super) async fn manager(
    state: &AppState,
    session: &Session,
    server: &str,
) -> Result<(String, Settings), ApiError> {
    let settings = enabled(state).await?;
    Ok((resolve(state, &session.user, server, true).await?, settings))
}

pub(super) async fn recheck(
    conn: &mut AnyConnection,
    server: &str,
    uid: i64,
    settings: &Settings,
) -> Result<(), ApiError> {
    db::lock_server(conn, server).await?;
    if !access::server_managers_in(conn, server, settings)
        .await?
        .contains(&uid)
    {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn ask(
    conn: &mut AnyConnection,
    id: &str,
    server: &str,
    actor: i64,
    change: Change,
    now: i64,
) -> Result<(), ApiError> {
    // Follow a proposal only while the original requester belongs to the
    // server. Never create a request for a name freed during a vote.
    let member:i64=sqlx::query_scalar("SELECT COUNT(*) FROM members m JOIN users u ON u.username=m.username WHERE m.server=$1 AND u.uid=$2")
        .bind(server).bind(actor).fetch_one(&mut *conn).await?;
    if member == 0 {
        return Err(not_found());
    }
    let sql = if change == Change::ServerSeatAdd {
        "INSERT INTO application_seats(app_id,server,requested_by,requested_at) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING"
    } else {
        "INSERT INTO application_endorsements(app_id,server,requested_by,requested_at) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING"
    };
    if sqlx::query(sql)
        .bind(id)
        .bind(server)
        .bind(actor)
        .bind(now)
        .execute(conn)
        .await?
        .rows_affected()
        != 1
    {
        return Err(conflict(
            "This application already has that relationship or a pending request",
        ));
    }
    Ok(())
}

async fn record(
    conn: &mut AnyConnection,
    id: &str,
    server: &str,
    username: &str,
    action: log::Action,
) -> Result<(), ApiError> {
    let actor = log::Actor::recorded(username, false);
    let entry =
        log::Entry::new(server, &actor, action).details(log::Details::new().set("application", id));
    log::record(conn, entry).await?;
    Ok(())
}

pub(super) async fn withdraw(
    conn: &mut AnyConnection,
    id: &str,
    server: &str,
    actor: i64,
) -> Result<(), ApiError> {
    let name: String = sqlx::query_scalar("SELECT username FROM users WHERE uid=$1")
        .bind(actor)
        .fetch_one(&mut *conn)
        .await?;
    if sqlx::query("DELETE FROM application_endorsements WHERE app_id=$1 AND server=$2")
        .bind(id)
        .bind(server)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        != 1
    {
        return Err(not_found());
    }
    record(
        conn,
        id,
        server,
        &name,
        log::Action::AppEndorsementWithdrawn,
    )
    .await
}

/// Ask a server to share ownership
///
/// Other owners must agree before a manager can accept the seat.
#[utoipa::path(post,path="/api/v1/applications/{id}/seat",tag="Applications",params(("id"=String,Path,description="Client identifier")),request_body=ApplicationServer,responses(
    (status=200,body=ApplicationOutcome,description="Request sent or proposed"),
    (status=403,body=ApiErrorBody,description="Only owners may ask"),
    (status=404,body=ApiErrorBody,description="Application or server unavailable"),
    (status=409,body=ApiErrorBody,description="The application already has a seat")
),security(("bearer"=[])))]
pub(crate) async fn request_seat(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(body): Json<ApplicationServer>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    let server = resolve(&state, &session.user, &body.server, false).await?;
    proposals::submit(&state, &session, &id, Command::Seat { server }).await
}

/// Ask a server to endorse an application
///
/// A manager must confirm the current identity and sign-in destinations.
#[utoipa::path(post,path="/api/v1/applications/{id}/endorsement",tag="Applications",params(("id"=String,Path,description="Client identifier")),request_body=ApplicationServer,responses(
    (status=200,body=ApplicationOutcome,description="Request sent or proposed"),
    (status=403,body=ApiErrorBody,description="Only owners may ask"),
    (status=404,body=ApiErrorBody,description="Application or server unavailable"),
    (status=409,body=ApiErrorBody,description="An endorsement or request already exists")
),security(("bearer"=[])))]
pub(crate) async fn request_endorsement(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(body): Json<ApplicationServer>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    let server = resolve(&state, &session.user, &body.server, false).await?;
    proposals::submit(&state, &session, &id, Command::Endorse { server }).await
}

/// Withdraw a request or an existing endorsement
///
/// Any application owner can remove an endorsement immediately.
#[utoipa::path(delete,path="/api/v1/applications/{id}/endorsement/{server}",tag="Applications",params(("id"=String,Path,description="Client identifier"),("server"=String,Path,description="Server name")),responses(
    (status=200,body=ApplicationOutcome,description="Endorsement withdrawn"),
    (status=403,body=ApiErrorBody,description="Only owners may withdraw this endorsement"),
    (status=404,body=ApiErrorBody,description="Application or endorsement unavailable")
),security(("bearer"=[])))]
pub(crate) async fn withdraw_endorsement(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, server)): Path<(String, String)>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    proposals::submit(&state, &session, &id, Command::WithdrawEndorse { server }).await
}

async fn relationships(
    conn: &mut AnyConnection,
    id: Option<&str>,
    server: Option<&str>,
    uid: i64,
) -> Result<Vec<ServerApplication>, ApiError> {
    let sql="SELECT a.id,a.name,links.server,links.relationship,links.requested_at,links.accepted_at,
                CAST(CASE WHEN links.relationship='endorsement' AND (links.seen_identity<>a.identity_rev OR links.seen_redirects<>a.redirects_rev) THEN 1 ELSE 0 END AS BIGINT),
                CAST(CASE WHEN EXISTS(SELECT 1 FROM application_members m WHERE m.uid=$3 AND m.app_id=a.id AND m.role='owner' AND m.state<>'invited') THEN 1 ELSE 0 END AS BIGINT)
            FROM applications a JOIN (
                SELECT app_id,server,'seat' AS relationship,requested_at,accepted_at,NULL AS seen_identity,NULL AS seen_redirects FROM application_seats
                UNION ALL SELECT app_id,server,'endorsement',requested_at,accepted_at,seen_identity,seen_redirects FROM application_endorsements
            ) links ON a.id=links.app_id
            WHERE (a.id=$1 OR $1 IS NULL) AND (links.server=$2 OR $2 IS NULL) AND a.deleted_at IS NULL
            ORDER BY links.requested_at DESC,a.id,links.server,links.relationship";
    let rows = sqlx::query(sql)
        .bind(id)
        .bind(server)
        .bind(uid)
        .fetch_all(conn)
        .await?;
    rows.into_iter()
        .map(|r| {
            let kind: String = r.try_get(3)?;
            let accepted = r.try_get::<Option<i64>, _>(5)?.is_some();
            let status = if !accepted {
                "pending"
            } else if r.try_get::<i64, _>(6)? == 1 {
                "lapsed"
            } else {
                "active"
            };
            Ok(ServerApplication {
                id: r.try_get(0)?,
                name: r.try_get(1)?,
                server: r.try_get(2)?,
                can_vote: server.is_some()
                    && kind == "seat"
                    && accepted
                    && r.try_get::<i64, _>(7)? == 0,
                kind,
                status: status.into(),
                requested_at: r.try_get(4)?,
            })
        })
        .collect()
}

/// List a managed application's server relationships
///
/// Members can see requests, the current seat and any lapsed endorsements.
#[utoipa::path(get,path="/api/v1/applications/{id}/servers",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ServerApplication>,description="Server relationships"),
    (status=404,body=ApiErrorBody,description="Application unavailable")
),security(("bearer"=[])))]
pub(crate) async fn application_servers(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<ServerApplication>>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    member(&mut conn, &id, session.user.uid).await?;
    Ok(private(
        relationships(&mut conn, Some(&id), None, session.user.uid).await?,
    ))
}

/// List an application's requests to this server
///
/// Only members with Delete server can review or decide a request.
#[utoipa::path(get,path="/api/v1/servers/{name}/applications",tag="Applications",params(("name"=String,Path,description="Server name")),responses(
    (status=200,body=Vec<ServerApplication>,description="Applications and requests"),
    (status=404,body=ApiErrorBody,description="Server unavailable to this member")
),security(("bearer"=[])))]
pub(crate) async fn server_applications(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
) -> Result<Private<Vec<ServerApplication>>, ApiError> {
    let (server, _) = manager(&state, &session, &name).await?;
    let mut conn = state.db.acquire().await?;
    Ok(private(
        relationships(&mut conn, None, Some(&server), session.user.uid).await?,
    ))
}

async fn revise_seat(conn: &mut AnyConnection, id: &str, now: i64) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM application_seat_votes WHERE proposal_id IN (SELECT id FROM application_proposals WHERE app_id=$1 AND status='open')")
        .bind(id).execute(&mut *conn).await?;
    sqlx::query("UPDATE applications SET rev=rev+1,identity_rev=identity_rev+1,verified_at=NULL,owners_active_since=$1,updated_at=$1 WHERE id=$2")
        .bind(now).bind(id).execute(&mut *conn).await?;
    sqlx::query("UPDATE application_proposals SET status='stale',closed_at=$1 WHERE app_id=$2 AND field='owner' AND status='open'")
        .bind(now).bind(id).execute(conn).await?;
    Ok(())
}

pub(crate) async fn remove_server(
    conn: &mut AnyConnection,
    server: &str,
    now: i64,
) -> Result<(), ApiError> {
    let ids:Vec<String>=sqlx::query_scalar("SELECT app_id FROM application_seats WHERE server=$1 AND accepted_at IS NOT NULL ORDER BY app_id")
        .bind(server).fetch_all(&mut *conn).await?;
    for id in ids {
        revise_seat(conn, &id, now).await?;
    }
    for sql in [
        "DELETE FROM application_seats WHERE server=$1",
        "DELETE FROM application_endorsements WHERE server=$1",
    ] {
        sqlx::query(sql).bind(server).execute(&mut *conn).await?;
    }
    Ok(())
}

enum Decision {
    AcceptSeat,
    RemoveSeat,
    Endorse,
    Withdraw,
}
async fn decide(
    state: &AppState,
    session: &Session,
    name: &str,
    id: &str,
    decision: Decision,
) -> Result<Json<OkResp>, ApiError> {
    let (server, settings) = manager(state, session, name).await?;
    let mut tx = transaction(state, session).await?;
    let uid = session.user.uid;
    let now = state.clock.unix();
    recheck(&mut tx, &server, uid, &settings).await?;
    lock(&mut tx, id).await?;
    let (action, label) = match decision {
        Decision::AcceptSeat => {
            if sqlx::query("UPDATE application_seats SET accepted_at=$3 WHERE app_id=$1 AND server=$2 AND accepted_at IS NULL
                AND EXISTS(SELECT 1 FROM application_members WHERE app_id=$1 AND role='owner' AND seat='' AND state='active')
                AND NOT EXISTS(SELECT 1 FROM application_members WHERE app_id=$1 AND role='owner' AND state='lapsed')")
                .bind(id).bind(&server).bind(now).execute(&mut *tx).await?.rows_affected()!=1{return Err(not_found())}
            revise_seat(&mut tx, id, now).await?;
            (log::Action::AppSeatAdded, "seat.accepted")
        }
        Decision::RemoveSeat => {
            let accepted: Option<i64> = sqlx::query_scalar(
                "DELETE FROM application_seats WHERE app_id=$1 AND server=$2 RETURNING accepted_at",
            )
            .bind(id)
            .bind(&server)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(not_found)?;
            if accepted.is_some() {
                revise_seat(&mut tx, id, now).await?;
            }
            (log::Action::AppSeatRemoved, "seat.removed")
        }
        Decision::Endorse => {
            if sqlx::query("UPDATE application_endorsements SET accepted_at=$3,by_uid=$4,
                seen_identity=(SELECT identity_rev FROM applications WHERE id=$1),seen_redirects=(SELECT redirects_rev FROM applications WHERE id=$1)
                WHERE app_id=$1 AND server=$2").bind(id).bind(&server).bind(now).bind(uid).execute(&mut *tx).await?.rows_affected()!=1{return Err(not_found())}
            (log::Action::AppEndorsed, "endorsement.accepted")
        }
        Decision::Withdraw => {
            if sqlx::query("DELETE FROM application_endorsements WHERE app_id=$1 AND server=$2")
                .bind(id)
                .bind(&server)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                != 1
            {
                return Err(not_found());
            }
            (log::Action::AppEndorsementWithdrawn, "endorsement.withdraw")
        }
    };
    record(&mut tx, id, &server, &session.user.username, action).await?;
    audit(&mut tx, id, uid, label, json!({"server":server}), now).await?;
    Effects::default().finish(tx, state, id).await?;
    Ok(ok())
}

impl ApplicationCard {
    pub(crate) async fn with_servers(
        &mut self,
        state: &AppState,
        user: &User,
    ) -> Result<(), ApiError> {
        let rows = relationships(
            &mut *state.db.acquire().await?,
            Some(&self.id),
            None,
            user.uid,
        )
        .await?;
        let plain = user.plain();
        for row in rows.into_iter().filter(|row| row.status == "active") {
            match access::resolve_server(&state.db, &row.server, Some(&plain), &Proof::none()).await
            {
                Ok(opened) => {
                    let display = opened.lite().display_name.clone();
                    if row.kind == "seat" {
                        self.run_with = Some(display)
                    } else {
                        self.endorsed_by.push(display)
                    }
                }
                Err(e) if e.status().is_client_error() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Accept a requested ownership seat
///
/// The caller must hold Delete server through their own active membership.
#[utoipa::path(post,path="/api/v1/servers/{name}/app_seats/{app}",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Decision recorded"),
    (status=404,body=ApiErrorBody,description="Server or request unavailable"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn accept_seat(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, app)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    decide(&state, &session, &name, &app, Decision::AcceptSeat).await
}

/// Decline or remove an ownership seat
///
/// The caller must hold Delete server through their own active membership.
#[utoipa::path(delete,path="/api/v1/servers/{name}/app_seats/{app}",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Decision recorded"),
    (status=404,body=ApiErrorBody,description="Server or request unavailable"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn remove_seat(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, app)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    decide(&state, &session, &name, &app, Decision::RemoveSeat).await
}

/// Confirm an application endorsement
///
/// The caller must hold Delete server through their own active membership.
#[utoipa::path(post,path="/api/v1/servers/{name}/endorsements/{app}",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Decision recorded"),
    (status=404,body=ApiErrorBody,description="Server or request unavailable"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn accept_endorsement(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, app)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    decide(&state, &session, &name, &app, Decision::Endorse).await
}

/// Withdraw or decline an endorsement
///
/// The caller must hold Delete server through their own active membership.
#[utoipa::path(delete,path="/api/v1/servers/{name}/endorsements/{app}",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Decision recorded"),
    (status=404,body=ApiErrorBody,description="Server or request unavailable"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn withdraw_server_endorsement(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, app)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    decide(&state, &session, &name, &app, Decision::Withdraw).await
}
