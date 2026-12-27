//! Timeouts, kicks, bans, holds, role strips and message deletes, each through the internal
//! function its endpoint uses, done as the automation for its owner. The owner must outrank the
//! member by their ungated rank, and a run a member's act set off must also be within that
//! member's rights (`access::may_run`); otherwise the action is skipped for that member.
//! Punishments of one member merge per automation and minute.

use std::marker::PhantomData;

use rchat_automation::access::{self, Poster, Reach, Standing};
use rchat_automation::model::ActionKind;
use rchat_automation::onboarding::Gate;
use rchat_perms::Mask;
use rchat_perms::hier::{Rank, Tier};
use sqlx::{AnyConnection, Row};

use super::{Acted, Acts, Run, Skip};
use crate::api::access::grants::{self, Acting, Bit};
use crate::api::access::perms::Perm;
use crate::api::access::{plain_member_perms_in, ranks};
use crate::api::onboarding::waiting::{self, Holder};
use crate::api::{ApiError, servers, timeouts};
use crate::automations::marks::Restore;
use crate::automations::queue;

/// The decision that a run may use `B` on `target` in its server now: the owner holds the bits
/// and outranks them, and the member the run answers to allows it (`access::may_run`). Only
/// `allow` makes one.
pub struct Allowed<'a, B: Bit> {
    run: &'a Run<'a>,
    target: String,
    _bit: PhantomData<fn() -> B>,
}

impl<'a, B: Bit> Allowed<'a, B> {
    /// What `may` allowed of action of `run` on `target`: only the executors' own checks make
    /// one.
    pub(super) fn decided(run: &'a Run<'a>, target: String) -> Allowed<'a, B> {
        Allowed {
            run,
            target,
            _bit: PhantomData,
        }
    }

    pub fn server(&self) -> &str {
        self.run.server
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn acts(&self) -> &Acts {
        &self.run.acts
    }
}

/// Someone's standing in a server as moderation reads it: ungated bits, rank, and the gate
/// (`None` for someone who is not a member).
pub(super) struct Seat {
    pub(super) standing: Standing<'static>,
    pub(super) gate: Option<Gate>,
}

pub(super) async fn seat(conn: &mut AnyConnection, server: &str, name: &str) -> sqlx::Result<Seat> {
    let gate: Option<i64> =
        sqlx::query("SELECT gate FROM members WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    let gate = gate.map(|g| {
        u8::try_from(g)
            .ok()
            .and_then(|v| Gate::try_from(v).ok())
            .unwrap_or(Gate::Held)
    });
    let standing = match gate {
        None => Standing {
            rank: Rank::of(Tier::Outside),
            bits: 0,
        },
        Some(_) => Standing {
            rank: ranks::rank_in(&mut *conn, server, name).await?,
            bits: plain_member_perms_in(&mut *conn, server, name).await? as Mask,
        },
    };
    Ok(Seat { standing, gate })
}

/// What `may_run` reads of a run besides the target: the owner's ungated standing, the member
/// the run answers to (what they may do now and their rank), and the order guard.
pub(super) struct Sides {
    pub(super) owner: Standing<'static>,
    actor: Option<access::Actor<'static, String>>,
    pub(super) guard: bool,
}

pub(super) async fn sides(conn: &mut AnyConnection, run: &Run<'_>) -> sqlx::Result<Sides> {
    let owner = Standing {
        rank: ranks::rank_in(&mut *conn, run.server, &run.owner.name).await?,
        bits: run.owner.bits,
    };
    let actor = match &run.chain.answers {
        None => None,
        Some(name) => {
            let Seat { standing, gate } = seat(&mut *conn, run.server, name).await?;
            Some(access::Actor {
                id: name.clone(),
                acting: match gate {
                    Some(gate) => access::acting(standing.bits, gate),
                    None => 0,
                },
                standing,
            })
        }
    };
    let guard = ranks::guard_in(&mut *conn, run.server).await?;
    Ok(Sides {
        owner,
        actor,
        guard,
    })
}

/// What a step of a run needs and whether it is the member's own pick: action `i`, or a press
/// on a role button or menu of the automation's post, which is the presser's pick and needs
/// Assign roles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Action(usize),
    Press,
}

/// Whether action `i` of the run may reach `target` (`None`: a post no member wrote) with
/// `reach`, and for a role, its rank.
pub(super) fn may<'a>(
    run: &Run<'_>,
    i: usize,
    sides: &Sides,
    reach: Reach,
    target: Option<(String, Standing<'a>)>,
    role: Option<Rank<'a>>,
) -> bool {
    may_at(run, Step::Action(i), sides, reach, target, role)
}

/// `may` for any step of the run.
pub(super) fn may_at<'a>(
    run: &Run<'_>,
    step: Step,
    sides: &Sides,
    reach: Reach,
    target: Option<(String, Standing<'a>)>,
    role: Option<Rank<'a>>,
) -> bool {
    let Sides {
        owner,
        actor,
        guard,
    } = sides;
    let (needs, picked) = match step {
        Step::Action(i) => (run.compiled.action_needs[i].bits(), run.compiled.picks[i]),
        Step::Press => (rchat_automation::grants::ASSIGN_ROLES, true),
    };
    access::may_run(&access::Run {
        reach,
        needs,
        owner: *owner,
        actor: actor.clone(),
        target,
        picked,
        runner: None,
        role,
        guard: *guard,
    })
}

/// A name a member action may target: an account name, never a guest's or a key.
pub(super) fn member_name(name: &str) -> bool {
    !name.starts_with('@') && !crate::ws::is_guest(name)
}

/// Decides whether action `i` may use `B` on the member `target` (`Reach::Member`): `Err` says
/// what the action came to instead.
async fn allow<'a, B: Bit>(
    run: &'a Run<'a>,
    i: usize,
    target: &str,
    member: bool,
) -> sqlx::Result<Result<Allowed<'a, B>, Acted>> {
    if !member_name(target) {
        return Ok(Err(Acted::Skipped(Skip::Gone)));
    }
    let mut conn = run.state.db.acquire().await?;
    let them = seat(&mut conn, run.server, target).await?;
    if member && them.gate.is_none() {
        return Ok(Err(Acted::Skipped(Skip::Gone)));
    }
    let sides = sides(&mut conn, run).await?;
    let reach = run.compiled.reach[i];
    match may(
        run,
        i,
        &sides,
        reach,
        Some((target.to_string(), them.standing)),
        None,
    ) {
        true => Ok(Ok(Allowed {
            run,
            target: target.to_string(),
            _bit: PhantomData,
        })),
        false => Ok(Err(Acted::CantAct(target.to_string()))),
    }
}

/// The key that merges the punishments of one automation on one member within a minute of the
/// event: each punishment action of it at most once.
fn merged(run: &Run<'_>, i: usize, target: &str) -> String {
    let at = run.ev.map(|e| e.at).filter(|t| *t > 0).unwrap_or(run.at);
    let aid = run.automation.actions.get(i).map_or("", |a| a.aid.as_str());
    format!("{}:{target}:{}:{aid}", run.acts.id(), at.div_euclid(60))
}

/// The event's member, the target of a member action.
pub(super) fn member_of(run: &Run<'_>) -> Option<String> {
    run.ev
        .and_then(|e| e.member.as_ref())
        .map(|m| m.name.clone())
}

/// Carries out moderation action `i`.
pub(super) async fn act(run: &Run<'_>, i: usize, kind: &ActionKind) -> Result<Acted, ApiError> {
    match kind {
        ActionKind::Kick => kick(run, i).await,
        ActionKind::Ban {
            purge_hours,
            then_unban,
        } => Box::pin(ban(run, i, i64::from(*purge_hours), *then_unban)).await,
        ActionKind::Timeout { seconds } => timeout(run, i, i64::from(*seconds)).await,
        ActionKind::Hold { reason } => hold(run, i, reason).await,
        ActionKind::StripRoles => strip_roles(run, i).await,
        ActionKind::DeleteMessage => delete_message(run, i).await,
        ActionKind::Quarantine { reason } => Box::pin(quarantine(run, i, reason)).await,
        ActionKind::Block { .. } => Ok(Acted::Skipped(Skip::NotBuilt)),
        ActionKind::AddRole { .. }
        | ActionKind::RemoveRole { .. }
        | ActionKind::ToggleRole { .. }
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
        | ActionKind::PostGiveaway => Ok(Acted::Skipped(Skip::NotBuilt)),
    }
}

/// Writes the merge key of a punishment on its transaction: `false` when the automation
/// punished that member within the minute already.
async fn first_this_minute(
    conn: &mut AnyConnection,
    run: &Run<'_>,
    i: usize,
    target: &str,
) -> sqlx::Result<bool> {
    Ok(queue::effect(conn, &merged(run, i, target), run.at)
        .await?
        .is_some())
}

async fn kick(run: &Run<'_>, i: usize) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if run.phase == super::Phase::Join {
        return Box::pin(refused_join(run, i, &target)).await;
    }
    let allowed = match allow::<grants::Kick>(run, i, &target, true).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let kick = Acting::automated(&allowed);
    let mut tx = run.state.db.begin().await?;
    if !first_this_minute(&mut tx, run, i, &target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    let Some(ended) = servers::kick_in(&mut tx, &kick, run.state.clock.unix()).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    tx.commit().await?;
    servers::kicked(run.state, &kick, ended).await;
    Ok(Acted::Done)
}

/// The kick of a join its guard refused: the join path ended the membership in the same request,
/// so the kick is recorded, as the automation, when the owner may kick them.
async fn refused_join(run: &Run<'_>, i: usize, target: &str) -> Result<Acted, ApiError> {
    let allowed = match allow::<grants::Kick>(run, i, target, false).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let kick = Acting::automated(&allowed);
    let mut tx = run.state.db.begin().await?;
    if !first_this_minute(&mut tx, run, i, target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    servers::record_kick(&mut tx, &kick, None).await?;
    tx.commit().await?;
    Ok(Acted::Done)
}

/// Bans the event's member, purging what they wrote in the last `purge_hours`. A softban lifts
/// the ban at once through its undo, unless someone bans or unbans them first.
async fn ban(run: &Run<'_>, i: usize, purge_hours: i64, soft: bool) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if !crate::api::names::could_be_username(&target) {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let allowed = match allow::<grants::BanMembers>(run, i, &target, false).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let ban = match soft {
        false => Acting::automated(&allowed),
        true => {
            let put = Restore::Ban {
                user: target.clone(),
                by: run.owner.name.clone(),
            };
            Acting::timed(&allowed, run.undo(i, put, 0))
        }
    };
    let t = run.state.clock.unix();
    let banned = sqlx::query("SELECT 1 FROM server_bans WHERE server = $1 AND username = $2 AND (expires_at IS NULL OR expires_at > $3)")
        .bind(run.server)
        .bind(&target)
        .bind(t)
        .fetch_optional(&run.state.db)
        .await?
        .is_some();
    if banned {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let options = crate::api::bans::BanOptions {
        expires_at: None,
        reason: None,
        purge_hours,
    };
    let mut tx = run.state.db.begin().await?;
    if !first_this_minute(&mut tx, run, i, &target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    let done = servers::ban_in(&mut tx, &ban, &run.owner.name, t, &options, &None).await;
    let servers::Banned { ended, .. } = match done {
        Ok(done) => done,
        Err(e) if e.failed() => return Err(e),
        Err(_) => return Ok(Acted::Skipped(Skip::Already)),
    };
    tx.commit().await?;
    servers::banned_out(run.state, &ban, ended).await;
    if purge_hours > 0
        && let Some(owner) = crate::db::get_user(&run.state.db, &run.owner.name).await?
    {
        let purge = crate::api::bans::enqueue_purge(
            &run.state.db,
            &owner.plain(),
            run.server,
            &target,
            t - purge_hours * 3600,
            t,
        )
        .await?;
        crate::api::bans::spawn_purge(run.state, purge.jobs);
    }
    Ok(Acted::Done)
}

async fn timeout(run: &Run<'_>, i: usize, seconds: i64) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let allowed = match allow::<grants::TimeoutMembers>(run, i, &target, true).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let timeout = Acting::automated(&allowed);
    let t = run.state.clock.unix();
    let from = run.ev.map(|e| e.at).filter(|at| *at > 0).unwrap_or(run.at);
    let until = from + seconds.min(timeouts::TIMEOUT_MAX);
    if until <= t {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let mut tx = run.state.db.begin().await?;
    timeouts::lock_timeout(&mut tx, run.server, &target).await?;
    if timeouts::running_until(&mut tx, run.server, &target, t)
        .await?
        .is_some_and(|end| end >= until)
    {
        return Ok(Acted::Skipped(Skip::Already));
    }
    if !first_this_minute(&mut tx, run, i, &target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    let set = timeouts::time_out(&mut tx, &timeout, &run.owner.name, t, until, None).await?;
    tx.commit().await?;
    timeouts::announce_timeout(&run.state.hub, &timeout, &set);
    Ok(Acted::Done)
}

/// The longest reason a hold keeps, in characters.
const HOLD_REASON_MAX: usize = 300;

async fn hold(run: &Run<'_>, i: usize, reason: &str) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let allowed = match allow::<grants::Kick>(run, i, &target, true).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let held: Option<i64> =
        sqlx::query("SELECT gate FROM members WHERE server = $1 AND username = $2")
            .bind(run.server)
            .bind(&target)
            .fetch_optional(&run.state.db)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    if held == Some(i64::from(u8::from(Gate::Held))) {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let kick = Acting::automated(&allowed);
    let reason: String = reason.trim().chars().take(HOLD_REASON_MAX).collect();
    let reason = (!reason.is_empty()).then_some(reason);
    let t = run.state.clock.unix();
    let mut tx = run.state.db.begin().await?;
    if !first_this_minute(&mut tx, run, i, &target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    let gate =
        waiting::hold_in(&run.state.db, &mut tx, &kick, Holder::Automation, reason, t).await?;
    tx.commit().await?;
    waiting::held(run.state, &kick, &gate).await;
    Ok(Acted::Done)
}

/// A safety rule can stop a full admin, so its authority is checked against the
/// current creator and owner, independently of the ordinary moderation rank check.
async fn quarantine(run: &Run<'_>, i: usize, reason: &str) -> Result<Acted, ApiError> {
    use crate::api::audit::{self, Action, Entry, Target};
    use rchat_automation::safety;

    let Some(target) = member_of(run).filter(|n| member_name(n)) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let mut tx = crate::db::begin_write(db).await?;
    crate::db::lock_server(&mut tx, run.server).await?;
    crate::fed::rooms::require_mutable(&mut tx, run.server).await?;
    let server = safety::Server {
        creator: sqlx::query_scalar("SELECT creator FROM servers WHERE name = $1")
            .bind(run.server)
            .fetch_one(&mut *tx)
            .await?,
    };
    let owner = seat(&mut tx, run.server, &run.owner.name).await?;
    let bits = owner.standing.bits;
    let needs = run.compiled.action_needs[i].bits();
    if !run.automation.safety()
        || !matches!(owner.gate, Some(Gate::In))
        || bits & needs != needs
        || !safety::creator_power(
            &server,
            &run.owner.name,
            bits & Perm::DeleteServer as Mask != 0,
        )
        || !safety::may_quarantine(&server, &run.owner.name, &target)
    {
        return Ok(Acted::CantAct(target));
    }
    let Some((admin, perms)) =
        sqlx::query_as::<_, (i64, i64)>(crate::api::access::stored::MEMBER_ROLE)
            .bind(run.server)
            .bind(&target)
            .fetch_optional(&mut *tx)
            .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if waiting::snapshot(&mut tx, run.server, &target)
        .await?
        .is_some()
    {
        return Ok(Acted::Skipped(Skip::Already));
    }
    if !first_this_minute(&mut tx, run, i, &target).await? {
        return Ok(Acted::Skipped(Skip::Merged));
    }
    let snapshot = safety::Snapshot {
        is_admin: admin != 0,
        perms: perms as Mask,
        roles: sqlx::query_scalar(
            "SELECT role_id FROM user_roles WHERE server = $1 AND username = $2 ORDER BY role_id",
        )
        .bind(run.server)
        .bind(&target)
        .fetch_all(&mut *tx)
        .await?,
    };
    let allowed: Allowed<'_, grants::Kick> = Allowed::decided(run, target.clone());
    let kick = Acting::automated(&allowed);
    sqlx::query("UPDATE members SET is_admin = 0, perms = 0 WHERE server = $1 AND username = $2")
        .bind(run.server)
        .bind(&target)
        .execute(&mut *tx)
        .await?;
    if snapshot.is_admin {
        audit::record(
            &mut tx,
            Entry::new(run.server, kick.actor(), Action::AdminRevoke).target(Target::user(&target)),
        )
        .await?;
    }
    let by = kick.actor().by();
    for id in &snapshot.roles {
        servers::unassign_in(
            &mut tx,
            run.server,
            kick.actor(),
            *id,
            &target,
            by.as_deref(),
        )
        .await?;
    }
    let reason: String = reason.trim().chars().take(HOLD_REASON_MAX).collect();
    let gate = waiting::hold_in(
        db,
        &mut tx,
        &kick,
        Holder::Automation,
        (!reason.is_empty()).then_some(reason),
        run.state.clock.unix(),
    )
    .await?;
    sqlx::query(
        "UPDATE member_onboarding SET hold_snapshot = $3 WHERE server = $1 AND username = $2",
    )
    .bind(run.server)
    .bind(&target)
    .bind(serde_json::to_string(&snapshot).map_err(ApiError::internal)?)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    waiting::held(run.state, &kick, &gate).await;
    waiting::announce_standing(run.state, run.server, &target, false, 0).await;
    Ok(Acted::Done)
}

/// Takes from the event's member every role the owner may take: each below the owner (and the
/// member the run answers to), passing `access::revoke_of`. The roles left skip as one.
async fn strip_roles(run: &Run<'_>, i: usize) -> Result<Acted, ApiError> {
    let Some(target) = member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if !member_name(&target) {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let mut conn = run.state.db.acquire().await?;
    let them = seat(&mut conn, run.server, &target).await?;
    if them.gate.is_none() {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let sides = sides(&mut conn, run).await?;
    let held = sqlx::query("SELECT r.id, r.position, r.perms FROM user_roles ur JOIN roles r ON r.id = ur.role_id WHERE ur.server = $1 AND ur.username = $2 ORDER BY r.position DESC, r.id")
        .bind(run.server)
        .bind(&target)
        .fetch_all(&mut *conn)
        .await?;
    drop(conn);
    if held.is_empty() {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let channels = run.owner.bits & Perm::ManageChannels as Mask != 0;
    let mut taken = Vec::new();
    for r in &held {
        let (id, position, bits): (i64, i64, i64) = (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        let widens = !channels && servers::role_narrows(&run.state.db, run.server, id).await?;
        let reach = access::revoke_of(bits as Mask, run.owner.bits, widens);
        let role = ranks::role_rank(position, id);
        if may(
            run,
            i,
            &sides,
            reach,
            Some((target.clone(), them.standing)),
            Some(role),
        ) {
            taken.push(id);
        }
    }
    if taken.is_empty() {
        return Ok(Acted::CantAct(target));
    }
    let allowed: Allowed<'_, grants::AssignRoles> = Allowed::decided(run, target.clone());
    let strip = Acting::automated(&allowed);
    let by = strip.actor().by();
    let mut tx = run.state.db.begin().await?;
    crate::db::lock_server(&mut tx, run.server).await?;
    let mut removed = 0;
    for id in taken {
        removed += servers::unassign_in(
            &mut tx,
            run.server,
            strip.actor(),
            id,
            &target,
            by.as_deref(),
        )
        .await?;
    }
    tx.commit().await?;
    if removed == 0 {
        return Ok(Acted::Skipped(Skip::Already));
    }
    servers::announce_member_roles(run.state, run.server, &target).await;
    Ok(Acted::Done)
}

/// Deletes the event's message, where the owner has Manage messages in its channel. An
/// automation's post counts as written by the member its run answered to, and a webhook's or one
/// no member's act led to by no member (`access::author`): then the owner's rights decide.
async fn delete_message(run: &Run<'_>, i: usize) -> Result<Acted, ApiError> {
    let Some(rchat_automation::eval::Id::Num(id)) = run.ev.and_then(|e| e.message.clone()) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(row) = sqlx::query("SELECT m.author, m.webhook_id, m.channel_id FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.id = $1 AND c.server = $2")
        .bind(id)
        .bind(run.server)
        .fetch_optional(&run.state.db)
        .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let (author, webhook, channel): (String, Option<i64>, i64) =
        (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
    if !super::posts::moderates_in(run, channel).await? {
        return Ok(Acted::CantAct(author));
    }
    let poster = match (author.starts_with("@auto:"), webhook) {
        (true, _) => Poster::Automation,
        (false, Some(_)) => Poster::Webhook,
        (false, None) => Poster::Member(author.clone()),
    };
    let mut conn = run.state.db.acquire().await?;
    let caused = match poster {
        Poster::Automation => super::posts::caused(&mut conn, id).await?,
        Poster::Member(_) | Poster::Webhook => None,
    };
    let target = match access::author(Reach::Message, poster, caused) {
        Some(name) => Some((
            name.clone(),
            seat(&mut conn, run.server, &name).await?.standing,
        )),
        None => None,
    };
    let sides = sides(&mut conn, run).await?;
    drop(conn);
    if !may(run, i, &sides, run.compiled.reach[i], target, None) {
        return Ok(Acted::CantAct(author));
    }
    let allowed: Allowed<'_, grants::DeleteMessages> = Allowed {
        run,
        target: author,
        _bit: PhantomData,
    };
    let delete = Acting::automated(&allowed);
    match crate::api::messages::delete_moderated(run.state, &delete, id).await? {
        true => Ok(Acted::Done),
        false => Ok(Acted::Skipped(Skip::Gone)),
    }
}
