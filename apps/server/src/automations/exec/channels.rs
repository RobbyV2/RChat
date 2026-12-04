//! Locks, slow mode, renames, paused joins, the approval window and channel cleanup, each
//! through the internal function its endpoint uses, done as the automation for its owner. A run a
//! member's act set off also needs that member's bits (`access::may_run`). A timed lock or slow
//! mode queues its undo with the change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::marker::PhantomData;

use rchat_automation::access::{self, Poster, Reach};
use rchat_automation::eval::Id;
use rchat_automation::model::{ActionKind, Place};
use sqlx::Row;

use super::moderation::{Allowed, may, seat, sides};
use super::posts::{channel_of, owner, refused, vars_of};
use super::{Acted, Acts, Run, Skip};
use crate::api::access::grants::{self, Acting, Bit, Managing};
use crate::api::access::{Proof, resolve_channel, resolve_server};
use crate::api::audit;
use crate::api::bulk_delete::deleted_by_automation;
use crate::api::servers::{ChannelPatch, patch_channel};
use crate::api::{ApiError, JoinPause, invites_pause};
use crate::automations::marks::Restore;
use crate::automations::produce::{DeletedBy, message_deleted};
use crate::ws::WsEvent;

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
pub(super) async fn placed<'a, B: Bit>(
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
        ActionKind::DeleteOlder {
            channel,
            age_seconds,
        } => Box::pin(delete_older(run, i, channel, *age_seconds)).await,
        ActionKind::PauseJoins { minutes } => Box::pin(pause_joins(run, i, *minutes)).await,
        ActionKind::RequireApproval { minutes } => {
            Box::pin(require_approval(run, i, *minutes)).await
        }
        ActionKind::Block { .. }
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

/// The most messages one run of a channel cleanup deletes; the next run goes on.
pub const CLEANUP_BATCH: i64 = 200;

/// Deletes the messages of `channel` older than `age_seconds`, outside threads and not pinned,
/// oldest first and at most `CLEANUP_BATCH` a run, with the owner's access to the channel and
/// their Manage messages there: each author's only where the run may delete their messages
/// (`may` as for `delete_message`, an automation's post counting as written by the member its
/// cause chain answers to). One `message.bulk_delete` entry by the automation counts them by
/// author.
async fn delete_older(
    run: &Run<'_>,
    i: usize,
    channel: &Id,
    age_seconds: u32,
) -> Result<Acted, ApiError> {
    let Some(id) = channel_of(run, &Place::Channel(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let resolved = match resolve_channel(&run.state.db, id, Some(&user), &Proof::none()).await {
        Ok(channel) => channel,
        Err(e) => return refused(e),
    };
    if resolved.server().name() != run.server {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    if let Err(acted) = placed::<grants::DeleteMessages>(run, i).await? {
        return Ok(acted);
    }
    let db = &run.state.db;
    if !resolved.moderates_messages(db).await? {
        return Ok(Acted::CantAct(String::new()));
    }
    let before = run.state.clock.unix() - i64::from(age_seconds);
    let rows = sqlx::query("SELECT id, author, CASE WHEN webhook_id IS NULL THEN 0 ELSE 1 END, created_at, kind FROM messages WHERE channel_id = $1 AND thread_root_id IS NULL AND pinned_at IS NULL AND created_at < $2 ORDER BY id LIMIT $3")
        .bind(id)
        .bind(before)
        .bind(CLEANUP_BATCH)
        .fetch_all(db)
        .await?;
    if rows.is_empty() {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let mut conn = db.acquire().await?;
    let sides = sides(&mut conn, run).await?;
    let mut verdicts: HashMap<(String, bool, Option<Option<String>>), bool> = HashMap::new();
    let mut picked = Vec::new();
    let mut kept = None;
    for r in &rows {
        let (mid, author, hook, created, kind): (i64, String, i64, i64, String) = (
            r.try_get(0)?,
            r.try_get(1)?,
            r.try_get(2)?,
            r.try_get(3)?,
            r.try_get(4)?,
        );
        let poster = match (author.starts_with("@auto:"), hook != 0) {
            (true, _) => Poster::Automation,
            (false, true) => Poster::Webhook,
            (false, false) => Poster::Member(author.clone()),
        };
        let caused = match poster {
            Poster::Automation => super::posts::caused(&mut conn, mid).await?,
            Poster::Member(_) | Poster::Webhook => None,
        };
        let key = (author.clone(), hook != 0, caused.clone());
        let ok = match verdicts.get(&key) {
            Some(ok) => *ok,
            None => {
                let target = match access::author(Reach::Message, poster, caused) {
                    Some(name) => {
                        let standing = seat(&mut conn, run.server, &name).await?.standing;
                        Some((name, standing))
                    }
                    None => None,
                };
                let ok = may(run, i, &sides, Reach::Message, target, None);
                verdicts.insert(key, ok);
                ok
            }
        };
        match ok {
            true => picked.push((mid, author, created, kind)),
            false => kept = Some(author),
        }
    }
    drop(conn);
    if picked.is_empty() {
        return Ok(Acted::CantAct(kept.unwrap_or_default()));
    }
    let mut pinged = Vec::new();
    for (mid, ..) in &picked {
        pinged.extend(crate::api::pings::pinged_by(db, *mid).await?);
    }
    let Some(place) = audit::channel_ref(db, id).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let mut tx = db.begin().await?;
    let mut gone = Vec::new();
    let mut authors: BTreeMap<String, i64> = BTreeMap::new();
    let mut notices = Vec::new();
    for (mid, author, created, kind) in picked {
        let decided = Allowed::<grants::DeleteMessages>::decided(run, author.clone());
        let delete = Acting::automated(&decided);
        let by = delete.actor().by().unwrap_or_default();
        Box::pin(message_deleted(
            &mut tx,
            run.state,
            id,
            mid,
            &author,
            DeletedBy::Member(&by),
        ))
        .await?;
        if !crate::db::messages::delete_of(&mut tx, &delete, mid).await? {
            continue;
        }
        gone.push((mid, created));
        *authors.entry(author).or_default() += 1;
        if crate::api::access::is_membership_notice(&kind) {
            notices.push(mid);
        }
    }
    if !gone.is_empty() {
        let actor = audit::Actor::automation(&run.acts);
        let entry = deleted_by_automation(run.server, place, &actor, &authors);
        audit::record(&mut tx, entry).await?;
    }
    tx.commit().await?;
    if gone.is_empty() {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let mut seen = HashSet::new();
    pinged.retain(|pair| seen.insert(pair.clone()));
    crate::api::pings::announce_counts(run.state, pinged).await;
    let (ids, created) = gone.into_iter().unzip();
    run.state.hub.broadcast(WsEvent::MessagesDeleted {
        server: Some(run.server.to_string()),
        channel_id: Some(id),
        dm_id: None,
        dm_users: None,
        thread_root_id: None,
        ids,
        created,
        notices: Some(notices),
    });
    Ok(Acted::Done)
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
