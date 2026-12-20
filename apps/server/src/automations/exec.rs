//! Running a claimed job: the checks before an automation runs, its owner's authority before
//! each action, the actions, and the run it leaves in `automation_runs`.

mod channels;
pub(crate) mod giveaway;
pub(crate) mod kits;
mod moderation;
mod posts;
mod roles;
mod undo;

use crate::api::SettingsExt as _;
pub use channels::{Placed, RENAME_EVERY};
pub use moderation::Allowed;
pub use posts::AutoPost;
pub(crate) use posts::moderates;

use rchat_automation::access;
use rchat_automation::budget;
use rchat_automation::detect::{Detectors, Env};
use rchat_automation::eval::{self, Checked, Id, Verdict, WithCounters};
use rchat_automation::model::{Action, ActionKind, Automation, Place};
use rchat_automation::onboarding::Gate;
use rchat_automation::schedule::{self, Clock, Day};
use rchat_automation::validate::{self, Compiled, Needs};
use rchat_perms::Mask;
use rchat_settings::features::Automations;
use serde::Serialize;
use sqlx::{AnyConnection, Row};

use super::Metered;
use super::cache::{Entry, Status};
use super::chain::{self, Chain};
use super::marks::{Record, Restore, Undo};
use super::queue::{EXPIRES, Job, Kind, NewJob};
use super::sched::{self, Slot};
use crate::api::Settings;
use crate::api::access::switches::On;
use crate::api::access::{member_views, plain_member_perms_in};
use crate::db::{db_now, lock_server};
use crate::state::AppState;

/// How a run left its job.
#[derive(Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Done with it: the job goes.
    Done,
    /// It can't run yet (its switch is off): the job waits as it was.
    Wait,
    /// Something failed that may pass: the job is tried again later.
    Retry(String),
    /// It may run once the server's posting bucket has room: the job waits this many seconds
    /// without counting a try.
    Later(i64),
}

/// Why an automation or one of its actions did not run.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// It is switched off.
    Disabled,
    /// Its body no longer passes the shared rules.
    Invalid,
    /// Its owner lacks a right it needs, is held or is gone.
    PausedOwner,
    /// Pause all is on and it isn't locked.
    PausedAll,
    /// Its cause chain is too long or comes back to it.
    Loop,
    /// The event waited longer than a day.
    Expired,
    /// The event made more jobs than `AUTOMATION_JOBS_PER_EVENT`.
    EventCap,
    /// The server had `AUTOMATION_JOBS_PER_SERVER` jobs queued.
    QueueFull,
    /// This kind of action or job doesn't run yet.
    NotBuilt,
    /// The trigger doesn't take the event as it is now.
    Trigger,
    /// A condition is not met.
    Conditions,
    /// Its owner can't view the channel it reads or acts in.
    Unseen,
    /// The owner, or the member the run answers to, can't act on that member.
    CantAct,
    /// There is nothing to act on: no member, not a member any more, the message gone.
    Gone,
    /// It is in effect already.
    Already,
    /// The automation punished that member within the same minute already.
    Merged,
    /// Its owner can't send in the channel it posts in.
    CantSend,
    /// The automation ran more often than its posting bucket lets it.
    Rate,
    /// The role is above what this automation can give: past its owner's rank or bits, or its
    /// channel rules give access its owner doesn't have.
    Above,
    /// Its target changed too often: a channel renamed within 10 minutes, or 10 role changes of
    /// one member by the automation within a minute.
    Cap,
    /// What it would undo changed since: a person, or another change of the automations, took
    /// it over.
    Changed,
    /// Its slot came due more than an hour before a worker took it.
    Missed,
}

/// What a run came to, as `automation_runs.outcome` keeps it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Skipped,
    Paused,
    Failed,
    Expired,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Skipped => "skipped",
            Outcome::Paused => "paused",
            Outcome::Failed => "failed",
            Outcome::Expired => "expired",
        }
    }
}

/// An action that did not run, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub aid: String,
    pub why: Skip,
    /// The member it could not act on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// What `automation_runs.detail` keeps of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Detail {
    /// The job's kind.
    pub job: &'static str,
    /// The event's key, for an event job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// Seed for replaying a giveaway draw.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// Slots represented by this run. Their ids are expanded once per page.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<i64>,
    /// Why the whole run was skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<Skip>,
    /// The actions done, by `aid`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// Why the automation paused during the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    /// Each condition's result, in the order the body numbers them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<Checked>,
    /// The first action left for a later job by its delay, by `aid`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub later: Option<String>,
}

impl Detail {
    fn of(job: &Job) -> Detail {
        Detail {
            job: job.kind.name(),
            event: event_key(job),
            ..Detail::default()
        }
    }
}

/// The key of the event a job is for, from its payload.
pub fn event_key(job: &Job) -> Option<String> {
    job.payload
        .get("key")
        .and_then(|k| k.as_str())
        .map(str::to_string)
}

fn cards_entry(run: &Run<'_>) -> String {
    match run.ev.and_then(|ev| ev.message.as_ref()) {
        Some(Id::Num(id)) => id.to_string(),
        Some(Id::Str(id)) => id.clone(),
        None => run.job.id.to_string(),
    }
}

/// Writes a run of `automation` (when it still exists), counting it in `automations.runs` when
/// `counted`.
pub async fn record(
    conn: &mut AnyConnection,
    automation: i64,
    at: i64,
    outcome: Outcome,
    detail: &Detail,
    counted: bool,
) -> sqlx::Result<()> {
    let text = serde_json::to_string(detail).unwrap_or_else(|_| "{}".into());
    sqlx::query("INSERT INTO automation_runs(automation_id, at, outcome, detail) SELECT $1, $2, $3, $4 WHERE EXISTS(SELECT 1 FROM automations WHERE id = $1)")
        .bind(automation)
        .bind(at)
        .bind(outcome.name())
        .bind(text)
        .execute(&mut *conn)
        .await?;
    if counted {
        sqlx::query("UPDATE automations SET runs = runs + 1, last_run_at = $2 WHERE id = $1")
            .bind(automation)
            .bind(at)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn record_on(
    state: &AppState,
    automation: i64,
    at: i64,
    outcome: Outcome,
    detail: &Detail,
    counted: bool,
) -> sqlx::Result<()> {
    let mut conn = state.db.acquire().await?;
    record(&mut conn, automation, at, outcome, detail, counted).await
}

/// The run of a job whose every try failed.
pub async fn failed(state: &AppState, job: &Job, why: &str) -> sqlx::Result<()> {
    let Some(automation) = job.automation else {
        return Ok(());
    };
    let mut conn = state.db.acquire().await?;
    let now = db_now(&mut conn).await?;
    let detail = Detail {
        errors: vec![why.to_string()],
        ..Detail::of(job)
    };
    record(&mut conn, automation, now, Outcome::Failed, &detail, true).await
}

/// The run of an `event` or `schedule` job dropped past due.
pub async fn expired(conn: &mut AnyConnection, job: &Job, now: i64) -> sqlx::Result<()> {
    let Some(automation) = job.automation else {
        return Ok(());
    };
    let detail = Detail {
        why: Some(Skip::Expired),
        ..Detail::of(job)
    };
    record(conn, automation, now, Outcome::Expired, &detail, false).await
}

/// The decision that an automation's owner may act for it now: a member, not held, with these
/// bits as a member (never staff powers). Only `owner_of` makes one.
pub struct Owner {
    pub name: String,
    pub bits: Mask,
}

/// The decision that an automation acts now, as itself for its owner: its owner may run it.
/// The executor and inline guards make these. Audit entries name it (`audit::Actor::automation`).
pub struct Acts {
    id: i64,
    name: String,
    owner: String,
    cards: std::sync::Mutex<Vec<i64>>,
}

impl Acts {
    pub(crate) fn gathered(&self, slot: super::cards::Slot) {
        self.cards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(slot.id);
    }

    /// For an inline guard whose owner has already passed the channel and moderation gates.
    pub(super) fn blocking(entry: &Entry) -> Option<Self> {
        let (body, _) = entry.live()?;
        Some(Self {
            id: entry.id,
            name: body.name.clone(),
            owner: entry.owner.clone()?,
            cards: Default::default(),
        })
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }
}

pub const OWNER_GONE: &str = "Its owner is gone";

/// The owner of `entry` in `server`, or why it can't act: gone (no owner, or no longer a member)
/// or held. A member who waits for the first time or is locked by the rules keeps their rights.
async fn owner_of(
    conn: &mut AnyConnection,
    server: &str,
    entry: &Entry,
) -> sqlx::Result<Result<Owner, String>> {
    let Some(name) = &entry.owner else {
        return Ok(Err(OWNER_GONE.into()));
    };
    let gate: Option<i64> =
        sqlx::query("SELECT gate FROM members WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    let held = |g: i64| {
        u8::try_from(g)
            .ok()
            .and_then(|v| Gate::try_from(v).ok())
            .unwrap_or(Gate::Held)
            == Gate::Held
    };
    Ok(match gate {
        None => Err(OWNER_GONE.into()),
        Some(g) if held(g) => Err(format!("{name} is held in the waiting room")),
        Some(_) => Ok(Owner {
            bits: plain_member_perms_in(&mut *conn, server, name).await? as Mask,
            name: name.clone(),
        }),
    })
}

fn lacks(owner: &Owner, needs: Needs) -> String {
    format!(
        "{} doesn't have {}",
        owner.name,
        needs.lacking(owner.bits).names().join(", ")
    )
}

/// Moves automation `id` of `server` from `from` to `to`, bumps the server's version and tells
/// every copy. False when it wasn't at `from`.
async fn restatus(
    state: &AppState,
    server: &str,
    id: i64,
    from: &str,
    to: &str,
    detail: Option<&str>,
) -> sqlx::Result<bool> {
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let moved = sqlx::query(
        "UPDATE automations SET status = $1, status_detail = $2 WHERE id = $3 AND server = $4 AND status = $5",
    )
    .bind(to)
    .bind(detail)
    .bind(id)
    .bind(server)
    .bind(from)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    let version = match moved {
        true => Some(
            sqlx::query("UPDATE servers SET automations_version = automations_version + 1 WHERE name = $1 RETURNING automations_version")
                .bind(server)
                .fetch_one(&mut *tx)
                .await?
                .try_get::<i64, _>(0)?,
        ),
        false => None,
    };
    tx.commit().await?;
    if let Some(version) = version {
        super::changed(state, server, version);
    }
    Ok(moved)
}

/// Pauses automation `id` because of its owner.
async fn pause(state: &AppState, server: &str, id: i64, why: &str) -> sqlx::Result<bool> {
    restatus(state, server, id, "ok", "paused_owner", Some(why)).await
}

/// Queues an `owner_check` for every automation `username` owns in `server`, on the caller's
/// transaction: the member and role changes that can change an owner's rights call it.
pub async fn queue_owner_checks(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
) -> sqlx::Result<u64> {
    let now = db_now(&mut *conn).await?;
    Ok(sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, due_at, created_at) SELECT server, owner, id, 'owner_check', $3, $3 FROM automations WHERE server = $1 AND owner = $2")
        .bind(server)
        .bind(username)
        .bind(now)
        .execute(conn)
        .await?
        .rows_affected())
}

/// Runs a claimed job. `now` is the database's time at the claim.
pub async fn run(state: &AppState, job: &Job, now: i64) -> RunOutcome {
    let ran = match job.kind {
        Kind::Event => Box::pin(automation(state, job, now)).await,
        Kind::Schedule => Box::pin(scheduled(state, job, now)).await,
        Kind::OwnerCheck => Box::pin(owner_check(state, job)).await,
        Kind::Fanout if job.due_at < now - EXPIRES => Ok(RunOutcome::Done),
        Kind::Fanout => Box::pin(super::produce::fan_out(state, job)).await,
        Kind::Undo => Box::pin(undo::run(state, job, now)).await,
        Kind::Personal => match crate::api::reminders::deliver(state, job).await {
            Ok(true) => Ok(RunOutcome::Done),
            Ok(false) => Box::pin(kept(state, job, now)).await,
            Err(e) => Err(e),
        },
        Kind::Finish if job.payload.get("giveaway").is_some() => {
            return Box::pin(giveaway::finish(state, job, now))
                .await
                .unwrap_or_else(|e| RunOutcome::Retry(e.to_string()));
        }
        Kind::Finish | Kind::Onboarding => Box::pin(kept(state, job, now)).await,
    };
    ran.unwrap_or_else(|e| RunOutcome::Retry(e.to_string()))
}

/// A run of a `schedule` job. The job of a slot queues the slot after it once it is done.
async fn scheduled(state: &AppState, job: &Job, now: i64) -> sqlx::Result<RunOutcome> {
    let ran = Box::pin(automation(state, job, now)).await?;
    if let (RunOutcome::Done, Some(slot)) = (&ran, sched::slot_of(job)) {
        sched::follow(state, job, slot, now).await?;
    }
    Ok(ran)
}

/// What the job's automation is, read through the cache: `None` when the job has no server or
/// automation any more.
async fn entry_of(
    state: &AppState,
    conn: &mut AnyConnection,
    job: &Job,
) -> sqlx::Result<Option<(String, std::sync::Arc<super::cache::Rules>, i64)>> {
    let (Some(server), Some(id)) = (&job.server, job.automation) else {
        return Ok(None);
    };
    let caps = state.limits.automation_caps();
    let Some(rules) = state.automations.cache.rules(conn, &caps, server).await? else {
        return Ok(None);
    };
    Ok(rules.get(id).is_some().then(|| (server.clone(), rules, id)))
}

/// A run of an automation for an event or a schedule slot. A slot that is not one of the
/// schedule as it is now is dropped, and one that waited more than an hour is skipped.
async fn automation(state: &AppState, job: &Job, now: i64) -> sqlx::Result<RunOutcome> {
    let settings = Settings::cached(&state.db).await;
    let Some(on) = On::<Automations>::at_site(&settings) else {
        return Ok(RunOutcome::Wait);
    };
    if job.kind.expires() && job.due_at < now - EXPIRES {
        let mut conn = state.db.acquire().await?;
        expired(&mut conn, job, now).await?;
        return Ok(RunOutcome::Done);
    }
    let mut conn = state.db.acquire().await?;
    let Some((server, rules, id)) = entry_of(state, &mut conn, job).await? else {
        return Ok(RunOutcome::Done);
    };
    let Some(entry) = rules.get(id) else {
        return Ok(RunOutcome::Done);
    };
    let skipped = |why: Skip| Detail {
        why: Some(why),
        ..Detail::of(job)
    };
    let skip = match (entry.enabled, entry.status, &entry.rules) {
        (false, _, _) => Some(Skip::Disabled),
        (true, Status::PausedOwner, _) => Some(Skip::PausedOwner),
        (true, Status::PausedRate, _) => Some(Skip::Rate),
        (true, Status::Invalid | Status::Unknown, _) => Some(Skip::Invalid),
        (true, Status::Ok, None) => {
            drop(conn);
            restatus(
                state,
                &server,
                id,
                "ok",
                "invalid",
                Some("It no longer passes the checks"),
            )
            .await?;
            record_on(
                state,
                id,
                now,
                Outcome::Skipped,
                &skipped(Skip::Invalid),
                false,
            )
            .await?;
            return Ok(RunOutcome::Done);
        }
        (true, Status::Ok, Some(_)) if rules.paused && !entry.locked() => Some(Skip::PausedAll),
        (true, Status::Ok, Some(_)) if !job.cause.sound() || job.cause.ids().contains(&id) => {
            Some(Skip::Loop)
        }
        (true, Status::Ok, Some(_)) => None,
    };
    if let Some(why) = skip {
        record(&mut conn, id, now, Outcome::Skipped, &skipped(why), false).await?;
        return Ok(RunOutcome::Done);
    }
    if let Some(slot) = sched::slot_of(job) {
        match sched::standing(&rules, id, slot, now) {
            Slot::Due => {}
            Slot::Stale => return Ok(RunOutcome::Done),
            Slot::Missed => {
                let detail = skipped(Skip::Missed);
                record(&mut conn, id, now, Outcome::Skipped, &detail, false).await?;
                return Ok(RunOutcome::Done);
            }
        }
    }
    let Some((body, compiled)) = entry.live() else {
        return Ok(RunOutcome::Done);
    };
    let standing = owner_of(&mut conn, &server, entry).await?;
    let owner = match standing {
        Ok(owner) => owner,
        Err(why) => {
            drop(conn);
            pause(state, &server, id, &why).await?;
            let detail = Detail {
                paused: Some(why),
                ..Detail::of(job)
            };
            record_on(state, id, now, Outcome::Paused, &detail, false).await?;
            return Ok(RunOutcome::Done);
        }
    };
    let Some(resume) = Resume::of(job, body, now) else {
        let detail = Detail {
            why: Some(Skip::Gone),
            ..Detail::of(job)
        };
        record(&mut conn, id, now, Outcome::Skipped, &detail, false).await?;
        return Ok(RunOutcome::Done);
    };
    let mut ev = match job.kind {
        Kind::Event => Some(event_of(job)),
        Kind::Schedule => Some(slot_event(job)),
        Kind::Undo
        | Kind::Finish
        | Kind::Onboarding
        | Kind::Personal
        | Kind::OwnerCheck
        | Kind::Fanout => None,
    };
    drop(conn);
    if let Some(Id::Num(channel)) = ev.as_ref().and_then(|e| e.channel.clone())
        && !member_views(&state.db, &server, channel, &owner.name).await?
    {
        let detail = Detail {
            why: Some(Skip::Unseen),
            ..Detail::of(job)
        };
        record_on(state, id, now, Outcome::Skipped, &detail, false).await?;
        return Ok(RunOutcome::Done);
    }
    let phase = Phase::of(job);
    let mut conn = state.db.acquire().await?;
    let verdict = match &mut ev {
        Some(ev) if resume.later || phase.decided() => {
            super::facts::load(&mut conn, state, &server, ev).await?;
            None
        }
        Some(ev) => {
            Some(Box::pin(evaluate(state, &mut conn, &server, id, body, compiled, ev)).await?)
        }
        None => None,
    };
    drop(conn);
    if let Some(v) = &verdict
        && !v.fires
    {
        let why = match (v.trigger, v.chain) {
            (false, _) => Skip::Trigger,
            (true, false) => Skip::Loop,
            (true, true) => Skip::Conditions,
        };
        let detail = Detail {
            why: Some(why),
            conditions: v.conditions.clone(),
            ..Detail::of(job)
        };
        record_on(state, id, now, Outcome::Skipped, &detail, false).await?;
        return Ok(RunOutcome::Done);
    }
    if body
        .actions
        .iter()
        .skip(resume.from)
        .any(|a| phase.runs(a) && budget::is_gathered(a.kind.name()))
        && !state.automations.take_card(
            &server,
            state.limits.automation_runs_per_minute as u32,
            state.clock.unix_ms(),
        )
    {
        return Ok(RunOutcome::Later(POST_WAIT));
    }
    if !resume.later
        && !matches!(phase, Phase::Queued | Phase::Join | Phase::Press)
        && let Some(metered) = Box::pin(metered(state, &server, job, body, now)).await?
    {
        return Ok(metered);
    }
    let caused = (!job.cause.ids().is_empty()).then(|| super::produce::answers(&job.payload));
    let acted = ev.as_ref().and_then(eval::acted).map(str::to_string);
    let answers = access::actor(compiled.fired, acted, caused);
    let run = Run {
        state,
        server: &server,
        automation: body,
        compiled,
        owner: &owner,
        acts: Acts {
            id,
            name: body.name.clone(),
            owner: owner.name.clone(),
            cards: Default::default(),
        },
        job,
        phase,
        ev: ev.as_ref(),
        at: now,
        chain: Chain {
            cause: job.cause.then(id),
            answers,
        },
        _on: &on,
    };
    let mut detail = Detail {
        conditions: verdict.map(|v| v.conditions).unwrap_or_default(),
        ..Detail::of(job)
    };
    let mut outcome = Outcome::Ok;
    for (i, action) in body.actions.iter().enumerate().skip(resume.from) {
        if !phase.runs(action) {
            continue;
        }
        if action.after > resume.waited {
            later(state, &server, id, job, action, &resume, now).await?;
            detail.later = Some(action.aid.clone());
            break;
        }
        let needs = validate::needs_of(&action.kind);
        if !needs.met_by(owner.bits) {
            let why = lacks(&owner, needs);
            pause(state, &server, id, &why).await?;
            detail.paused = Some(why);
            outcome = Outcome::Paused;
            break;
        }
        let acted = match run.views(&action.kind).await? {
            false => Acted::Skipped(Skip::Unseen),
            true => chain::within(run.chain.clone(), Box::pin(act(&run, i, action))).await,
        };
        let skipped = |why, target| Skipped {
            aid: action.aid.clone(),
            why,
            target,
        };
        match acted {
            Acted::Done => detail.done.push(action.aid.clone()),
            Acted::Skipped(why) => detail.skipped.push(skipped(why, None)),
            Acted::CantAct(target) => detail.skipped.push(skipped(Skip::CantAct, Some(target))),
            Acted::Failed(e) => detail.errors.push(e),
        }
    }
    if phase == Phase::Press {
        Box::pin(pressed(&run, &mut detail)).await;
    }
    if outcome == Outcome::Ok && detail.done.is_empty() && !detail.errors.is_empty() {
        outcome = Outcome::Failed;
    } else if outcome == Outcome::Ok
        && detail.done.is_empty()
        && detail.later.is_none()
        && !detail.skipped.is_empty()
    {
        outcome = Outcome::Skipped;
    }
    detail.cards = run
        .acts
        .cards
        .into_inner()
        .unwrap_or_else(|e| e.into_inner());
    record_on(state, id, now, outcome, &detail, true).await?;
    Ok(RunOutcome::Done)
}

/// Which actions of a guard a job runs: the guard decided in the send or join path, so the job
/// takes its decision and runs its queued actions (`Queued`, or `Join` for a join it refused),
/// or, once the message is stored, those that run after the post (`AfterPost`). A press on a
/// role button or menu of an automation's post runs none of its actions: it gives and takes the
/// roles the press decided (`Press`). A manager's Post panel runs only the panel's post (`Panel`).
/// Any other job runs every action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Run,
    Queued,
    Join,
    AfterPost,
    Press,
    Panel,
}

impl Phase {
    pub const QUEUED: &str = "queued";
    pub const JOIN: &str = "join";
    pub const AFTER_POST: &str = "after_post";
    pub const PRESS: &str = "press";
    pub const PANEL: &str = "panel";

    pub fn of(job: &Job) -> Phase {
        match job.payload.get("guard").and_then(|g| g.as_str()) {
            Some(Phase::QUEUED) => Phase::Queued,
            Some(Phase::JOIN) => Phase::Join,
            Some(Phase::AFTER_POST) => Phase::AfterPost,
            Some(Phase::PRESS) => Phase::Press,
            Some(Phase::PANEL) => Phase::Panel,
            _ => Phase::Run,
        }
    }

    /// Whether the guard decided already: the job doesn't evaluate the automation again.
    fn decided(self) -> bool {
        self != Phase::Run
    }

    fn runs(self, action: &Action) -> bool {
        match self {
            Phase::Run => true,
            Phase::Queued | Phase::Join => {
                !action.after_post && !matches!(action.kind, ActionKind::Block { .. })
            }
            Phase::AfterPost => action.after_post,
            Phase::Press => false,
            Phase::Panel => matches!(
                action.kind,
                ActionKind::PostPanel { .. } | ActionKind::PostGiveaway
            ),
        }
    }
}

/// Gives and takes the roles a press decided, each as the member's own pick, and records each
/// under the pressed component.
async fn pressed(run: &Run<'_>, detail: &mut Detail) {
    let cid = run.ev.and_then(|e| e.component.clone()).unwrap_or_default();
    let list = |key: &str| -> Vec<i64> {
        run.job
            .payload
            .get("press")
            .and_then(|p| p.get(key))
            .and_then(|l| l.as_array())
            .map(|l| l.iter().filter_map(|r| r.as_i64()).collect())
            .unwrap_or_default()
    };
    let changes = list("remove")
        .into_iter()
        .map(|r| (r, false))
        .chain(list("add").into_iter().map(|r| (r, true)));
    for (role, add) in changes {
        let acted = chain::within(run.chain.clone(), Box::pin(roles::press(run, role, add)))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string()));
        let skipped = |why, target| Skipped {
            aid: cid.clone(),
            why,
            target,
        };
        match acted {
            Acted::Done if !detail.done.contains(&cid) => detail.done.push(cid.clone()),
            Acted::Done => {}
            Acted::Skipped(why) => detail.skipped.push(skipped(why, None)),
            Acted::CantAct(target) => detail.skipped.push(skipped(Skip::CantAct, Some(target))),
            Acted::Failed(e) => detail.errors.push(e),
        }
    }
}

/// Where a run picks up: the first run of an event or a slot at its first action, or the job of
/// a delayed action at that action, `waited` seconds after the run began at `start`.
struct Resume {
    from: usize,
    start: i64,
    waited: u32,
    /// Whether this is the job of a delayed action: the automation fired already.
    later: bool,
}

impl Resume {
    /// `None` when the action the job waited for is gone from the automation.
    fn of(job: &Job, body: &Automation, now: i64) -> Option<Resume> {
        let Some(aid) = job.payload.get("from") else {
            return Some(Resume {
                from: 0,
                start: now,
                waited: 0,
                later: false,
            });
        };
        let from = body
            .actions
            .iter()
            .position(|a| Some(a.aid.as_str()) == aid.as_str())?;
        Some(Resume {
            from,
            start: job.payload.get("start")?.as_i64()?,
            waited: u32::try_from(job.payload.get("waited")?.as_u64()?).ok()?,
            later: true,
        })
    }
}

/// Queues the rest of a run from `action`, due `action.after` seconds after the run began (within
/// `AUTOMATION_DELAY_MAX_DAYS`), with the event, its cause chain and the member it answers to.
async fn later(
    state: &AppState,
    server: &str,
    id: i64,
    job: &Job,
    action: &Action,
    resume: &Resume,
    now: i64,
) -> sqlx::Result<bool> {
    let after = i64::from(action.after).min(state.limits.automation_delay_max_days * 86_400);
    let mut payload = job.payload.clone();
    payload["from"] = action.aid.clone().into();
    payload["start"] = resume.start.into();
    payload["waited"] = action.after.into();
    let dedupe = format!(
        "{id}:{}:after:{}",
        event_key(job).unwrap_or_else(|| job.id.to_string()),
        action.aid
    );
    let mut conn = state.db.acquire().await?;
    super::queue::insert(
        &mut conn,
        &NewJob {
            server: Some(server),
            username: job.username.as_deref(),
            automation: Some(id),
            kind: job.kind,
            payload: &payload,
            cause: &job.cause,
            due_at: resume.start + after,
            dedupe: Some(&dedupe),
        },
        now,
    )
    .await
}

/// How long a run of a posting automation waits for room in the server's bucket.
const POST_WAIT: i64 = 1;

pub const PAUSED_RATE: &str = "It posted too often";

/// A run of a posting automation against its own bucket and the server's: `None` when it runs
/// now. Past its own it is refused, and refused in each of five minutes in a row it pauses
/// itself; past the server's it waits.
async fn metered(
    state: &AppState,
    server: &str,
    job: &Job,
    body: &Automation,
    now: i64,
) -> sqlx::Result<Option<RunOutcome>> {
    let Some(id) = job.automation else {
        return Ok(None);
    };
    let kinds: Vec<&str> = body.actions.iter().map(|a| a.kind.name()).collect();
    if budget::kind_of(false, &kinds) != budget::Kind::Posting {
        return Ok(None);
    }
    let per_minute = u32::try_from(state.limits.automation_runs_per_minute).unwrap_or(u32::MAX);
    let pause = match state
        .automations
        .meter(server, id, per_minute, state.clock.unix_ms())
    {
        Metered::Run => return Ok(None),
        Metered::Wait => return Ok(Some(RunOutcome::Later(POST_WAIT))),
        Metered::Refused { pause } => pause,
    };
    let mut detail = Detail {
        why: Some(Skip::Rate),
        ..Detail::of(job)
    };
    let outcome = match pause {
        true => {
            restatus(state, server, id, "ok", "paused_rate", Some(PAUSED_RATE)).await?;
            state.automations.forget_meter(id);
            detail.paused = Some(PAUSED_RATE.into());
            Outcome::Paused
        }
        false => Outcome::Skipped,
    };
    record_on(state, id, now, outcome, &detail, false).await?;
    Ok(Some(RunOutcome::Done))
}

/// The event of an `event` job as its payload keeps it, with the job's cause chain.
fn event_of(job: &Job) -> eval::Event {
    let mut ev: eval::Event = job
        .payload
        .get("event")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    ev.cause = job.cause.ids().iter().map(|i| Id::Num(*i)).collect();
    ev
}

/// The event of a `schedule` job: its slot coming due, with the job's cause chain.
fn slot_event(job: &Job) -> eval::Event {
    eval::Event {
        kind: "schedule".into(),
        at: sched::at_of(job),
        cause: job.cause.ids().iter().map(|i| Id::Num(*i)).collect(),
        ..eval::Event::default()
    }
}

/// What the server brings to the evaluator: a draw of its random source, the wall clock of the
/// automation's time zone and the instance's profanity list.
pub(super) struct Here;

impl Env for Here {
    fn draw(&mut self) -> u8 {
        rand::random_range(0..100)
    }

    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)> {
        schedule::local(tz, at)
    }

    fn profane(&self, text: &str) -> bool {
        crate::api::is_profane(text, false)
    }
}

/// What `body` would do on `ev` in `server` for an owner `owner`, with nothing done or kept
/// (`dry::dry_run`): the sample's facts as `facts::load_sample` reads them, the owner's bits as
/// a member.
pub async fn dry_run(
    state: &AppState,
    server: &str,
    owner: &str,
    body: &Automation,
    compiled: &Compiled,
    mut ev: eval::Event,
) -> sqlx::Result<rchat_automation::dry::DryRun> {
    let mut conn = state.db.acquire().await?;
    super::facts::load_sample(&mut conn, server, &mut ev).await?;
    let bits = plain_member_perms_in(&mut conn, server, owner).await? as Mask;
    Ok(rchat_automation::dry::dry_run(
        &Id::Num(0),
        body,
        compiled,
        &ev,
        Here,
        bits,
    ))
}

/// Whether `ev` fires automation `id`, with its facts read as they are now (into `ev`) and the
/// detector windows of this copy.
async fn evaluate(
    state: &AppState,
    conn: &mut AnyConnection,
    server: &str,
    id: i64,
    body: &Automation,
    compiled: &Compiled,
    ev: &mut eval::Event,
) -> sqlx::Result<Verdict> {
    super::facts::load(conn, state, server, ev).await?;
    let mut counters = std::collections::BTreeMap::new();
    if let Some(member) = &ev.member
        && validate::flatten(&body.conditions)
            .iter()
            .any(|c| matches!(c, rchat_automation::model::Condition::Counter { .. }))
    {
        let rows = sqlx::query("SELECT name, value, window_hits FROM automation_counters WHERE server = $1 AND target = $2")
            .bind(server).bind(&member.name).fetch_all(&mut *conn).await?;
        for row in rows {
            let name: String = row.try_get(0)?;
            let hits: Vec<i64> =
                serde_json::from_str(&row.try_get::<String, _>(2)?).unwrap_or_default();
            let value = rchat_automation::counters::current(&name, row.try_get(1)?, &hits, ev.at);
            counters.insert((name, member.name.clone()), value);
        }
    }
    let mut windows = state.automations.windows();
    let mut detectors = Detectors {
        memory: &mut windows,
        scope: server,
        env: Here,
    };
    let mut stores = WithCounters {
        stores: &mut detectors,
        values: &counters,
    };
    Ok(eval::fires(&Id::Num(id), body, compiled, ev, &mut stores))
}

/// Pauses or resumes an automation by its owner's rights now. Only an automation paused for its
/// owner resumes; an invalid one stays as it is.
async fn owner_check(state: &AppState, job: &Job) -> sqlx::Result<RunOutcome> {
    let mut conn = state.db.acquire().await?;
    let Some((server, rules, id)) = entry_of(state, &mut conn, job).await? else {
        return Ok(RunOutcome::Done);
    };
    let Some(entry) = rules.get(id) else {
        return Ok(RunOutcome::Done);
    };
    let Some((body, _)) = &entry.rules else {
        return Ok(RunOutcome::Done);
    };
    let needs = validate::needs(body);
    let standing = owner_of(&mut conn, &server, entry).await?;
    drop(conn);
    match (entry.status, standing) {
        (Status::PausedOwner, Ok(owner)) if needs.met_by(owner.bits) => {
            restatus(state, &server, id, "paused_owner", "ok", None).await?;
        }
        (Status::Ok, Ok(owner)) if !needs.met_by(owner.bits) => {
            pause(state, &server, id, &lacks(&owner, needs)).await?;
        }
        (Status::Ok, Err(why)) => {
            pause(state, &server, id, &why).await?;
        }
        (
            Status::Ok
            | Status::PausedOwner
            | Status::PausedRate
            | Status::Invalid
            | Status::Unknown,
            _,
        ) => {}
    }
    Ok(RunOutcome::Done)
}

/// `finish`, `onboarding` and `personal` jobs: they run whatever the automation's status, owner
/// or Pause all say. None of their kinds is built yet; the run says so.
async fn kept(state: &AppState, job: &Job, now: i64) -> sqlx::Result<RunOutcome> {
    if let Some(id) = job.automation {
        let detail = Detail {
            why: Some(Skip::NotBuilt),
            ..Detail::of(job)
        };
        record_on(state, id, now, Outcome::Skipped, &detail, false).await?;
    }
    Ok(RunOutcome::Done)
}

/// One run of an automation as its owner, within the cause chain its actions pass on.
pub struct Run<'a> {
    pub state: &'a AppState,
    pub server: &'a str,
    pub automation: &'a Automation,
    pub compiled: &'a Compiled,
    pub owner: &'a Owner,
    pub acts: Acts,
    pub job: &'a Job,
    pub phase: Phase,
    /// The event with its facts as the run read them, for an event job.
    pub ev: Option<&'a eval::Event>,
    /// The database's time at the claim.
    pub at: i64,
    /// What every event the run's actions make carries: the cause chain with this automation,
    /// and the member the run answers to.
    pub chain: Chain,
    _on: &'a On<'a, Automations>,
}

impl Run<'_> {
    /// The undo of action `i`'s timed change, `seconds` after the run: it puts back `put`, with
    /// the run's cause chain and the member it answers to.
    pub(super) fn undo(&self, i: usize, put: Restore, seconds: i64) -> Undo {
        let record = Record {
            undo: put,
            aid: self
                .automation
                .actions
                .get(i)
                .map_or_else(String::new, |a| a.aid.clone()),
            automation: self.acts.id,
            name: self.acts.name.clone(),
            owner: self.acts.owner.clone(),
            answers: self.chain.answers.clone(),
        };
        Undo::new(
            self.server,
            self.acts.id,
            record,
            self.chain.cause.clone(),
            self.at + seconds,
        )
    }

    /// Whether the owner views the channel `kind` reads or acts in now (the event's for `Here`).
    async fn views(&self, kind: &ActionKind) -> sqlx::Result<bool> {
        let here = self.ev.and_then(|e| e.channel.clone());
        let channel = match validate::action_view(kind) {
            None => return Ok(true),
            Some(Place::Here) => here,
            Some(Place::Channel(id)) => Some(id),
        };
        match channel {
            Some(Id::Num(channel)) => {
                member_views(&self.state.db, self.server, channel, &self.owner.name).await
            }
            Some(Id::Str(_)) | None => Ok(false),
        }
    }
}

/// What one action came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Acted {
    Done,
    Skipped(Skip),
    /// The owner, or the member the run answers to, can't act on this member.
    CantAct(String),
    /// It failed; the run says why.
    Failed(String),
}

/// Carries out action `i` after its owner's authority was checked.
async fn act(run: &Run<'_>, i: usize, action: &Action) -> Acted {
    match &action.kind {
        ActionKind::Block { .. }
        | ActionKind::DeleteMessage
        | ActionKind::Timeout { .. }
        | ActionKind::Kick
        | ActionKind::Ban { .. }
        | ActionKind::Hold { .. }
        | ActionKind::Quarantine { .. }
        | ActionKind::StripRoles => Box::pin(moderation::act(run, i, &action.kind))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string())),
        ActionKind::AddRole { .. }
        | ActionKind::RemoveRole { .. }
        | ActionKind::ToggleRole { .. } => Box::pin(roles::act(run, i, &action.kind))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string())),
        ActionKind::Notify { .. }
        | ActionKind::Reply { .. }
        | ActionKind::SendMessage { .. }
        | ActionKind::React { .. }
        | ActionKind::StartThread { .. }
        | ActionKind::Pin
        | ActionKind::Log { .. }
        | ActionKind::Alert { .. }
        | ActionKind::Report { .. }
        | ActionKind::PostPanel { .. }
        | ActionKind::Repost
        | ActionKind::Sticky
        | ActionKind::OpenTicket => Box::pin(posts::act(run, i, &action.kind))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string())),
        ActionKind::LockChannel { .. }
        | ActionKind::UnlockChannel { .. }
        | ActionKind::Slowmode { .. }
        | ActionKind::RenameChannel { .. }
        | ActionKind::DeleteOlder { .. }
        | ActionKind::PauseJoins { .. }
        | ActionKind::RequireApproval { .. } => Box::pin(channels::act(run, i, &action.kind))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string())),
        ActionKind::CounterAdd { .. }
        | ActionKind::CounterSet { .. }
        | ActionKind::WebhookOut { .. }
        | ActionKind::CreateRoom
        | ActionKind::PostGiveaway => Box::pin(kits::act(run, action))
            .await
            .unwrap_or_else(|e| Acted::Failed(e.to_string())),
    }
}
