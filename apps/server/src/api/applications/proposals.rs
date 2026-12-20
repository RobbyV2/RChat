//! Every decision runs with the application row locked. The same owner rules
//! decide direct edits, proposals, live votes and the periodic expiry pass.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rchat_identity::owners::{
    self, Application, ApplicationMember, Change, Kind, MemberState, Proposal, Refusal, Role,
    Status,
};
use std::collections::BTreeSet;

use super::changes::ApplicationEdit;
use super::members::ApplicationRole;
use super::*;
use crate::api::notices::{self, NewNotice, Notice, NoticeKind};

mod lifecycle;
pub(crate) mod votes;
pub(crate) use lifecycle::sweep;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum Command {
    Edit { edit: ApplicationEdit },
    Icon { png: Option<String> },
    Invite { uid: i64, role: ApplicationRole },
    Remove { uid: i64 },
    Seat { server: String },
    Endorse { server: String },
    WithdrawEndorse { server: String },
    Delete,
}

impl Command {
    fn target(&self) -> Option<i64> {
        match self {
            Self::Invite { uid, .. } | Self::Remove { uid } => Some(*uid),
            _ => None,
        }
    }
    fn classify(&self, actor: i64, members: &[ApplicationMember]) -> Result<Change, ApiError> {
        Ok(match self {
            Self::Edit { edit } => edit.kind(),
            Self::Icon { .. } => Change::Icon,
            Self::Invite {
                role: ApplicationRole::Owner,
                ..
            } => Change::OwnerAdd,
            Self::Invite { .. } => Change::StaffAdd,
            Self::Remove { uid } if *uid == actor => Change::Leave,
            Self::Remove { uid } => {
                let target = members
                    .iter()
                    .find(|m| m.uid == *uid && m.seat.is_none())
                    .ok_or_else(not_found)?;
                if target.role == Role::Owner && target.state != MemberState::Invited {
                    Change::OwnerRemove
                } else {
                    Change::StaffRemove
                }
            }
            Self::Seat { .. } => Change::ServerSeatAdd,
            Self::Endorse { .. } => Change::EndorseRequest,
            Self::WithdrawEndorse { .. } => Change::EndorseWithdraw,
            Self::Delete => Change::Delete,
        })
    }
}

fn field(change: Change) -> Option<&'static str> {
    match change {
        Change::RedirectRemove => Some("redirects"),
        Change::ScopeRemove => Some("scopes"),
        _ => owners::same_field(change),
    }
}

fn label(change: Change) -> &'static str {
    match change {
        Change::Description => "description",
        Change::Pause => "pause",
        Change::Resume => "resume",
        Change::SecretIssue => "secret.issued",
        Change::SecretRevoke => "secret.revoked",
        Change::RedirectRemove => "redirect.remove",
        Change::ScopeRemove => "scope.remove",
        Change::StaffAdd | Change::OwnerAdd => "invite",
        Change::StaffRemove | Change::OwnerRemove => "member.remove",
        Change::Leave => "leave",
        Change::EndorseWithdraw => "endorsement.withdraw",
        Change::Restore => "restore",
        Change::Name => "name",
        Change::Icon => "icon",
        Change::Links => "links",
        Change::RedirectAdd => "redirect.add",
        Change::LogoutUri => "logout",
        Change::ScopeAdd => "scope.add",
        Change::ClientType => "sign_in",
        Change::SubjectGroup => "subject_group",
        Change::LoginUri => "login_uri",
        Change::ServerSeatAdd => "seat",
        Change::EndorseRequest => "endorsement.request",
        Change::Delete => "delete",
    }
}

fn status_key(status: Status) -> &'static str {
    match status {
        Status::Open => "open",
        Status::Applied => "applied",
        Status::Rejected => "rejected",
        Status::Withdrawn => "withdrawn",
        Status::Expired => "expired",
        Status::Stale => "stale",
    }
}

fn refusal(error: Refusal) -> ApiError {
    match error {
        Refusal::NotFound => not_found(),
        Refusal::OnlyOwners => ApiError::perm(error.text(), "application_owner"),
        _ => conflict(error.text()),
    }
}

/// Whether a change took effect or awaits agreement.
#[derive(Serialize, ToSchema)]
pub struct ApplicationOutcome {
    /// Current decision, such as `open`, `applied`, `rejected` or `expired`.
    status: String,
    /// Proposal id when agreement was needed, otherwise null.
    proposal_id: Option<i64>,
}

impl ApplicationOutcome {
    fn new(status: Status, proposal_id: Option<i64>) -> Self {
        Self {
            status: status_key(status).into(),
            proposal_id,
        }
    }
}

/// Queue all notifications in the same transaction as the change. Broadcast
/// only after a successful commit, including to a person who just left.
#[derive(Default)]
pub(super) struct Effects {
    users: BTreeSet<String>,
    revoked: Vec<String>,
    notices: Vec<(String, Notice)>,
}

impl Effects {
    pub(super) async fn tell(
        &mut self,
        conn: &mut AnyConnection,
        id: &str,
        uid: i64,
        change: Change,
    ) -> Result<(), ApiError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT u.username,a.name FROM application_members m
            JOIN users u ON u.uid=m.uid JOIN applications a ON a.id=m.app_id
            WHERE m.app_id=$1 AND m.role='owner' AND m.state='active' AND m.uid<>$2",
        )
        .bind(id)
        .bind(uid)
        .fetch_all(&mut *conn)
        .await?;
        let action = match change {
            Change::Pause => "was paused",
            Change::Resume => "was resumed",
            Change::SecretIssue => "has a new sign-in secret",
            Change::SecretRevoke => "had a sign-in secret revoked",
            Change::RedirectRemove => "had a redirect address removed",
            Change::ScopeRemove => "had a permission removed",
            Change::StaffAdd | Change::OwnerAdd => "has a new invitation",
            Change::StaffRemove | Change::OwnerRemove | Change::Leave => "lost a member",
            Change::Restore => "had a setting restored",
            Change::Delete => "was deleted",
            _ => "has new settings",
        };
        for (username, name) in rows {
            let notice = notices::insert(
                conn,
                &NewNotice {
                    username: &username,
                    server: None,
                    channel_id: None,
                    kind: NoticeKind::Security,
                    text: &format!("The application \"{name}\" {action}."),
                    jump: None,
                },
            )
            .await?;
            self.notices.push((username, notice));
        }
        Ok(())
    }

    pub(super) async fn recheck(
        &mut self,
        conn: &mut AnyConnection,
        id: &str,
    ) -> Result<(), ApiError> {
        self.revoked = sqlx::query_scalar(
            "SELECT DISTINCT u.username FROM grants g JOIN users u ON u.uid=g.uid
            WHERE g.app_id=$1 AND g.revoked_at IS NULL",
        )
        .bind(id)
        .fetch_all(conn)
        .await?;
        Ok(())
    }

    pub(super) async fn finish(
        mut self,
        mut tx: sqlx::Transaction<'_, sqlx::Any>,
        state: &AppState,
        id: &str,
    ) -> Result<(), ApiError> {
        self.users.extend(recipients(&mut tx, id).await?);
        tx.commit().await?;
        changed(state, id, self.users.into_iter().collect());
        for username in self.revoked {
            crate::api::sessions::revoked(state, &username);
            crate::api::grants::changed(state, &username);
        }
        for (username, notice) in self.notices {
            notices::announce(state, &username, notice);
        }
        Ok(())
    }
}

pub(super) async fn revise(
    conn: &mut AnyConnection,
    id: &str,
    change: Change,
    now: i64,
) -> Result<(), ApiError> {
    let owners = matches!(change, Change::OwnerRemove | Change::Leave);
    let identity = owners || matches!(change, Change::Name | Change::Icon | Change::Links);
    let redirects = matches!(
        change,
        Change::RedirectAdd | Change::RedirectRemove | Change::LogoutUri | Change::LoginUri
    );
    sqlx::query("UPDATE applications SET rev=rev+1,updated_at=$2,identity_rev=identity_rev+$3,redirects_rev=redirects_rev+$4,
        verified_at=CASE WHEN $5=1 THEN NULL ELSE verified_at END,
        owners_active_since=CASE WHEN $6=1 THEN $2 ELSE owners_active_since END WHERE id=$1")
        .bind(id).bind(now).bind(i64::from(identity)).bind(i64::from(redirects)).bind(i64::from(identity||redirects)).bind(i64::from(owners))
        .execute(&mut *conn).await?;
    if let Some(field) = field(change) {
        sqlx::query("UPDATE application_proposals SET status='stale',closed_at=$1 WHERE app_id=$2 AND field=$3 AND status='open'")
            .bind(now).bind(id).bind(field).execute(conn).await?;
    }
    Ok(())
}

struct Decision<'a> {
    id: &'a str,
    row: &'a AnyRow,
    actor: i64,
    now: i64,
}

impl Decision<'_> {
    async fn apply(
        &self,
        conn: &mut AnyConnection,
        command: &Command,
        change: Change,
        effects: &mut Effects,
    ) -> Result<(), ApiError> {
        let Self {
            id,
            row,
            actor,
            now,
        } = *self;
        if matches!(change, Change::Pause | Change::Delete | Change::ScopeRemove) {
            effects.recheck(conn, id).await?;
        }
        if let Some(uid) = command.target() {
            let name: Option<String> =
                sqlx::query_scalar("SELECT username FROM users WHERE uid=$1")
                    .bind(uid)
                    .fetch_optional(&mut *conn)
                    .await?;
            effects.users.extend(name);
        }
        match command {
            Command::Edit { edit } => edit.apply(conn, row, actor, now).await?,
            Command::Icon { png } => {
                let data = png
                    .as_ref()
                    .map(|s| STANDARD.decode(s))
                    .transpose()
                    .map_err(ApiError::internal)?;
                icons::store(conn, id, data, now).await?;
            }
            Command::Invite { uid, role } => {
                members::can_invite(conn, id, actor, *uid, *role, now).await?;
                sqlx::query("INSERT INTO application_members(app_id,uid,role,state,added_by,added_at,expires_at) VALUES($1,$2,$3,'invited',$4,$5,$6)")
                    .bind(id).bind(uid).bind(role.key()).bind(actor).bind(now).bind(now+owners::INVITE_SECS).execute(&mut *conn).await?;
            }
            Command::Remove { uid } => {
                let role:String=sqlx::query_scalar("DELETE FROM application_members WHERE app_id=$1 AND uid=$2 AND seat='' RETURNING role")
                    .bind(id).bind(uid).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
                if role == "owner" {
                    sqlx::query("UPDATE application_proposals SET status='withdrawn',closed_at=$1 WHERE app_id=$2 AND proposer=$3 AND status='open'")
                        .bind(now).bind(id).bind(uid).execute(&mut *conn).await?;
                    sqlx::query("UPDATE application_proposals SET status='stale',closed_at=$1 WHERE app_id=$2 AND target=$3 AND status='open'")
                        .bind(now).bind(id).bind(uid).execute(&mut *conn).await?;
                    sqlx::query("DELETE FROM application_votes WHERE uid=$1 AND proposal_id IN (SELECT id FROM application_proposals WHERE app_id=$2 AND status='open')")
                        .bind(uid).bind(id).execute(&mut *conn).await?;
                }
            }
            Command::Seat { server } | Command::Endorse { server } => {
                servers::ask(conn, id, server, actor, change, now).await?;
            }
            Command::WithdrawEndorse { server } => {
                servers::withdraw(conn, id, server, actor).await?;
            }
            Command::Delete => changes::delete(conn, id, now).await?,
        }
        let revision = if change == Change::Leave && row.try_get::<String, _>("role")? != "owner" {
            Change::StaffRemove
        } else {
            change
        };
        revise(conn, id, revision, now).await?;
        audit(
            conn,
            id,
            actor,
            label(change),
            match command {
                Command::Seat { server }
                | Command::Endorse { server }
                | Command::WithdrawEndorse { server } => json!({"server":server}),
                _ => json!({"target":command.target()}),
            },
            now,
        )
        .await?;
        if owners::kind_of(change) == Kind::Single || change == Change::Delete {
            effects.tell(conn, id, actor, change).await?;
        }
        Ok(())
    }
}

async fn put_vote(
    conn: &mut AnyConnection,
    id: i64,
    actor: i64,
    yes: bool,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO application_votes(proposal_id,uid,yes,at) VALUES($1,$2,$3,$4)
        ON CONFLICT(proposal_id,uid) DO UPDATE SET yes=excluded.yes,at=excluded.at",
    )
    .bind(id)
    .bind(actor)
    .bind(i64::from(yes))
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn submit(
    state: &AppState,
    session: &Session,
    id: &str,
    command: Command,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    let settings = enabled(state).await?;
    let mut tx = transaction(state, session).await?;
    let actor = session.user.uid;
    let row = acquire(&mut tx, id, actor).await?;
    let now = state.clock.unix();
    let members = members::roster(&mut tx, id).await?;
    let managers = servers::managers(&mut tx, &members, &settings).await?;
    let app = Application::with_managers(&members, &managers);
    let change = command.classify(actor, &members)?;
    let status = if owners::kind_of(change) == Kind::Agreement {
        app.propose(actor, change, now, 0, command.target())
            .map_err(refusal)?
            .status
    } else {
        app.direct(actor, change).map_err(refusal)?;
        Status::Applied
    };
    if let Command::Edit { edit } = &command {
        edit.edited(&row)?;
    }
    if let Command::Invite { uid, role } = &command {
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM application_audit WHERE actor=$1 AND action='invite.requested' AND at>$2")
            .bind(actor).bind(now-86400).fetch_one(&mut *tx).await?;
        if count >= 20 {
            return Err(ApiError::rate("You can invite 20 people per day", None));
        }
        if status == Status::Open {
            members::can_invite(&mut tx, id, actor, *uid, *role, now).await?;
        }
        audit(
            &mut tx,
            id,
            actor,
            "invite.requested",
            json!({"uid":uid,"role":role}),
            now,
        )
        .await?;
    }
    let mut effects = Effects::default();
    let proposal_id = if status == Status::Open {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM application_proposals WHERE app_id=$1 AND status='open'",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if count >= 20 {
            return Err(conflict("An application can have 20 open proposals"));
        }
        let key:i64=sqlx::query_scalar("INSERT INTO application_proposals(app_id,change,field,payload,target,proposer,base_rev,created_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id")
            .bind(id).bind(label(change)).bind(field(change)).bind(serde_json::to_string(&command).map_err(ApiError::internal)?)
            .bind(command.target()).bind(actor).bind(row.try_get::<i64,_>("rev")?).bind(now).fetch_one(&mut *tx).await?;
        put_vote(&mut tx, key, actor, true, now).await?;
        audit(
            &mut tx,
            id,
            actor,
            "propose",
            json!({"id":key,"change":label(change)}),
            now,
        )
        .await?;
        Some(key)
    } else {
        Decision {
            id,
            row: &row,
            actor,
            now,
        }
        .apply(&mut tx, &command, change, &mut effects)
        .await?;
        None
    };
    effects.finish(tx, state, id).await?;
    Ok(private(ApplicationOutcome::new(status, proposal_id)))
}
