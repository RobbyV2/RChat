use super::*;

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
            .fetch_all(conn)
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
        vote: Option<(i64, bool)>,
        effects: &mut Effects,
    ) -> Result<Status, ApiError> {
        use sqlx::Connection;
        let Self { command, proposal } = self;
        let id: String = row.try_get("id")?;
        let active_since: i64 = row.try_get("owners_active_since")?;
        let people = members::roster(conn, &id).await?;
        let app = Application::new(&people);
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
            && let Some((actor, yes)) = vote
        {
            p = app
                .vote(&p, actor, yes, now, active_since)
                .map_err(refusal)?;
            put_vote(conn, p.id, actor, yes, now).await?;
            audit(conn, &id, actor, "vote", json!({"id":p.id,"yes":yes}), now).await?;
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
    enabled(&state).await?;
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
            Some((uid, vote.yes)),
            &mut effects,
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
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let app_row = member(&mut conn, &id, session.user.uid).await?;
    let active_since: i64 = app_row.try_get("owners_active_since")?;
    let people = members::roster(&mut conn, &id).await?;
    let app = Application::new(&people);
    let rows=sqlx::query("SELECT id,change,payload,proposer,status,created_at,closed_at FROM application_proposals WHERE app_id=$1
        ORDER BY CASE WHEN status='open' THEN 0 ELSE 1 END,id DESC LIMIT 50")
        .bind(&id).fetch_all(&mut *conn).await?;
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
        let (yes, no) = votes(&mut conn, key).await?;
        let time_locked =
            status == "open" && can_time_lock(&app, change, &no, active_since, created_at);
        let detail = match command {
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
