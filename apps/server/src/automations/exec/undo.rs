//! Undo jobs: each puts back what one timed change of an automation did (a lock, a slow mode, a
//! role given for a time, a softban's ban) while its marker is still its own, then the marker
//! goes. They run whatever the `automations` switch, the automation's status, its owner or Pause
//! all say, and after the automation is deleted: what they may do is bounded by their own record,
//! as the automation acted then.

use super::{Acted, Acts, Detail, Outcome, RunOutcome, Skip, Skipped, record_on};
use crate::api::ApiError;
use crate::api::access::grants::Lifted;
use crate::api::audit::{self, Entry, Target};
use crate::api::servers::{self, Restored};
use crate::automations::chain::{self, Chain};
use crate::automations::marks::{self, Record, Restore};
use crate::automations::queue::Job;
use crate::db::lock_server;
use crate::state::AppState;

/// Runs undo job `job`. A job with no record it can read has nothing to undo.
pub(super) async fn run(state: &AppState, job: &Job, now: i64) -> sqlx::Result<RunOutcome> {
    let (Some(server), Ok(record)) = (
        &job.server,
        serde_json::from_value::<Record>(job.payload.clone()),
    ) else {
        if let Some(id) = job.automation {
            let detail = Detail {
                why: Some(Skip::Gone),
                ..Detail::of(job)
            };
            record_on(state, id, now, Outcome::Skipped, &detail, false).await?;
        }
        return Ok(RunOutcome::Done);
    };
    let acts = Acts {
        id: record.automation,
        name: record.name.clone(),
        owner: record.owner.clone(),
        cards: Default::default(),
    };
    let chain = Chain {
        cause: job.cause.clone(),
        answers: record.answers.clone(),
    };
    let acted = chain::within(chain, Box::pin(undo(state, server, job, &record, &acts))).await;
    let acted = match acted {
        Ok(acted) => acted,
        Err(e) if e.failed() => return Ok(RunOutcome::Retry(e.to_string())),
        Err(e) => Acted::Failed(e.to_string()),
    };
    if let Some(id) = job.automation {
        let mut detail = Detail::of(job);
        let skipped = |why| Skipped {
            aid: record.aid.clone(),
            why,
            target: None,
        };
        let outcome = match acted {
            Acted::Done => {
                detail.done.push(record.aid.clone());
                Outcome::Ok
            }
            Acted::Skipped(why) => {
                detail.skipped.push(skipped(why));
                Outcome::Skipped
            }
            Acted::CantAct(_) => {
                detail.skipped.push(skipped(Skip::CantAct));
                Outcome::Skipped
            }
            Acted::Failed(e) => {
                detail.errors.push(e);
                Outcome::Failed
            }
        };
        record_on(state, id, now, outcome, &detail, false).await?;
    }
    Ok(RunOutcome::Done)
}

async fn undo(
    state: &AppState,
    server: &str,
    job: &Job,
    record: &Record,
    acts: &Acts,
) -> Result<Acted, ApiError> {
    let actor = audit::Actor::automation(acts);
    let key = record.undo.key(server);
    match &record.undo {
        Restore::Lock { .. } | Restore::Slow { .. } => {
            let restored =
                servers::restore_channel(state, &actor, server, &key, job.id, &record.undo).await?;
            Ok(match restored {
                Restored::Done => Acted::Done,
                Restored::Changed => Acted::Skipped(Skip::Changed),
                Restored::Gone => Acted::Skipped(Skip::Gone),
                Restored::Already => Acted::Skipped(Skip::Already),
            })
        }
        Restore::Role { user, role } => {
            let mut tx = state.db.begin().await?;
            lock_server(&mut tx, server).await?;
            if marks::take(&mut tx, &key, job.id).await?.is_none() {
                return Ok(Acted::Skipped(Skip::Changed));
            }
            let by = actor.by();
            let removed =
                servers::unassign_in(&mut tx, server, &actor, *role, user, by.as_deref()).await?;
            tx.commit().await?;
            if removed == 0 {
                return Ok(Acted::Skipped(Skip::Already));
            }
            servers::announce_member_roles(state, server, user).await;
            Ok(Acted::Done)
        }
        Restore::Ticket { channel } => {
            let removed =
                crate::api::tickets::delete_closed(state, &actor, server, &key, job.id, *channel)
                    .await?;
            Ok(match removed {
                Restored::Done => Acted::Done,
                Restored::Changed => Acted::Skipped(Skip::Changed),
                Restored::Gone => Acted::Skipped(Skip::Gone),
                Restored::Already => Acted::Skipped(Skip::Already),
            })
        }
        Restore::Ban { user, by } => {
            let mut tx = state.db.begin().await?;
            lock_server(&mut tx, server).await?;
            let Some(taken) = marks::take(&mut tx, &key, job.id).await? else {
                return Ok(Acted::Skipped(Skip::Changed));
            };
            let lifted = Lifted::undone(&taken, server, user, by, actor.clone());
            if !crate::db::members::unban(&mut tx, &lifted).await? {
                tx.commit().await?;
                return Ok(Acted::Skipped(Skip::Already));
            }
            audit::record(
                &mut tx,
                Entry::new(server, &actor, audit::Action::MemberUnban).target(Target::user(user)),
            )
            .await?;
            tx.commit().await?;
            Ok(Acted::Done)
        }
    }
}
