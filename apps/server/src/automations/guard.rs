//! Guards: the automations that run in the send and join paths. A message's guards decide before
//! it is stored, a join's right after the member row: the first guard that blocks answers the
//! sender with its rule message, and every guard that fired queues what it does besides
//! (punishments merged per automation, member and minute), before the answer. Verdicts are never
//! metered. Encrypted messages match no content condition.

use rchat_automation::eval::{self, Author, Content, Id, Member, Scanned};
use rchat_automation::guard::{self as rules, Fired, Guard, Verdict};
use rchat_automation::model::{ActionKind, Automation};
use rchat_automation::timing;
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};

use super::cache::{Rules, Status, guard_set};
use super::chain::{self, Chain};
use super::exec::{Here, Phase};
use super::queue::{self, Kind, NewJob};
use super::windows::{self, Windows};
use crate::api::ApiError;
use crate::api::access::member_views;
use crate::api::polls::PollReq;
use crate::api::text::Screened;
use crate::automations::changed;
use crate::db::{db_now, lock_server};
use crate::state::AppState;

/// Text a channel's guards let through: only `message` makes one, and only a `Text` made from
/// it reaches a server channel.
pub struct Passed {
    text: String,
    poll: Option<PollReq>,
    after: Option<After>,
    observed: bool,
}

impl Passed {
    /// The text and poll of a server with no guard switched on.
    fn plain(screened: Screened) -> Passed {
        let (text, poll) = screened.into_parts();
        Passed {
            text,
            poll,
            after: None,
            observed: false,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn into_parts(self) -> (String, Option<PollReq>, Option<After>, bool) {
        (self.text, self.poll, self.after, self.observed)
    }

    #[cfg(test)]
    pub(crate) fn fixture(text: &str) -> Passed {
        Passed {
            text: text.to_string(),
            poll: None,
            after: None,
            observed: false,
        }
    }
}

/// The guards that fired on a message with actions to run once it is stored.
pub struct After {
    server: String,
    ids: Vec<i64>,
    event: eval::Event,
    chain: Chain,
}

/// Who writes a message.
#[derive(Clone, Copy, Debug)]
pub enum Writer<'a> {
    Member(&'a str),
    Guest,
    Webhook,
    Automation(i64),
}

/// What a message holds besides its text.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub reply: bool,
    pub thread: bool,
    pub poll: bool,
    pub attachments: u32,
    /// Encrypted end to end: its text is not read.
    pub encrypted: bool,
    /// `everyone`, `here` and `r<role id>`, as `messages.group_mentions` keeps them.
    pub groups: Vec<String>,
}

/// A message on its way into a channel of a server.
pub struct Sent<'a> {
    pub server: &'a str,
    pub channel: i64,
    pub writer: Writer<'a>,
    pub shape: Shape,
    /// The message an edit changes.
    pub edit: Option<i64>,
}

const SLOW: &str = "Its patterns are too slow";
const OVER: &str = "It no longer fits the server's limits";
const UNREAD: &str = "It no longer passes the checks";

/// Runs the guards of `sent`'s server on everything `screened` shows: its text, its poll and
/// its other words. A guard that blocks answers 400 with its rule message; the actions of every
/// guard that fired are queued first.
pub async fn message(
    state: &AppState,
    sent: Sent<'_>,
    screened: Screened,
) -> Result<Passed, ApiError> {
    if !state.automations.cache.has_guards(sent.server) {
        return Ok(Passed::plain(screened));
    }
    let caps = state.limits.automation_caps();
    let mut conn = state.db.acquire().await?;
    let Some(rules) = state
        .automations
        .cache
        .rules(&mut conn, &caps, sent.server)
        .await?
    else {
        return Ok(Passed::plain(screened));
    };
    drop(conn);
    upkeep(state, sent.server, &rules).await?;
    let guards = rules.guards("message_sent");
    if guards.is_empty() {
        return Ok(Passed::plain(screened));
    }
    let text = screened.read().into_owned();
    let chain = chain::current();
    let mut ev = eval::Event {
        kind: match sent.edit {
            Some(_) => "message_edited",
            None => "message_sent",
        }
        .into(),
        at: state.clock.unix(),
        channel: Some(Id::Num(sent.channel)),
        author: match sent.writer {
            Writer::Member(_) => Author::Member,
            Writer::Guest => Author::Guest,
            Writer::Webhook => Author::Webhook,
            Writer::Automation(id) => Author::Automation { id: Id::Num(id) },
        },
        cause: chain.cause.ids().iter().map(|id| Id::Num(*id)).collect(),
        member: match sent.writer {
            Writer::Member(name) => Some(Member {
                name: name.to_string(),
                ..Member::default()
            }),
            Writer::Guest | Writer::Webhook | Writer::Automation(_) => None,
        },
        ..eval::Event::default()
    };
    let mut conn = state.db.acquire().await?;
    super::facts::load(&mut conn, state, sent.server, &mut ev).await?;
    let Shape {
        reply,
        thread,
        poll,
        attachments,
        encrypted,
        groups,
    } = sent.shape;
    let mut mentions = match encrypted {
        true => Vec::new(),
        false => super::facts::mentioned(&mut conn, sent.server, &text).await?,
    };
    drop(conn);
    mentions.extend(groups);
    ev.message = sent.edit.map(Id::Num);
    ev.content = Some(Content {
        text: (!encrypted).then(|| text.clone()),
        encrypted,
        mentions,
        attachments,
        poll,
        reply,
        thread,
        ..Content::default()
    });
    let observed = ev.kind == "message_sent" && ev.author == Author::Member;
    let longest = windows::longest(guards.iter().map(|(_, a, _)| *a));
    let seen = match (observed, longest, &state.bus, sent.writer) {
        (true, 1.., Some(bus), Writer::Member(member)) => {
            let shared = windows::Sent {
                server: sent.server,
                member,
                channel: sent.channel,
                text: (!encrypted).then_some(text.as_str()),
                at: ev.at,
            };
            windows::shared(&bus.shared(), &shared, longest).await
        }
        (_, _, _, _) => None,
    };
    if observed {
        state.automations.observe(sent.server, &ev);
    }
    let scanned = match (&rules.guards, encrypted) {
        (Some(set), false) => Some(Scanned::of(&set.scan(&text))),
        (_, _) => None,
    };
    let verdict = decide(
        state,
        &guards,
        &ev,
        scanned.as_ref(),
        seen.as_ref(),
        sent.server,
    );
    let verdict = owners_view(state, &rules, sent.server, sent.channel, verdict).await?;
    queue_fired(state, sent.server, &ev, &verdict, &chain, &rules).await?;
    if !verdict.allow {
        Box::pin(report_blocks(
            state,
            sent.server,
            &rules,
            &verdict,
            &ev,
            &chain,
        ))
        .await;
        return Err(ApiError::blocked(verdict.rule_message));
    }
    let ids: Vec<i64> = verdict
        .fired
        .iter()
        .filter(|f| !f.after_post.is_empty())
        .filter_map(|f| number(&f.id))
        .collect();
    let after = (!ids.is_empty()).then(|| After {
        server: sent.server.to_string(),
        ids,
        event: stored(&ev),
        chain: chain.clone(),
    });
    let (text, poll) = screened.into_parts();
    Ok(Passed {
        text,
        poll,
        after,
        observed,
    })
}

fn number(id: &Id) -> Option<i64> {
    match id {
        Id::Num(n) => Some(*n),
        Id::Str(_) => None,
    }
}

/// The event as a job keeps it: never the message's text.
fn stored(ev: &eval::Event) -> eval::Event {
    let mut ev = ev.clone();
    if let Some(c) = &mut ev.content {
        c.text = None;
    }
    ev
}

/// The verdict of `guards` on `ev`, with the windows of the shared store when Redis answered
/// (`seen`) and this copy's otherwise.
fn decide(
    state: &AppState,
    guards: &[(i64, &Automation, &rchat_automation::validate::Compiled)],
    ev: &eval::Event,
    scanned: Option<&Scanned>,
    seen: Option<&windows::Seen>,
    server: &str,
) -> Verdict {
    let ids: Vec<Id> = guards.iter().map(|(id, _, _)| Id::Num(*id)).collect();
    let list: Vec<Guard<'_>> = guards
        .iter()
        .zip(&ids)
        .map(|((_, automation, compiled), id)| Guard {
            id,
            automation,
            compiled,
        })
        .collect();
    let mut memory = state.automations.windows();
    let mut stores = Windows {
        memory: &mut memory,
        scope: server,
        seen,
        env: Here,
    };
    rules::verdict(&list, ev, scanned, &mut stores)
}

/// The verdict with only the guards whose owners view `channel`: a guard never reads or acts
/// where its owner can't, and blocks only where its owner has Manage messages.
async fn owners_view(
    state: &AppState,
    rules: &Rules,
    server: &str,
    channel: i64,
    verdict: Verdict,
) -> Result<Verdict, ApiError> {
    let mut kept: Vec<Fired> = Vec::new();
    for mut fired in verdict.fired {
        let owner = number(&fired.id)
            .and_then(|id| rules.get(id))
            .and_then(|e| e.owner.clone());
        let Some(owner) = owner else {
            continue;
        };
        if !member_views(&state.db, server, channel, &owner).await? {
            continue;
        }
        if fired.blocks {
            let user = crate::db::get_user(&state.db, &owner).await?;
            fired.blocks = match user {
                Some(user) => {
                    super::exec::moderates(&state.db, &user.plain(), server, channel).await?
                }
                None => false,
            };
        }
        kept.push(fired);
    }
    let blocker = kept.iter().find(|f| f.blocks).and_then(|f| number(&f.id));
    let rule_message = blocker
        .and_then(|id| rules.get(id))
        .and_then(|e| e.rules.as_ref())
        .and_then(|(a, _)| {
            a.actions.iter().find_map(|x| match &x.kind {
                ActionKind::Block { message, .. } if !x.after_post => Some(message.as_str()),
                _ => None,
            })
        })
        .and_then(rules::rule_message);
    Ok(Verdict {
        allow: blocker.is_none(),
        rule_message,
        fired: kept,
    })
}

/// File the attempted text here. The queued event deliberately contains no text,
/// and a failure to file must never let a blocked message through.
async fn report_blocks(
    state: &AppState,
    server: &str,
    rules: &Rules,
    verdict: &Verdict,
    event: &eval::Event,
    chain: &Chain,
) {
    use crate::api::reports::{self, Automated, Trigger};
    let (Some(member), Some(Id::Num(channel)), Some(text)) = (
        &event.member,
        &event.channel,
        event.content.as_ref().and_then(|c| c.text.as_deref()),
    ) else {
        return;
    };
    let name = member.name.as_str();
    for fired in verdict.fired.iter().filter(|f| f.blocks) {
        let Some(entry) = number(&fired.id).and_then(|id| rules.get(id)) else {
            continue;
        };
        let Some((body, _)) = entry.live() else {
            continue;
        };
        if !body
            .actions
            .iter()
            .any(|a| !a.after_post && matches!(a.kind, ActionKind::Block { report: true, .. }))
        {
            continue;
        }
        let Some(by) = super::exec::Acts::blocking(entry) else {
            continue;
        };
        let report = Automated {
            by: &by,
            server,
            channel: Some(*channel),
            target: Trigger::Member {
                name,
                blocked: Some(text),
            },
            event_at: event.at,
            entry: super::produce::nonce(),
            effect: None,
            reason: "",
            note: "",
        };
        let cause = Chain {
            cause: chain.cause.then(by.id()),
            answers: Some(name.to_string()),
        };
        if let Err(error) = chain::within(cause, reports::automated(state, report)).await
            && error.failed()
        {
            tracing::warn!(
                automation = by.id(),
                "Could not file a blocked message report"
            );
        }
    }
}

fn acts_on_member(kind: &ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Timeout { .. }
            | ActionKind::Kick
            | ActionKind::Ban { .. }
            | ActionKind::Hold { .. }
            | ActionKind::Quarantine { .. }
            | ActionKind::StripRoles
    )
}

/// A guard with a card needs every entry. Punishments have their own per-target effect keys.
async fn queue_fired(
    state: &AppState,
    server: &str,
    ev: &eval::Event,
    verdict: &Verdict,
    chain: &Chain,
    rules: &Rules,
) -> sqlx::Result<()> {
    let member = ev.member.as_ref().map(|m| m.name.as_str());
    let mut conn = state.db.acquire().await?;
    let now = db_now(&mut conn).await?;
    let mut queued = false;
    for fired in &verdict.fired {
        let Some(id) = number(&fired.id) else {
            continue;
        };
        let Some((body, _)) = rules.get(id).and_then(|e| e.rules.as_ref()) else {
            continue;
        };
        let runs = body
            .actions
            .iter()
            .filter(|a| fired.queued.contains(&a.aid))
            .any(|a| member.is_some() || !acts_on_member(&a.kind));
        if !runs {
            continue;
        }
        let minute = ev.at.div_euclid(60);
        let key = match (member, &ev.channel) {
            (Some(m), _) => format!("guard:{m}:{minute}"),
            (None, Some(Id::Num(channel))) => format!("guard:#{channel}:{minute}"),
            (None, Some(Id::Str(_)) | None) => format!("guard:#:{minute}"),
        };
        let key = if body.actions.iter().any(|a| {
            fired.queued.contains(&a.aid) && rchat_automation::budget::is_gathered(a.kind.name())
        }) {
            format!("guard:{}", super::produce::nonce())
        } else {
            key
        };
        let payload = payload(&key, ev, Phase::QUEUED, chain);
        let dedupe = format!("{id}:{key}");
        queued |= queue::insert(
            &mut conn,
            &NewJob {
                server: Some(server),
                username: member,
                automation: Some(id),
                kind: Kind::Event,
                payload: &payload,
                cause: &chain.cause,
                due_at: now,
                dedupe: Some(&dedupe),
            },
            now,
        )
        .await?;
    }
    if queued {
        state.automations.wake();
    }
    Ok(())
}

fn payload(key: &str, ev: &eval::Event, phase: &str, chain: &Chain) -> Value {
    let mut v = json!({"key": key, "event": stored(ev), "guard": phase});
    if chain.caused() {
        v["answers"] = json!(chain.answers);
    }
    v
}

/// Queues, on the message's transaction, the actions the guards that fired run once it is
/// stored, with its id.
pub async fn after_post(conn: &mut AnyConnection, after: &After, message: i64) -> sqlx::Result<()> {
    let now = db_now(&mut *conn).await?;
    let mut ev = after.event.clone();
    ev.message = Some(Id::Num(message));
    let key = format!("{}:{message}", ev.kind);
    let payload = payload(&key, &ev, Phase::AFTER_POST, &after.chain);
    let member = ev.member.as_ref().map(|m| m.name.as_str());
    for id in &after.ids {
        let dedupe = format!("{id}:{key}:after");
        queue::insert(
            &mut *conn,
            &NewJob {
                server: Some(&after.server),
                username: member,
                automation: Some(*id),
                kind: Kind::Event,
                payload: &payload,
                cause: &after.chain.cause,
                due_at: now,
                dedupe: Some(&dedupe),
            },
            now,
        )
        .await?;
    }
    Ok(())
}

/// What a join's guards decided: nothing, or that the membership ends, with the jobs of their
/// actions to run before the answer.
pub enum Joined {
    Stays,
    Ends { banned: bool, jobs: Vec<i64> },
}

/// Runs the join guards of `server` on `username`'s join, on the join's transaction, right after
/// the member row: the actions of every guard that fired are queued there. The membership ends
/// when one of them kicks or bans.
pub async fn join(
    state: &AppState,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    via: &str,
) -> Result<Joined, ApiError> {
    if !state.automations.cache.has_guards(server) {
        return Ok(Joined::Stays);
    }
    let caps = state.limits.automation_caps();
    let Some(rules) = state.automations.cache.rules(conn, &caps, server).await? else {
        return Ok(Joined::Stays);
    };
    let guards = rules.guards("member_joined");
    if guards.is_empty() {
        return Ok(Joined::Stays);
    }
    let chain = chain::current();
    let mut ev = eval::Event {
        kind: "member_joined".into(),
        at: state.clock.unix(),
        member: Some(Member {
            name: username.to_string(),
            ..Member::default()
        }),
        via: Some(via.to_string()),
        cause: chain.cause.ids().iter().map(|id| Id::Num(*id)).collect(),
        ..eval::Event::default()
    };
    super::facts::load(conn, state, server, &mut ev).await?;
    let verdict = decide(state, &guards, &ev, None, None, server);
    let now = db_now(&mut *conn).await?;
    let (mut ends, mut banned, mut jobs) = (false, false, Vec::new());
    for fired in &verdict.fired {
        let Some(id) = number(&fired.id) else {
            continue;
        };
        let Some((body, _)) = rules.get(id).and_then(|e| e.rules.as_ref()) else {
            continue;
        };
        for a in body
            .actions
            .iter()
            .filter(|a| fired.queued.contains(&a.aid))
        {
            ends |= matches!(a.kind, ActionKind::Kick | ActionKind::Ban { .. });
            banned |= matches!(a.kind, ActionKind::Ban { .. });
        }
        if fired.queued.is_empty() {
            continue;
        }
        let key = format!("guard:join:{username}:{}", super::produce::nonce());
        let payload = payload(&key, &ev, Phase::JOIN, &chain);
        let dedupe = format!("{id}:{key}");
        let job = queue::insert_id(
            &mut *conn,
            &NewJob {
                server: Some(server),
                username: Some(username),
                automation: Some(id),
                kind: Kind::Event,
                payload: &payload,
                cause: &chain.cause,
                due_at: now,
                dedupe: Some(&dedupe),
            },
            now,
        )
        .await?;
        jobs.extend(job);
    }
    Ok(match ends {
        true => Joined::Ends { banned, jobs },
        false => Joined::Stays,
    })
}

/// Runs the jobs of a join its guards ended, before the request answers, and the answer the
/// person gets on their next try.
pub async fn refused(state: &AppState, banned: bool, jobs: &[i64]) -> ApiError {
    if let Err(e) = Box::pin(queue::run_now(state, jobs)).await {
        tracing::warn!("running the guards of a join failed: {e}");
    }
    match banned {
        true => ApiError::locked_by(crate::api::access::BANNED, "ban", None),
        false => ApiError::blocked_join(),
    }
}

/// The upkeep of a server's guards on their way: a guard the rules refuse now, or one past the
/// server's limits, is marked invalid once and its managers are told, while sends go on without
/// it. After the shared rules change, the guard set is timed again, once per copy, in the
/// background; a set over the budget has its guards with content conditions marked invalid.
async fn upkeep(state: &AppState, server: &str, rules: &Rules) -> sqlx::Result<()> {
    for e in &rules.automations {
        let unread = e.guard && e.enabled && e.status == Status::Ok && e.rules.is_none();
        if unread {
            invalid(state, server, &[e.id], UNREAD).await?;
        }
    }
    if !rules.over.is_empty() {
        invalid(state, server, &rules.over, OVER).await?;
    }
    let timed = rules.timed_with.as_deref() == Some(timing::VERSION);
    if !timed && state.automations.retime(server, rules.version) {
        let (state, server) = (state.clone(), server.to_string());
        tokio::spawn(async move {
            if let Err(e) = retime(&state, &server).await {
                tracing::warn!("timing the guards of a server again failed: {e}");
            }
        });
    }
    Ok(())
}

/// Marks automations `ids` of `server` that are `ok` invalid, saying `why`, and tells every copy.
async fn invalid(state: &AppState, server: &str, ids: &[i64], why: &str) -> sqlx::Result<()> {
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let mut moved = 0;
    for id in ids {
        moved += sqlx::query("UPDATE automations SET status = 'invalid', status_detail = $1 WHERE id = $2 AND server = $3 AND status = 'ok'")
            .bind(why)
            .bind(id)
            .bind(server)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    }
    let version = match moved {
        0 => None,
        _ => Some(bump(&mut tx, server).await?),
    };
    tx.commit().await?;
    if let Some(version) = version {
        changed(state, server, version);
    }
    Ok(())
}

async fn bump(conn: &mut AnyConnection, server: &str) -> sqlx::Result<i64> {
    sqlx::query("UPDATE servers SET automations_version = automations_version + 1 WHERE name = $1 RETURNING automations_version")
        .bind(server)
        .fetch_one(conn)
        .await?
        .try_get(0)
}

/// The guards of `server` that are switched on and pass the rules, by id, with the automation
/// at `id` replaced by `with` (or added): the set a save would leave.
async fn guards_after(
    conn: &mut AnyConnection,
    caps: &rchat_automation::validate::Caps,
    server: &str,
    with: Option<(Option<i64>, &Automation)>,
) -> sqlx::Result<Vec<(i64, Automation)>> {
    let rows = sqlx::query("SELECT id, body FROM automations WHERE server = $1 AND guard <> 0 AND enabled <> 0 AND status = 'ok' ORDER BY id")
        .bind(server)
        .fetch_all(&mut *conn)
        .await?;
    let mut out: Vec<(i64, Automation)> = Vec::new();
    for r in &rows {
        let id: i64 = r.try_get(0)?;
        if with.as_ref().is_some_and(|(at, _)| *at == Some(id)) {
            continue;
        }
        let body: Option<Automation> = serde_json::from_str(&r.try_get::<String, _>(1)?).ok();
        if let Some(body) = body.filter(|b| rchat_automation::validate::validate(b, caps).is_ok()) {
            out.push((id, body));
        }
    }
    if let Some((at, body)) = with
        && body.enabled
        && body.trigger.is_guard()
    {
        out.push((at.unwrap_or(i64::MAX), body.clone()));
        out.sort_by_key(|(id, _)| *id);
    }
    Ok(out)
}

/// Times the guard set `guards` would make: `Err` is the refusal of a set over the server's
/// limits or the timing budget.
fn time_set(
    state: &AppState,
    caps: &rchat_automation::validate::Caps,
    guards: &[(i64, Automation)],
) -> Result<(), ApiError> {
    let pairs: Vec<(Id, &Automation)> = guards.iter().map(|(id, a)| (Id::Num(*id), a)).collect();
    let set = rchat_automation::validate::GuardSet::of(&pairs, caps).map_err(|problems| {
        let problems = problems
            .into_iter()
            .map(|p| crate::api::error::Problem {
                path: p.path,
                reason: serde_json::to_value(p.reason)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
            })
            .collect();
        ApiError::problems("Fix the problems in the automation", "body", problems)
    })?;
    if set.keyword_entries() == 0 && set.patterns().is_empty() {
        return Ok(());
    }
    let timed = state
        .automations
        .time(&set, f64::from(caps.guard_p99_us.max(1)));
    match timed.ok {
        true => Ok(()),
        false => Err(ApiError::too_slow("body", timed.slowest)),
    }
}

/// The check of a save that leaves `body` at `id` (`None` for a new automation): the server's
/// whole new guard set within its limits and the timing budget. Saves that switch no guard on
/// pass at once.
pub async fn check_save(
    state: &AppState,
    server: &str,
    id: Option<i64>,
    body: &Automation,
) -> Result<(), ApiError> {
    if !(body.enabled && body.trigger.is_guard()) {
        return Ok(());
    }
    let caps = state.limits.automation_caps();
    let mut conn = state.db.acquire().await?;
    let guards = guards_after(&mut conn, &caps, server, Some((id, body))).await?;
    drop(conn);
    let (state2, caps2) = (state.clone(), caps.clone());
    tokio::task::spawn_blocking(move || time_set(&state2, &caps2, &guards))
        .await
        .map_err(ApiError::internal)?
}

/// Records on the save's transaction that `server`'s guards were timed with these rules.
pub async fn timed(conn: &mut AnyConnection, server: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE servers SET guards_timed_with = $1 WHERE name = $2")
        .bind(timing::VERSION)
        .bind(server)
        .execute(conn)
        .await?;
    Ok(())
}

/// Times `server`'s guard set again with these rules: a set over the budget has its guards with
/// keyword or pattern conditions marked invalid. Records the version either way.
pub(crate) async fn retime(state: &AppState, server: &str) -> sqlx::Result<()> {
    let caps = state.limits.automation_caps();
    let mut conn = state.db.acquire().await?;
    let guards = guards_after(&mut conn, &caps, server, None).await?;
    drop(conn);
    let live: Vec<(i64, &Automation)> = guards.iter().map(|(id, a)| (*id, a)).collect();
    let (set, _) = guard_set(&live, &caps);
    let slow = match set {
        Some(set) => {
            let (state2, budget) = (state.clone(), f64::from(caps.guard_p99_us.max(1)));
            let timed = tokio::task::spawn_blocking(move || state2.automations.time(&set, budget))
                .await
                .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
            !timed.ok
        }
        None => false,
    };
    if slow {
        let pairs: Vec<(Id, &Automation)> =
            guards.iter().map(|(id, a)| (Id::Num(*id), a)).collect();
        let content: Vec<i64> = guards
            .iter()
            .zip(&pairs)
            .filter(|(_, pair)| {
                rchat_automation::validate::GuardSet::of(std::slice::from_ref(*pair), &caps)
                    .is_ok_and(|s| s.keyword_entries() > 0 || !s.patterns().is_empty())
            })
            .map(|((id, _), _)| *id)
            .collect();
        invalid(state, server, &content, SLOW).await?;
    }
    let mut conn = state.db.acquire().await?;
    timed(&mut conn, server).await
}
