use super::*;

pub(super) enum Ballot<'a> {
    Owner(i64, bool),
    Seat(&'a str, i64, bool),
}

pub(super) struct Pending {
    command: Command,
    proposal: Proposal,
}

async fn votes(
    conn: &mut AnyConnection,
    key: i64,
) -> Result<(BTreeSet<i64>, BTreeSet<i64>), ApiError> {
    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT uid,yes FROM application_votes WHERE proposal_id=$1")
            .bind(key)
            .fetch_all(&mut *conn)
            .await?;
    let mut yes = BTreeSet::new();
    let mut no = BTreeSet::new();
    for (uid, value) in rows {
        if value != 0 {
            yes.insert(uid);
        } else {
            no.insert(uid);
        }
    }
    // Keep the caster for audit and eligibility, but only the single seat
    // appears in the tally. Becoming an owner must not yield a second vote.
    let seat:Option<i64>=sqlx::query_scalar("SELECT v.yes FROM application_seat_votes v JOIN application_proposals p ON p.id=v.proposal_id
        WHERE v.proposal_id=$1 AND (p.status<>'open' OR NOT EXISTS(
            SELECT 1 FROM application_members m WHERE m.app_id=p.app_id AND m.uid=v.by_uid AND m.role='owner' AND m.state<>'invited'))")
        .bind(key).fetch_optional(conn).await?;
    if let Some(value) = seat {
        if value == 1 {
            yes.insert(0);
        } else {
            no.insert(0);
        }
    }
    Ok((yes, no))
}

fn can_time_lock(
    app: &Application<'_>,
    change: Change,
    no: &BTreeSet<i64>,
    active_since: i64,
    created_at: i64,
) -> bool {
    owners::TIME_LOCKABLE.contains(&change)
        && no.is_empty()
        && active_since <= created_at
        && app.counted().iter().all(|m| m.state == MemberState::Active)
}

impl Pending {
    pub(super) async fn load(
        conn: &mut AnyConnection,
        id: &str,
        key: i64,
    ) -> Result<Option<Self>, ApiError> {
        let Some(row)=sqlx::query("SELECT payload,proposer,created_at FROM application_proposals WHERE app_id=$1 AND id=$2 AND status='open'")
            .bind(id).bind(key).fetch_optional(&mut *conn).await? else {return Ok(None);};
        let command: Command = serde_json::from_str(&row.try_get::<String, _>("payload")?)
            .map_err(ApiError::internal)?;
        let (yes, no) = votes(conn, key).await?;
        // An owner removal stays an owner removal even if the original member
        // has since left. It must never turn into a one-owner staff removal.
        let change = match &command {
            Command::Remove { .. } => Change::OwnerRemove,
            _ => command.classify(row.try_get("proposer")?, &[])?,
        };
        let proposal = Proposal {
            id: key,
            change,
            target: command.target(),
            proposer: row.try_get("proposer")?,
            yes,
            no,
            created_at: row.try_get("created_at")?,
            status: Status::Open,
        };
        Ok(Some(Self { command, proposal }))
    }

    pub(super) async fn settle(
        self,
        conn: &mut AnyConnection,
        row: &AnyRow,
        now: i64,
        vote: Option<Ballot<'_>>,
        effects: &mut Effects,
        settings: &Settings,
    ) -> Result<Status, ApiError> {
        use sqlx::Connection;
        let Self { command, proposal } = self;
        let id: String = row.try_get("id")?;
        let active_since: i64 = row.try_get("owners_active_since")?;
        let people = members::roster(conn, &id).await?;
        let managers = servers::managers(conn, &people, settings).await?;
        let app = Application::with_managers(&people, &managers);
        // The sweep can be delayed past both deadlines. An owner lapsing
        // after 30 days cannot turn a proposal that expired at 14 days into
        // a majority. Only an uninterrupted time lock can apply on expiry.
        let mut p = if now.saturating_sub(proposal.created_at) >= owners::PROPOSAL_SECS
            && !can_time_lock(
                &app,
                proposal.change,
                &proposal.no,
                active_since,
                proposal.created_at,
            ) {
            Proposal {
                status: Status::Expired,
                ..proposal
            }
        } else {
            app.settle(proposal, now, active_since)
        };
        if p.status == Status::Open
            && let Some(ballot) = vote
        {
            match ballot {
                Ballot::Owner(actor, yes) => {
                    p = app
                        .vote(&p, actor, yes, now, active_since)
                        .map_err(refusal)?;
                    put_vote(conn, p.id, actor, yes, now).await?;
                    audit(conn, &id, actor, "vote", json!({"id":p.id,"yes":yes}), now).await?;
                }
                Ballot::Seat(server, actor, yes) => {
                    p = app
                        .seat_vote(
                            &p,
                            &format!("server:{server}"),
                            actor,
                            yes,
                            now,
                            active_since,
                        )
                        .map_err(refusal)?;
                    sqlx::query("INSERT INTO application_seat_votes(proposal_id,by_uid,yes,at) VALUES($1,$2,$3,$4)
                        ON CONFLICT(proposal_id) DO UPDATE SET by_uid=excluded.by_uid,yes=excluded.yes,at=excluded.at")
                        .bind(p.id).bind(actor).bind(i64::from(yes)).bind(now).execute(&mut *conn).await?;
                    audit(
                        conn,
                        &id,
                        actor,
                        "seat.vote",
                        json!({"id":p.id,"yes":yes,"server":server}),
                        now,
                    )
                    .await?;
                }
            }
        }
        if p.status == Status::Open {
            return Ok(p.status);
        }
        if p.status == Status::Applied {
            // Another application may have taken the name, or the proposed
            // recipient may have left. Undo any partial writes and close stale.
            let mut savepoint = conn.begin().await?;
            let apply = Decision {
                id: &id,
                row,
                actor: p.proposer,
                now,
            };
            match apply
                .apply(&mut savepoint, &command, p.change, effects)
                .await
            {
                Ok(()) => savepoint.commit().await?,
                Err(e) if e.status().is_client_error() => {
                    savepoint.rollback().await?;
                    *effects = Effects::default();
                    p.status = Status::Stale;
                }
                Err(e) => return Err(e),
            }
        }
        sqlx::query("UPDATE application_proposals SET status=$1,closed_at=$2 WHERE id=$3")
            .bind(status_key(p.status))
            .bind(now)
            .bind(p.id)
            .execute(&mut *conn)
            .await?;
        audit(
            conn,
            &id,
            p.proposer,
            "proposal.closed",
            json!({"id":p.id,"status":status_key(p.status)}),
            now,
        )
        .await?;
        Ok(p.status)
    }
}

/// An owner vote on an open proposal.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VoteApplication {
    /// Vote in favor when true or against when false.
    yes: bool,
}

/// Vote on a proposed application change
///
/// The proposer starts with a yes vote. Only a counted owner can vote. An owner
/// being removed cannot vote on that proposal.
#[utoipa::path(post,path="/api/v1/applications/{id}/proposals/{key}/vote",tag="Applications",request_body=VoteApplication,params(("id"=String,Path,description="Client identifier"),("key"=i64,Path,description="Proposal id")),responses(
    (status=200,body=ApplicationOutcome,description="Latest proposal status"),
    (status=403,body=ApiErrorBody,description="Only owners may vote"),
    (status=404,body=ApiErrorBody,description="No such open proposal for this account")
),security(("bearer"=[])))]
pub(crate) async fn vote_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, key)): Path<(String, i64)>,
    Json(vote): Json<VoteApplication>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    let settings = enabled(&state).await?;
    let mut tx = transaction(&state, &session).await?;
    let uid = session.user.uid;
    let row = acquire(&mut tx, &id, uid).await?;
    owner(&row)?;
    let pending = Pending::load(&mut tx, &id, key)
        .await?
        .ok_or_else(not_found)?;
    let mut effects = Effects::default();
    let status = pending
        .settle(
            &mut tx,
            &row,
            state.clock.unix(),
            Some(Ballot::Owner(uid, vote.yes)),
            &mut effects,
            &settings,
        )
        .await?;
    effects.finish(tx, &state, &id).await?;
    Ok(private(ApplicationOutcome::new(status, Some(key))))
}

/// The proposed change, current voting threshold and decision.
#[derive(Serialize, ToSchema)]
pub struct ApplicationProposal {
    /// Proposal id to send when voting.
    id: i64,
    /// Account id of the owner who proposed the change.
    proposer: i64,
    /// Current decision, such as `open`, `applied`, `rejected` or `expired`.
    status: String,
    /// Setting or membership change being proposed.
    change: String,
    /// The proposed setting or membership change to review before voting.
    detail: Value,
    /// Ids of the owners who voted to apply the change.
    yes: Vec<i64>,
    /// Ids of the owners who voted against the change.
    no: Vec<i64>,
    /// Account ids eligible to count toward this decision.
    voters: Vec<i64>,
    /// Minimum number of yes votes to apply the proposal.
    need: usize,
    /// Unix seconds when the proposer cast the first yes vote.
    created_at: i64,
    /// Unix seconds when an unanswered proposal expires or a time lock ends.
    closes_at: i64,
    /// Whether this appearance change can proceed without further votes at the deadline.
    time_locked: bool,
    /// Unix seconds of the final decision, absent while open.
    closed_at: Option<i64>,
}

/// List open proposals and recent votes on an application
///
/// Members see open proposals first, then the most recent decisions, up to 50 in total.
#[utoipa::path(get,path="/api/v1/applications/{id}/proposals",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ApplicationProposal>,description="Open proposals followed by recent decisions"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn application_proposals(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<ApplicationProposal>>, ApiError> {
    let settings = enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let app_row = member(&mut conn, &id, session.user.uid).await?;
    list(&mut conn, &app_row, &settings, false).await
}

async fn list(
    conn: &mut AnyConnection,
    app_row: &AnyRow,
    settings: &Settings,
    open_only: bool,
) -> Result<Private<Vec<ApplicationProposal>>, ApiError> {
    let id: String = app_row.try_get("id")?;
    let active_since: i64 = app_row.try_get("owners_active_since")?;
    let people = members::roster(conn, &id).await?;
    let managers = servers::managers(conn, &people, settings).await?;
    let app = Application::with_managers(&people, &managers);
    let rows=sqlx::query("SELECT id,change,payload,proposer,status,created_at,closed_at FROM application_proposals WHERE app_id=$1 AND ($2=0 OR status='open')
        ORDER BY CASE WHEN status='open' THEN 0 ELSE 1 END,id DESC LIMIT 50")
        .bind(&id).bind(i64::from(open_only)).fetch_all(&mut *conn).await?;
    let mut out = Vec::new();
    for r in rows {
        let key = r.try_get("id")?;
        let created_at: i64 = r.try_get("created_at")?;
        let status: String = r.try_get("status")?;
        let command: Command = serde_json::from_str(&r.try_get::<String, _>("payload")?)
            .map_err(ApiError::internal)?;
        let change = match &command {
            Command::Remove { .. } => Change::OwnerRemove,
            _ => command.classify(r.try_get("proposer")?, &[])?,
        };
        let threshold = app.threshold(change, command.target());
        let (yes, no) = votes(conn, key).await?;
        let time_locked =
            status == "open" && can_time_lock(&app, change, &no, active_since, created_at);
        let detail = match command {
            Command::Seat { server } if status == "open" => {
                let managers =
                    crate::api::access::server_managers_in(conn, &server, settings).await?;
                let overlap = Application::with_managers(&people, &managers).seat_overlap();
                json!({"action":"seat","server":server,"overlap":overlap})
            }
            Command::Icon { .. } if status != "open" => json!({"action":"icon"}),
            _ => serde_json::to_value(command).map_err(ApiError::internal)?,
        };
        out.push(ApplicationProposal {
            id: key,
            proposer: r.try_get("proposer")?,
            status,
            change: r.try_get("change")?,
            detail,
            yes: yes.into_iter().collect(),
            no: no.into_iter().collect(),
            voters: threshold.voters,
            need: threshold.need,
            created_at,
            closes_at: created_at + owners::PROPOSAL_SECS,
            time_locked,
            closed_at: r.try_get("closed_at")?,
        });
    }
    Ok(private(out))
}

async fn seat_row(conn: &mut AnyConnection, id: &str, server: &str) -> Result<AnyRow, ApiError> {
    sqlx::query("SELECT a.*,COALESCE((SELECT value FROM settings WHERE key='application_admin_scope'),'0') AS admin_scope,
            CAST(CASE WHEN (SELECT value FROM settings WHERE key='application_encrypted_access')='1'
              AND (SELECT value FROM settings WHERE key='e2ee')='1' THEN 1 ELSE 0 END AS BIGINT) AS encrypted_scope
        FROM applications a JOIN application_seats s ON s.app_id=a.id
        WHERE a.id=$1 AND s.server=$2 AND s.accepted_at IS NOT NULL AND a.deleted_at IS NULL")
        .bind(id).bind(server).fetch_optional(conn).await?.ok_or_else(not_found)
}

/// Review proposals awaiting this server's vote
///
/// Only a manager of the server with an active seat may review open proposals.
#[utoipa::path(get,path="/api/v1/servers/{name}/app_seats/{app}/proposals",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ApplicationProposal>,description="Open proposals for the server's seat"),
    (status=404,body=ApiErrorBody,description="Server or seat unavailable")
),security(("bearer"=[])))]
pub(crate) async fn seat_proposals(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, id)): Path<(String, String)>,
) -> Result<Private<Vec<ApplicationProposal>>, ApiError> {
    let (server, settings) = servers::manager(&state, &session, &name).await?;
    let mut conn = state.db.acquire().await?;
    let row = seat_row(&mut conn, &id, &server).await?;
    list(&mut conn, &row, &settings, true).await
}

/// Vote on behalf of a server
///
/// A server has a single vote. Its managers who own this application vote as themselves.
#[utoipa::path(post,path="/api/v1/servers/{name}/app_seats/{app}/proposals/{key}/vote",tag="Applications",params(("name"=String,Path,description="Server name"),("app"=String,Path,description="Client identifier"),("key"=i64,Path,description="Proposal id")),request_body=VoteApplication,responses(
    (status=200,body=ApplicationOutcome,description="Latest proposal status"),
    (status=404,body=ApiErrorBody,description="Server, seat or proposal unavailable"),
    (status=409,body=ApiErrorBody,description="Already voting as an owner")
),security(("bearer"=[])))]
pub(crate) async fn vote_seat(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, id, key)): Path<(String, String, i64)>,
    Json(vote): Json<VoteApplication>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    let (server, settings) = servers::manager(&state, &session, &name).await?;
    let uid = session.user.uid;
    let mut tx = transaction(&state, &session).await?;
    servers::recheck(&mut tx, &server, uid, &settings).await?;
    lock(&mut tx, &id).await?;
    let row = seat_row(&mut tx, &id, &server).await?;
    let pending = Pending::load(&mut tx, &id, key)
        .await?
        .ok_or_else(not_found)?;
    let mut effects = Effects::default();
    let status = pending
        .settle(
            &mut tx,
            &row,
            state.clock.unix(),
            Some(Ballot::Seat(&server, uid, vote.yes)),
            &mut effects,
            &settings,
        )
        .await?;
    effects.finish(tx, &state, &id).await?;
    Ok(private(ApplicationOutcome::new(status, Some(key))))
}
