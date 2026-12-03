//! Locks, slow mode, renames, paused joins and the approval window, each through the internal
//! function its endpoint uses, done as the automation for its owner. A run a member's act set off
//! also needs that member's bits (`access::may_run`). A timed lock or slow mode queues its undo
//! with the change.

use std::marker::PhantomData;

use rchat_automation::model::{ActionKind, Place};
use sqlx::Row;

use super::moderation::{may, sides};
use super::posts::{channel_of, owner, refused, vars_of};
use super::{Acted, Acts, Run, Skip};
use crate::api::access::grants::{self, Bit, Managing};
use crate::api::access::{Proof, resolve_channel, resolve_server};
use crate::api::servers::{ChannelPatch, patch_channel};
use crate::api::{ApiError, JoinPause, invites_pause};
use crate::automations::marks::Restore;

/// The decision that a run may use `B` on its server itself now: the owner holds the bits, and
/// the member the run answers to holds them too (`access::may_run`). Only `placed` makes one.
pub struct Placed<'a, B: Bit> {
    run: &'a Run<'a>,
    _bit: PhantomData<fn() -> B>,
}

impl<B: Bit> Placed<'_, B> {
    pub fn server(&self) -> &str {
        self.run.server
    }

    pub fn acts(&self) -> &Acts {
        &self.run.acts
    }
}

/// Decides whether action `i` may change its server or a channel of it with `B`: `Err` says
/// what the action came to instead.
async fn placed<'a, B: Bit>(
    run: &'a Run<'a>,
    i: usize,
) -> sqlx::Result<Result<Placed<'a, B>, Acted>> {
    let mut conn = run.state.db.acquire().await?;
    let sides = sides(&mut conn, run).await?;
    drop(conn);
    match may(run, i, &sides, run.compiled.reach[i], None, None) {
        true => Ok(Ok(Placed {
            run,
            _bit: PhantomData,
        })),
        false => Ok(Err(Acted::CantAct(
            run.chain.answers.clone().unwrap_or_default(),
        ))),
    }
}

/// How long one channel keeps a name an automation gave it before another rename, in seconds.
pub const RENAME_EVERY: i64 = 600;

/// Carries out channel or server action `i`.
pub(super) async fn act(run: &Run<'_>, i: usize, kind: &ActionKind) -> Result<Acted, ApiError> {
    match kind {
        ActionKind::LockChannel {
            channel,
            for_seconds,
        } => Box::pin(change(run, i, channel, Change::Send(true), *for_seconds)).await,
        ActionKind::UnlockChannel { channel } => {
            Box::pin(change(run, i, channel, Change::Send(false), 0)).await
        }
        ActionKind::Slowmode {
            channel,
            seconds,
            for_seconds,
        } => {
            let slow = Change::Slow(i64::from(*seconds));
            Box::pin(change(run, i, channel, slow, *for_seconds)).await
        }
        ActionKind::RenameChannel { channel, text } => {
            let place = Place::Channel(channel.clone());
            let Some(id) = channel_of(run, &place) else {
                return Ok(Acted::Skipped(Skip::Gone));
            };
            let name = rchat_automation::template::render(text, &vars_of(run, id, false).await?);
            Box::pin(change(
                run,
                i,
                &place,
                Change::Name(name.trim().to_string()),
                0,
            ))
            .await
        }
        ActionKind::PauseJoins { minutes } => Box::pin(pause_joins(run, i, *minutes)).await,
        ActionKind::RequireApproval { minutes } => {
            Box::pin(require_approval(run, i, *minutes)).await
        }
        ActionKind::DeleteOlder { .. }
        | ActionKind::Block { .. }
        | ActionKind::DeleteMessage
        | ActionKind::Timeout { .. }
        | ActionKind::Kick
        | ActionKind::Ban { .. }
        | ActionKind::Hold { .. }
        | ActionKind::Quarantine { .. }
        | ActionKind::StripRoles
        | ActionKind::AddRole { .. }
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

/// One change of a channel.
enum Change {
    /// Its send restriction: on locks it.
    Send(bool),
    Slow(i64),
    Name(String),
}

/// Makes `change` to the channel at `place` through the channel update the endpoint uses, with
/// the owner's access to it: as the automation, audited and announced as a manager's change.
/// For `seconds` > 0 the lock or slow mode is put back as it was then, unless someone changes it
/// before.
async fn change(
    run: &Run<'_>,
    i: usize,
    place: &Place,
    change: Change,
    seconds: u32,
) -> Result<Acted, ApiError> {
    let Some(id) = channel_of(run, place) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(row) = sqlx::query(
        "SELECT restrict_send, slowmode_seconds, name FROM channels WHERE id = $1 AND server = $2",
    )
    .bind(id)
    .bind(run.server)
    .fetch_optional(&run.state.db)
    .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let (send, slow, name): (i64, i64, String) =
        (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
    let already = match &change {
        Change::Send(on) => (send != 0) == *on,
        Change::Slow(seconds) => slow == *seconds,
        Change::Name(to) => name == *to,
    };
    if already {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let channel = match resolve_channel(&run.state.db, id, Some(&user), &Proof::none()).await {
        Ok(channel) => channel,
        Err(e) => return refused(e),
    };
    let allowed = match placed::<grants::ManageChannels>(run, i).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let put = match (&change, seconds) {
        (_, 0) | (Change::Name(_), _) => None,
        (Change::Send(_), _) => Some(Restore::Lock {
            channel: id,
            to: send != 0,
        }),
        (Change::Slow(_), _) => Some(Restore::Slow {
            channel: id,
            to: slow,
        }),
    };
    let manage = match put {
        None => Managing::automated(channel.server(), &allowed),
        Some(put) => {
            let undo = run.undo(i, put, i64::from(seconds));
            Managing::timed(channel.server(), &allowed, undo)
        }
    };
    let Some(manage) = manage else {
        return Ok(Acted::Skipped(Skip::Unseen));
    };
    let (patch, claim) = match change {
        Change::Send(on) => (ChannelPatch::send_restricted(on), None),
        Change::Slow(seconds) => (ChannelPatch::slowmode(seconds), None),
        Change::Name(to) => {
            let at = run.state.clock.unix();
            let key = format!("rename:{id}");
            if !claim_rename(run, &key, at).await? {
                return Ok(Acted::Skipped(Skip::Cap));
            }
            (ChannelPatch::renamed(to), Some((key, at)))
        }
    };
    match Box::pin(patch_channel(run.state, &manage, &channel, patch)).await {
        Ok(_) => Ok(Acted::Done),
        Err(e) => {
            if let Some((key, at)) = claim {
                sqlx::query("DELETE FROM automation_effects WHERE key = $1 AND at = $2")
                    .bind(key)
                    .bind(at)
                    .execute(&run.state.db)
                    .await?;
            }
            refused(e)
        }
    }
}

/// Takes the channel's rename slot at `at`: false when an automation renamed it less than
/// `RENAME_EVERY` seconds before.
async fn claim_rename(run: &Run<'_>, key: &str, at: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query("INSERT INTO automation_effects(key, at) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET at = excluded.at WHERE automation_effects.at <= $3")
        .bind(key)
        .bind(at)
        .bind(at - RENAME_EVERY)
        .execute(&run.state.db)
        .await?
        .rows_affected()
        == 1)
}

/// Pauses joins for `minutes` through the invites pause the endpoint uses. A pause that already
/// lasts as long stays.
async fn pause_joins(run: &Run<'_>, i: usize, minutes: u32) -> Result<Acted, ApiError> {
    let now = run.state.clock.unix();
    let until = now + i64::from(minutes) * 60;
    let row =
        sqlx::query("SELECT joins_paused_at, joins_paused_until FROM servers WHERE name = $1")
            .bind(run.server)
            .fetch_one(&run.state.db)
            .await?;
    let (at, end): (Option<i64>, Option<i64>) = (row.try_get(0)?, row.try_get(1)?);
    let lasts = match (at, end) {
        (Some(_), None) => true,
        (_, Some(end)) => end >= until,
        (None, None) => false,
    };
    if lasts {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let access = match resolve_server(&run.state.db, run.server, Some(&user), &Proof::none()).await
    {
        Ok(access) => access,
        Err(e) => return refused(e),
    };
    let allowed = match placed::<grants::Kick>(run, i).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let Some(manage) = Managing::automated(&access, &allowed) else {
        return Ok(Acted::Skipped(Skip::Unseen));
    };
    let pause = JoinPause { until: Some(until) };
    invites_pause::pause_in(run.state, &manage, Some(&pause), now).await?;
    Ok(Acted::Done)
}

/// Opens the server's approval window for `minutes` (`servers.raid_until`): everyone who joins
/// before it ends waits for a moderator's approval while onboarding is on, however long that
/// takes. A window that already lasts as long stays.
async fn require_approval(run: &Run<'_>, i: usize, minutes: u32) -> Result<Acted, ApiError> {
    let until = run.state.clock.unix() + i64::from(minutes) * 60;
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let access = match resolve_server(&run.state.db, run.server, Some(&user), &Proof::none()).await
    {
        Ok(access) => access,
        Err(e) => return refused(e),
    };
    let allowed = match placed::<grants::Kick>(run, i).await? {
        Ok(allowed) => allowed,
        Err(acted) => return Ok(acted),
    };
    let Some(manage) = Managing::automated(&access, &allowed) else {
        return Ok(Acted::Skipped(Skip::Unseen));
    };
    match crate::api::onboarding::approval_window(&run.state.db, &manage, until).await? {
        true => Ok(Acted::Done),
        false => Ok(Acted::Skipped(Skip::Already)),
    }
}
