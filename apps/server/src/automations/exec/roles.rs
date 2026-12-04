//! Roles given to and taken from the event's member, each through the role writes the assign and
//! unassign endpoints use, done as the automation for its owner. The role must be one its owner
//! may hand out now (below their rank, within their bits and channel access); otherwise the
//! action is skipped as above what the automation can give. A run a member's act set off also
//! gives only self-service roles and needs that member's rights for the rest
//! (`access::grant_of`, `access::revoke_of`, `access::may_run`). A role given for a time queues
//! its undo with the grant. A press on a role button or menu of the automation's post gives and
//! takes roles as the presser's own pick.

use rchat_automation::access;
use rchat_automation::eval::Id;
use rchat_automation::model::{ActionKind, RoleRef};
use rchat_perms::Mask;
use rchat_perms::hier;
use rchat_perms::masks::MGMT;
use rchat_perms::rules::HOSTED;
use sqlx::Row;

use super::moderation::{Allowed, Step, may_at, member_name, member_of, seat, sides};
use super::posts::{owner, refused};
use super::{Acted, Run, Skip};
use crate::api::access::grants::{self, Acting};
use crate::api::access::perms::Perm;
use crate::api::access::{Proof, ranks, resolve_server};
use crate::api::{ApiError, servers};
use crate::automations::marks::Restore;
use crate::db::lock_server;

/// How many roles one automation gives or takes of one member within a minute.
pub const ROLE_CHANGES_PER_MINUTE: u32 = 10;

/// Carries out role action `i`.
pub(super) async fn act(run: &Run<'_>, i: usize, kind: &ActionKind) -> Result<Acted, ApiError> {
    let aid = run.automation.actions.get(i).map_or("", |a| a.aid.as_str());
    let (role, add, seconds) = match kind {
        ActionKind::AddRole { role, for_seconds } => (role, true, *for_seconds),
        ActionKind::RemoveRole { role } => (role, false, 0),
        ActionKind::ToggleRole { role } => match toggled(run, aid) {
            Some(add) => (role, add, 0),
            None => return Ok(Acted::Skipped(Skip::Gone)),
        },
        ActionKind::Block { .. }
        | ActionKind::DeleteMessage
        | ActionKind::Timeout { .. }
        | ActionKind::Kick
        | ActionKind::Ban { .. }
        | ActionKind::Hold { .. }
        | ActionKind::Quarantine { .. }
        | ActionKind::StripRoles
        | ActionKind::CounterAdd { .. }
        | ActionKind::CounterSet { .. }
        | ActionKind::Notify { .. }
        | ActionKind::Reply { .. }
        | ActionKind::SendMessage { .. }
        | ActionKind::React { .. }
        | ActionKind::StartThread { .. }
        | ActionKind::Pin
        | ActionKind::Log { .. }
        | ActionKind::Alert { .. }
        | ActionKind::LockChannel { .. }
        | ActionKind::UnlockChannel { .. }
        | ActionKind::Slowmode { .. }
        | ActionKind::PauseJoins { .. }
        | ActionKind::RequireApproval { .. }
        | ActionKind::RenameChannel { .. }
        | ActionKind::DeleteOlder { .. }
        | ActionKind::WebhookOut { .. }
        | ActionKind::Report { .. }
        | ActionKind::PostPanel { .. }
        | ActionKind::OpenTicket
        | ActionKind::CreateRoom
        | ActionKind::Repost
        | ActionKind::Sticky
        | ActionKind::PostGiveaway => return Ok(Acted::Skipped(Skip::NotBuilt)),
    };
    let id = match role {
        RoleRef::Id(Id::Num(id)) => *id,
        RoleRef::Id(Id::Str(_)) => return Ok(Acted::Skipped(Skip::Gone)),
        RoleRef::Arg { arg } => {
            let picked = run.ev.and_then(|ev| {
                rchat_automation::command::role_of(&run.automation.trigger, arg, ev)
            });
            match picked {
                Some(Id::Num(id)) => id,
                Some(Id::Str(_)) | None => return Ok(Acted::Skipped(Skip::Gone)),
            }
        }
    };
    Box::pin(change(run, Step::Action(i), id, add, seconds)).await
}

/// Gives role `id` to the member who pressed a role button or menu of the automation's post, or
/// takes it, as the press decided.
pub(super) async fn press(run: &Run<'_>, id: i64, add: bool) -> Result<Acted, ApiError> {
    Box::pin(change(run, Step::Press, id, add, 0)).await
}

/// Whether the job resolved `toggle_role` `aid` to give the role (`true`) or take it, from the
/// roles the member held when the job was made.
fn toggled(run: &Run<'_>, aid: &str) -> Option<bool> {
    run.job.payload.get("toggles")?.get(aid)?.as_bool()
}

/// Gives role `id` to the event's member or takes it; a role given for `seconds` > 0 is taken
/// back then, unless someone gives or takes it before.
async fn change(
    run: &Run<'_>,
    step: Step,
    id: i64,
    add: bool,
    seconds: u32,
) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run).filter(|t| member_name(t)) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let Some(row) = sqlx::query("SELECT position, perms FROM roles WHERE id = $1 AND server = $2")
        .bind(id)
        .bind(run.server)
        .fetch_optional(db)
        .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let (position, perms): (i64, i64) = (row.try_get(0)?, row.try_get(1)?);
    let mut conn = db.acquire().await?;
    let them = seat(&mut conn, run.server, &target).await?;
    if them.gate.is_none() {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let holds = sqlx::query(
        "SELECT 1 FROM user_roles WHERE server = $1 AND username = $2 AND role_id = $3",
    )
    .bind(run.server)
    .bind(&target)
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .is_some();
    if holds == add {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let sides = sides(&mut conn, run).await?;
    drop(conn);
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let access = match resolve_server(db, run.server, Some(&user), &Proof::none()).await {
        Ok(access) => access,
        Err(e) => return refused(e),
    };
    let rank = ranks::role_rank(position, id);
    let bits = perms as Mask;
    let channels = run.owner.bits & Perm::ManageChannels as Mask != 0;
    let narrows = !add && servers::role_narrows(db, run.server, id).await?;
    let hands_out = hier::may_assign(
        &sides.owner,
        &rank,
        sides.guard,
        match add {
            true => bits & MGMT,
            false => 0,
        },
        true,
        None,
        &HOSTED,
    );
    let beyond = match add {
        true => servers::role_gives_more(db, &access, run.owner.bits as i64, id).await?,
        false => narrows && !channels,
    };
    if !hands_out || beyond {
        return Ok(Acted::Skipped(Skip::Above));
    }
    let gives = match step {
        Step::Press => run.automation.gives_permissions(&Id::Num(id)),
        Step::Action(_) => false,
    };
    let reach = match add {
        true => access::grant_of(bits, gives, run.owner.bits),
        false => access::revoke_of(bits, run.owner.bits, narrows),
    };
    if !may_at(
        run,
        step,
        &sides,
        reach,
        Some((target.clone(), them.standing)),
        Some(rank),
    ) {
        return Ok(Acted::CantAct(target));
    }
    let allowed: Allowed<'_, grants::AssignRoles> = Allowed::decided(run, target.clone());
    let assign = Acting::automated(&allowed);
    let by = assign.actor().by();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, run.server).await?;
    if !counted(&mut tx, run, &target).await? {
        return Ok(Acted::Skipped(Skip::Cap));
    }
    let changed = match add {
        true => {
            let (locked, ..) =
                match servers::lock_role_version(&mut tx, access.key(), id, perms, None).await {
                    Ok(locked) => locked,
                    Err(e) => return refused(e),
                };
            let undo = match step {
                Step::Action(i) if seconds > 0 => {
                    let put = Restore::Role {
                        user: target.clone(),
                        role: id,
                    };
                    Some(run.undo(i, put, i64::from(seconds)))
                }
                Step::Action(_) | Step::Press => None,
            };
            servers::assign_in(
                &mut tx,
                &locked,
                assign.actor(),
                &target,
                by.as_deref(),
                undo.as_ref(),
            )
            .await?
        }
        false => {
            servers::unassign_in(
                &mut tx,
                run.server,
                assign.actor(),
                id,
                &target,
                by.as_deref(),
            )
            .await?
        }
    };
    tx.commit().await?;
    if changed == 0 {
        return Ok(Acted::Skipped(Skip::Already));
    }
    servers::announce_member_roles(run.state, run.server, &target).await;
    Ok(Acted::Done)
}

/// Counts one role change of the automation on `target` in this minute of the injected clock,
/// on the change's transaction: false when it made `ROLE_CHANGES_PER_MINUTE` already.
async fn counted(
    conn: &mut sqlx::AnyConnection,
    run: &Run<'_>,
    target: &str,
) -> sqlx::Result<bool> {
    let at = run.state.clock.unix();
    let minute = at.div_euclid(60);
    for n in 0..ROLE_CHANGES_PER_MINUTE {
        let key = format!("roles:{}:{target}:{minute}:{n}", run.acts.id());
        if super::super::queue::effect(&mut *conn, &key, at)
            .await?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}
