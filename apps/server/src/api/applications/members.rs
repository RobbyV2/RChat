//! Account membership uses the stable uid, including between proposal and acceptance.
use crate::api::access::{Caller, Proof, resolve_user};
use rchat_identity::owners::{self, ApplicationMember, MemberState, Role};

use super::proposals::{ApplicationOutcome, Command, submit};
use super::*;

/// Owners manage the client, developers can edit the description and viewers can inspect settings.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApplicationRole {
    Owner,
    Developer,
    Viewer,
}

impl ApplicationRole {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Developer => "developer",
            Self::Viewer => "viewer",
        }
    }
}

pub(super) async fn roster(
    conn: &mut AnyConnection,
    id: &str,
) -> Result<Vec<ApplicationMember>, ApiError> {
    let rows = sqlx::query("SELECT uid,role,state,seat,inactive_since FROM application_members WHERE app_id=$1 ORDER BY uid")
        .bind(id).fetch_all(&mut *conn).await?;
    let mut members = rows
        .into_iter()
        .map(|row| {
            let role = match row.try_get::<String, _>("role")?.as_str() {
                "owner" => Role::Owner,
                "developer" => Role::Developer,
                "viewer" => Role::Viewer,
                _ => return Err(ApiError::internal("Invalid application role")),
            };
            let state = match row.try_get::<String, _>("state")?.as_str() {
                "active" => MemberState::Active,
                "inactive" => MemberState::Inactive,
                "lapsed" => MemberState::Lapsed,
                "invited" => MemberState::Invited,
                _ => return Err(ApiError::internal("Invalid application membership")),
            };
            let seat: String = row.try_get("seat")?;
            Ok(ApplicationMember {
                uid: row.try_get("uid")?,
                role,
                state,
                seat: (!seat.is_empty()).then_some(seat),
                inactive_since: row.try_get("inactive_since")?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let server: Option<String> = sqlx::query_scalar(
        "SELECT server FROM application_seats WHERE app_id=$1 AND accepted_at IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(server) = server {
        members.push(owners::server_seat(&server));
    }
    Ok(members)
}

pub(crate) async fn ownership_limit(
    conn: &mut AnyConnection,
    uid: i64,
    max: i64,
) -> Result<(), ApiError> {
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM application_members m JOIN applications a ON a.id=m.app_id
        WHERE m.uid=$1 AND m.role='owner' AND m.state IN ('active','inactive','lapsed') AND a.deleted_at IS NULL")
        .bind(uid).fetch_one(conn).await?;
    if count >= max {
        return Err(ApiError::limit(
            StatusCode::FORBIDDEN,
            "This account owns the maximum number of applications",
            &registry::APPLICATIONS_PER_ACCOUNT,
        ));
    }
    Ok(())
}

/// Called inside the account's suspension or restoration transaction. Keep the
/// original suspension date until restoration, including across a lapse.
pub(crate) async fn account_state(
    conn: &mut AnyConnection,
    username: &str,
    active: bool,
    now: i64,
) -> sqlx::Result<()> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT app_id FROM application_members m JOIN users u ON m.uid=u.uid
        WHERE u.username=$1 AND m.seat='' AND m.state<>'invited' ORDER BY m.app_id",
    )
    .bind(username)
    .fetch_all(&mut *conn)
    .await?;
    for id in ids {
        sqlx::query("UPDATE applications SET rev=rev WHERE id=$1")
            .bind(&id)
            .execute(&mut *conn)
            .await?;
        let role:Option<String>=sqlx::query_scalar("UPDATE application_members SET state=$3,inactive_since=$4
            WHERE app_id=$1 AND uid=(SELECT uid FROM users WHERE username=$2) AND seat='' AND state<>'invited' RETURNING role")
            .bind(&id).bind(username).bind(if active {"active"} else {"inactive"}).bind((!active).then_some(now))
            .fetch_optional(&mut *conn).await?;
        if role.as_deref() != Some("owner") {
            continue;
        }
        sqlx::query("UPDATE applications SET owners_active_since=$2, identity_rev=identity_rev+1, rev=rev+1,
            verified_at=NULL, updated_at=$2, orphaned_at=CASE WHEN EXISTS(
                SELECT 1 FROM application_members WHERE app_id=$1 AND role='owner' AND state='active'
            ) THEN NULL ELSE COALESCE(orphaned_at,$2) END WHERE id=$1")
            .bind(&id).bind(now).execute(&mut *conn).await?;
    }
    Ok(())
}

/// An account with a role or invitation for the application.
#[derive(Serialize, ToSchema)]
pub struct ApplicationPerson {
    /// Stable account id of this member or invited person.
    uid: i64,
    /// Name the person shows to other members.
    display_name: String,
    /// This account's role in the application.
    role: String,
    /// Whether this membership is active, invited, inactive or lapsed.
    state: String,
    /// Unix seconds when the person joined or received the invitation.
    added_at: i64,
    /// Unix seconds after which the invitation is no longer valid.
    expires_at: Option<i64>,
    /// Unix seconds when a suspended member became inactive.
    inactive_since: Option<i64>,
}

/// List the people managing an application and pending invitations
///
/// Members can review the account ids and roles of current members and invited people.
#[utoipa::path(get,path="/api/v1/applications/{id}/members",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ApplicationPerson>,description="People and their roles"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn application_members(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<ApplicationPerson>>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    member(&mut conn, &id, session.user.uid).await?;
    let rows = sqlx::query(
        "SELECT m.uid,u.display_name,m.role,m.state,m.added_at,m.expires_at,m.inactive_since
        FROM application_members m JOIN users u ON m.uid=u.uid WHERE m.app_id=$1 AND m.seat=''
        AND (m.expires_at IS NULL OR m.expires_at>$2) ORDER BY m.added_at,m.uid",
    )
    .bind(&id)
    .bind(state.clock.unix())
    .fetch_all(&mut *conn)
    .await?;
    let people = rows
        .iter()
        .map(|r| {
            Ok(ApplicationPerson {
                uid: r.try_get("uid")?,
                display_name: r.try_get("display_name")?,
                role: r.try_get("role")?,
                state: r.try_get("state")?,
                added_at: r.try_get("added_at")?,
                expires_at: r.try_get("expires_at")?,
                inactive_since: r.try_get("inactive_since")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(private(people))
}

/// Account and role to invite for the next 14 days.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InviteApplicationMember {
    /// Existing account visible to the caller.
    username: String,
    /// Role the person would receive by accepting.
    role: ApplicationRole,
}

/// Invite an account to help manage an application
///
/// Inviting another owner can require the other owners' approval. Only people
/// this account can already see can receive an invitation.
#[utoipa::path(post,path="/api/v1/applications/{id}/members",tag="Applications",request_body=InviteApplicationMember,params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationOutcome,description="Invitation sent or proposed"),
    (status=403,body=ApiErrorBody,description="Only owners may invite people"),
    (status=404,body=ApiErrorBody,description="No such application or account"),
    (status=409,body=ApiErrorBody,description="Already invited or no more places"),
    (status=429,body=ApiErrorBody,description="Daily invitation limit reached")
),security(("bearer"=[])))]
pub(crate) async fn invite_application_member(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<InviteApplicationMember>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    enabled(&state).await?;
    {
        let mut conn = state.db.acquire().await?;
        owner(&member(&mut conn, &id, session.user.uid).await?)?;
    }
    let caller = Caller {
        user: Some(&session.user),
        proof: &Proof::none(),
        server: None,
        badge: None,
    };
    let seen = resolve_user(&state, &caller, &req.username).await?;
    submit(
        &state,
        &session,
        &id,
        Command::Invite {
            uid: seen.user().uid,
            role: req.role,
        },
    )
    .await
}

pub(super) async fn can_invite(
    conn: &mut AnyConnection,
    id: &str,
    actor: i64,
    uid: i64,
    role: ApplicationRole,
    now: i64,
) -> Result<(), ApiError> {
    let found:Option<i64>=sqlx::query_scalar("SELECT u.uid FROM users u JOIN users a ON a.uid=$1 WHERE u.uid=$2 AND u.suspended_at IS NULL
        AND u.password_hash<>'!purging' AND NOT EXISTS(SELECT 1 FROM blocks b
        WHERE (b.blocker=a.username AND b.blocked=u.username) OR (b.blocker=u.username AND b.blocked=a.username))")
        .bind(actor).bind(uid).fetch_optional(&mut *conn).await?;
    if found.is_none() {
        return Err(not_found());
    }
    sqlx::query(
        "DELETE FROM application_members WHERE app_id=$1 AND state='invited' AND expires_at<=$2",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    let people = roster(conn, id).await?;
    if people.iter().any(|m| m.uid == uid) {
        return Err(conflict(
            "This account is already a member or has an invitation",
        ));
    }
    let owners = role == ApplicationRole::Owner;
    let max = if owners {
        owners::OWNERS_MAX
    } else {
        owners::STAFF_MAX
    };
    if people
        .iter()
        .filter(|m| m.seat.is_none() && (m.role == Role::Owner) == owners)
        .count()
        >= max
    {
        return Err(conflict("There are no more places for that role"));
    }
    Ok(())
}

/// Remove a member or withdraw their invitation
///
/// Removing a fellow owner requires agreement. To leave, use your own member id.
#[utoipa::path(delete,path="/api/v1/applications/{id}/members/{uid}",tag="Applications",params(("id"=String,Path,description="Client identifier"),("uid"=i64,Path,description="Member id")),responses(
    (status=200,body=ApplicationOutcome,description="Membership ended or removal proposed"),
    (status=403,body=ApiErrorBody,description="Only owners may remove others"),
    (status=404,body=ApiErrorBody,description="No such membership"),
    (status=409,body=ApiErrorBody,description="An owner cannot leave or cannot be removed")
),security(("bearer"=[])))]
pub(crate) async fn remove_application_member(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, uid)): Path<(String, i64)>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    submit(&state, &session, &id, Command::Remove { uid }).await
}

/// Pending invitation for the signed-in account.
#[derive(Serialize, ToSchema)]
pub struct ApplicationInvitation {
    /// Public OAuth client identifier.
    id: String,
    /// Public application name with 2 to 32 visible characters.
    name: String,
    /// This account's role in the application.
    role: String,
    /// Unix seconds after which the invitation is no longer valid.
    expires_at: i64,
}

/// List this account's invitations to manage applications
///
/// Invitations expire after 14 days. The earliest deadline appears first.
#[utoipa::path(get,path="/api/v1/applications/invitations",tag="Applications",responses(
    (status=200,body=Vec<ApplicationInvitation>,description="Invitations, soonest to expire first"),
    (status=404,body=ApiErrorBody,description="Applications are off")
),security(("bearer"=[])))]
pub(crate) async fn application_invitations(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Private<Vec<ApplicationInvitation>>, ApiError> {
    enabled(&state).await?;
    let rows=sqlx::query("SELECT a.id,a.name,m.role,m.expires_at FROM application_members m JOIN applications a ON a.id=m.app_id
        WHERE m.uid=$1 AND m.state='invited' AND m.seat='' AND m.expires_at>$2 AND a.deleted_at IS NULL AND a.kind='oauth'
        ORDER BY m.expires_at,a.id")
        .bind(session.user.uid).bind(state.clock.unix()).fetch_all(&state.db).await?;
    let invitations = rows
        .iter()
        .map(|r| {
            Ok(ApplicationInvitation {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                role: r.try_get("role")?,
                expires_at: r.try_get("expires_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(private(invitations))
}

/// Decision on a pending invitation to help manage an application.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AnswerApplicationInvitation {
    /// Accept when true, decline when false.
    accept: bool,
}

/// Accept or decline an invitation
///
/// An owner's display name appears on the public card and consent screen.
#[utoipa::path(post,path="/api/v1/applications/{id}/invitation",tag="Applications",request_body=AnswerApplicationInvitation,params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Invitation answered"),
    (status=403,body=ApiErrorBody,description="Account ownership limit reached"),
    (status=404,body=ApiErrorBody,description="No current invitation")
),security(("bearer"=[])))]
pub(crate) async fn answer_application_invitation(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<AnswerApplicationInvitation>,
) -> Result<Private<OkResp>, ApiError> {
    enabled(&state).await?;
    let mut tx = transaction(&state, &session).await?;
    lock(&mut tx, &id).await?;
    let uid = session.user.uid;
    let now = state.clock.unix();
    let role:String=sqlx::query_scalar("SELECT role FROM application_members WHERE app_id=$1 AND uid=$2 AND seat='' AND state='invited' AND expires_at>$3")
        .bind(&id).bind(uid).bind(now).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    if req.accept {
        if role == "owner" {
            ownership_limit(&mut tx, uid, state.limits.applications_per_account).await?;
        }
        sqlx::query("UPDATE application_members SET state='active',added_at=$3,expires_at=NULL WHERE app_id=$1 AND uid=$2 AND seat=''")
            .bind(&id).bind(uid).bind(now).execute(&mut *tx).await?;
        if role == "owner" {
            sqlx::query("UPDATE applications SET verified_at=NULL,identity_rev=identity_rev+1, owners_active_since=$1,
                orphaned_at=NULL,paused_by=CASE WHEN paused_by='orphan' THEN NULL ELSE paused_by END,
                paused_at=CASE WHEN paused_by='orphan' THEN NULL ELSE paused_at END WHERE id=$2")
                .bind(now).bind(&id).execute(&mut *tx).await?;
        }
    } else {
        sqlx::query("DELETE FROM application_members WHERE app_id=$1 AND uid=$2 AND seat=''")
            .bind(&id)
            .bind(uid)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE applications SET rev=rev+1,updated_at=$1 WHERE id=$2")
        .bind(now)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    audit(
        &mut tx,
        &id,
        uid,
        if req.accept {
            "invite.accepted"
        } else {
            "invite.declined"
        },
        json!({"role":role}),
        now,
    )
    .await?;
    let mut users = recipients(&mut tx, &id).await?;
    if !req.accept {
        users.push(session.user.username);
    }
    tx.commit().await?;
    changed(&state, &id, users);
    Ok(private(ok().0))
}
