//! Producers queue a job for each automation an event fires, on the transaction of the change
//! itself, so no event is lost and each job carries what its trigger promises.

use rchat_automation::eval::{self, Author, Id, Member};
use rchat_automation::model::{ActionKind, RoleRef, Trigger};
use serde::Serialize;
use serde_json::Value;
use sqlx::{AnyConnection, Row};

use super::chain::{self, Chain};
use super::exec::{Detail, Outcome, Skip, record};
use super::queue::{self, Cause, Kind, NewJob};
use crate::db::db_now;
use crate::state::AppState;

/// Where a channel event happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Spot {
    pub channel: i64,
    pub category: Option<i64>,
}

/// One event of a server: the shared rules' event with what is known at the change, and the key
/// that names it among the events of its kind.
#[derive(Clone, Debug)]
pub struct Event {
    pub kind: &'static str,
    pub key: String,
    pub ev: eval::Event,
    /// The text of an edited or deleted message as it was: stored only for an automation that
    /// logs the text of the channel's messages.
    pub old: Option<String>,
    /// The text of a message sent, for the detector windows: never stored with the job.
    pub text: Option<String>,
    /// The message's guards took it into the detector windows already.
    pub observed: bool,
}

impl Event {
    pub fn new(kind: &'static str, key: impl Into<String>) -> Event {
        Event {
            kind,
            key: key.into(),
            ev: eval::Event {
                kind: kind.to_string(),
                ..eval::Event::default()
            },
            old: None,
            text: None,
            observed: false,
        }
    }

    pub fn at(mut self, spot: Spot) -> Event {
        self.ev.channel = Some(Id::Num(spot.channel));
        self.ev.category = spot.category.map(Id::Num);
        self
    }

    /// The member it is about.
    pub fn about(mut self, member: impl Into<String>) -> Event {
        self.ev.member = Some(Member {
            name: member.into(),
            ..Member::default()
        });
        self
    }

    pub fn with(mut self, f: impl FnOnce(&mut eval::Event)) -> Event {
        f(&mut self.ev);
        self
    }

    /// Builds the event emitted when a named counter reaches a threshold.
    pub fn counter_reached(mut self, name: impl Into<String>, before: i64, value: i64) -> Event {
        self.ev.counter = Some(name.into());
        self.ev.counter_before = Some(before);
        self.ev.counter_value = Some(value);
        self
    }

    /// The event's key: its kind and its own key.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.key)
    }

    fn member(&self) -> Option<&str> {
        self.ev.member.as_ref().map(|m| m.name.as_str())
    }

    fn payload(&self, old: bool, chain: &Chain) -> Value {
        let mut v = serde_json::json!({"key": self.key(), "event": self.ev});
        if let (true, Some(text)) = (old, &self.old) {
            v["old"] = Value::String(text.clone());
        }
        if chain.caused() {
            v["answers"] = serde_json::json!(chain.answers);
        }
        v
    }

    /// The event as the detector windows observe it: with the text of a message sent.
    fn seen(&self) -> eval::Event {
        let mut ev = self.ev.clone();
        if let Some(text) = &self.text {
            ev.content.get_or_insert_with(Default::default).text = Some(text.clone());
        }
        ev
    }
}

/// What an event came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Produced {
    /// The automations a job was queued for, in id order.
    pub queued: Vec<i64>,
    /// The automations past `AUTOMATION_JOBS_PER_EVENT`, each with a skipped run.
    pub capped: Vec<i64>,
    /// The automations whose job didn't fit under `AUTOMATION_JOBS_PER_SERVER`, each with a
    /// skipped run.
    pub dropped: Vec<i64>,
}

/// Queues, on the change's transaction, a job for each automation of `server` that `ev` fires:
/// switched on, `ok` and valid, not a guard (guards run in the send and join paths), its trigger
/// taking the event (`eval::triggered`), the cause chain and an automation's post letting it
/// (`eval::chained`), and running under Pause all only when locked. Past
/// `AUTOMATION_JOBS_PER_EVENT` the rest, in id order, are recorded as skipped; past
/// `AUTOMATION_JOBS_PER_SERVER` queued event jobs, new ones are dropped. A replayed event whose
/// jobs ran within a day queues nothing. A message sent and a join are observed by the detector
/// windows of this copy first. The event carries the cause chain of the action that made it.
pub async fn event(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    ev: &Event,
) -> sqlx::Result<Produced> {
    let chain = chain::current();
    let cause = &chain.cause;
    let mut out = Produced::default();
    let caps = state.limits.automation_caps();
    let Some(rules) = state.automations.cache.rules(conn, &caps, server).await? else {
        return Ok(out);
    };
    // Detector windows and send guards run synchronously. Queued jobs can keep a
    // snapshot or repost it after the lifetime of the message.
    if let Some(Id::Num(id)) = ev.ev.message.as_ref()
        && sqlx::query("SELECT 1 FROM messages WHERE id = $1 AND expires_at IS NOT NULL")
            .bind(*id)
            .fetch_optional(&mut *conn)
            .await?
            .is_some()
    {
        return Ok(out);
    }
    let now = db_now(&mut *conn).await?;
    let mut ev = ev.clone();
    if ev.ev.at == 0 {
        ev.ev.at = now;
    }
    ev.ev.cause = cause.ids().iter().map(|id| Id::Num(*id)).collect();
    if !ev.observed {
        state.automations.observe(server, &ev.seen());
    }
    let fired: Vec<(i64, &rchat_automation::model::Automation)> = rules
        .automations
        .iter()
        .filter(|e| !rules.paused || e.locked())
        .filter_map(|e| e.live().map(|(a, c)| (e.id, a, c)))
        .filter(|(id, a, c)| {
            !c.guard
                && eval::triggered(&a.trigger, &ev.ev)
                && eval::chained(
                    &Id::Num(*id),
                    a.options.react_to_automations,
                    &ev.ev.author,
                    &ev.ev.cause,
                )
        })
        .map(|(id, a, _)| (id, a))
        .collect();
    if fired.is_empty() {
        return Ok(out);
    }
    let old = ev.ev.channel.as_ref().is_some_and(|channel| {
        fired
            .iter()
            .any(|(_, a)| eval::keeps_text(a, ev.kind, channel))
    });
    let per_event = usize::try_from(state.limits.automation_jobs_per_event).unwrap_or(usize::MAX);
    let queued: i64 =
        sqlx::query("SELECT COUNT(*) FROM automation_jobs WHERE server = $1 AND kind = 'event'")
            .bind(server)
            .fetch_one(&mut *conn)
            .await?
            .try_get(0)?;
    let mut room = (state.limits.automation_jobs_per_server - queued).max(0);
    let payload = ev.payload(old, &chain);
    let key = ev.key();
    let mut held: Option<Vec<i64>> = None;
    for (i, (id, a)) in fired.into_iter().enumerate() {
        let skipped = |why| Detail {
            job: Kind::Event.name(),
            event: Some(key.clone()),
            why: Some(why),
            ..Detail::default()
        };
        if i >= per_event {
            record(
                conn,
                id,
                now,
                Outcome::Skipped,
                &skipped(Skip::EventCap),
                false,
            )
            .await?;
            out.capped.push(id);
            continue;
        }
        if room == 0 {
            record(
                conn,
                id,
                now,
                Outcome::Skipped,
                &skipped(Skip::QueueFull),
                false,
            )
            .await?;
            out.dropped.push(id);
            continue;
        }
        let dedupe = format!("{id}:{key}");
        let toggled = match (ev.member(), toggles(a)) {
            (Some(member), list) if !list.is_empty() => {
                let held = match &mut held {
                    Some(held) => held,
                    None => held.insert(roles_of(conn, server, member).await?),
                };
                let mut with = payload.clone();
                with["toggles"] = list
                    .into_iter()
                    .map(|(aid, role)| (aid, Value::Bool(!held.contains(&role))))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
                Some(with)
            }
            (_, _) => None,
        };
        let job = NewJob {
            server: Some(server),
            username: ev.member(),
            automation: Some(id),
            kind: Kind::Event,
            payload: toggled.as_ref().unwrap_or(&payload),
            cause,
            due_at: now,
            dedupe: Some(&dedupe),
        };
        if queue::insert(conn, &job, now).await? {
            room -= 1;
            out.queued.push(id);
        }
    }
    Ok(out)
}

/// The `toggle_role` actions of `a` that name a role, by `aid`: each is resolved to add or
/// remove when its job is made, from the roles the member holds then, so a run again never flips
/// it back.
fn toggles(a: &rchat_automation::model::Automation) -> Vec<(String, i64)> {
    a.actions
        .iter()
        .filter_map(|action| match &action.kind {
            ActionKind::ToggleRole {
                role: RoleRef::Id(Id::Num(role)),
            } => Some((action.aid.clone(), *role)),
            _ => None,
        })
        .collect()
}

async fn roles_of(conn: &mut AnyConnection, server: &str, member: &str) -> sqlx::Result<Vec<i64>> {
    sqlx::query("SELECT role_id FROM user_roles WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(member)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect()
}

/// `event` when an automation of `server` listens to `kind`: nothing else is read or built for
/// a server without one.
pub async fn when(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    kind: &'static str,
    ev: impl FnOnce() -> Event,
) -> sqlx::Result<()> {
    if state.automations.cache.wants(server, kind) {
        event(conn, state, server, &ev()).await?;
    }
    Ok(())
}

/// `event` for something that happened in a channel: its server and category are read only when
/// some server of the instance listens to `kind`.
pub async fn in_channel(
    conn: &mut AnyConnection,
    state: &AppState,
    channel: i64,
    kind: &'static str,
    ev: impl FnOnce(Spot) -> Event,
) -> sqlx::Result<()> {
    if !state.automations.cache.any(kind) {
        return Ok(());
    }
    let Some(row) = sqlx::query("SELECT server, category_id FROM channels WHERE id = $1")
        .bind(channel)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(());
    };
    let server: String = row.try_get(0)?;
    if !state.automations.cache.wants(&server, kind) {
        return Ok(());
    }
    let spot = Spot {
        channel,
        category: row.try_get(1)?,
    };
    event(conn, state, &server, &ev(spot)).await?;
    Ok(())
}

/// A message posted in a channel: by a member (`text` is what the detector windows see, `None`
/// for an end-to-end encrypted one; `observed` when its guards took it into them already), a
/// webhook or an automation.
#[allow(clippy::too_many_arguments)]
pub async fn message_sent(
    conn: &mut AnyConnection,
    state: &AppState,
    channel: i64,
    id: i64,
    author: &str,
    webhook: bool,
    text: Option<&str>,
    observed: bool,
) -> sqlx::Result<()> {
    in_channel(conn, state, channel, "message_sent", |spot| {
        let who = author_of(author, webhook);
        let mut ev = Event::new("message_sent", id.to_string()).at(spot);
        if who == Author::Member {
            ev = ev.about(author);
        }
        ev.text = text.map(str::to_string);
        ev.observed = observed;
        ev.with(|e| {
            e.message = Some(Id::Num(id));
            e.author = who;
        })
    })
    .await
}

/// A message of a channel edited by its author; `old` is its text before.
pub async fn message_edited(
    conn: &mut AnyConnection,
    state: &AppState,
    channel: i64,
    id: i64,
    author: &str,
    old: &str,
) -> sqlx::Result<()> {
    in_channel(conn, state, channel, "message_edited", |spot| {
        let mut ev = Event::new("message_edited", format!("{id}:{}", nonce()))
            .at(spot)
            .about(author)
            .with(|e| {
                e.message = Some(Id::Num(id));
                e.author = author_of(author, false);
            });
        ev.old = Some(old.to_string());
        ev
    })
    .await
}

/// Who deleted a message: its author, a member of the server, or instance staff.
#[derive(Clone, Copy, Debug)]
pub enum DeletedBy<'a> {
    Author,
    Member(&'a str),
    Staff,
}

/// A message of a channel about to be deleted, read before its row goes: its text is kept only
/// for an automation that logs the text of the channel's messages.
pub async fn message_deleted(
    conn: &mut AnyConnection,
    state: &AppState,
    channel: i64,
    id: i64,
    author: &str,
    by: DeletedBy<'_>,
) -> sqlx::Result<()> {
    if !state.automations.cache.any("message_deleted") {
        return Ok(());
    }
    let Some(row) = sqlx::query("SELECT server, category_id FROM channels WHERE id = $1")
        .bind(channel)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(());
    };
    let server: String = row.try_get(0)?;
    if !state.automations.cache.wants(&server, "message_deleted") {
        return Ok(());
    }
    let spot = Spot {
        channel,
        category: row.try_get(1)?,
    };
    let caps = state.limits.automation_caps();
    let keeps = state
        .automations
        .cache
        .rules(conn, &caps, &server)
        .await?
        .is_some_and(|rules| {
            rules
                .automations
                .iter()
                .filter_map(|e| e.live())
                .any(|(a, _)| eval::keeps_text(a, "message_deleted", &Id::Num(channel)))
        });
    let old = match keeps {
        true => crate::api::seal::stored_parts(crate::db::ring(&state.db), conn, id)
            .await?
            .and_then(|(_, _, opened)| (!opened.unreadable).then_some(opened.parts.content)),
        false => None,
    };
    let who = author_of(author, false);
    let mut ev = Event::new("message_deleted", id.to_string()).at(spot);
    ev = match (&who, by) {
        (Author::Member, DeletedBy::Author) => ev.about(author),
        (Author::Member, DeletedBy::Member(name)) => {
            ev.about(author).with(|e| e.by = Some(name.to_string()))
        }
        (Author::Member, DeletedBy::Staff) => {
            ev.about(author).with(|e| e.by = Some(STAFF.to_string()))
        }
        (_, DeletedBy::Author) => ev,
        (_, DeletedBy::Member(name)) => ev.with(|e| e.by = Some(name.to_string())),
        (_, DeletedBy::Staff) => ev.with(|e| e.by = Some(STAFF.to_string())),
    };
    ev.old = old;
    let ev = ev.with(|e| {
        e.message = Some(Id::Num(id));
        e.author = who;
    });
    event(conn, state, &server, &ev).await?;
    Ok(())
}

/// How instance staff appear as `by`: a key no username can take.
pub const STAFF: &str = "@staff";

/// A reaction added to or taken off a message of a channel.
pub async fn reaction(
    conn: &mut AnyConnection,
    state: &AppState,
    channel: i64,
    message: i64,
    member: &str,
    emoji: &str,
    added: bool,
) -> sqlx::Result<()> {
    let kind = match added {
        true => "reaction_added",
        false => "reaction_removed",
    };
    in_channel(conn, state, channel, kind, |spot| {
        Event::new(kind, format!("{message}:{member}:{}", nonce()))
            .at(spot)
            .about(member)
            .with(|e| {
                e.message = Some(Id::Num(message));
                e.emoji = Some(emoji.to_string());
            })
    })
    .await
}

/// Tries of a voice event before it is given up and logged.
pub const VOICE_TRIES: usize = 3;

/// A member joined or left a voice channel. Voice presence has no transaction of its own: the
/// event is queued at once, tried `VOICE_TRIES` times, then logged.
pub async fn voice(state: &AppState, channel: i64, member: &str, joined: bool) {
    voice_event(state, channel, member, joined, None).await;
}

/// A member taken out of a voice channel by a ban, lost access or the calls switch: `voice_left`,
/// `by` whoever did it when someone did. Guests start no run.
pub async fn voice_out(state: &AppState, channel: i64, member: &str, by: Option<String>) {
    if crate::ws::is_guest(member) {
        return;
    }
    voice_event(state, channel, member, false, by.as_deref()).await;
}

async fn voice_event(state: &AppState, channel: i64, member: &str, joined: bool, by: Option<&str>) {
    let kind = match joined {
        true => "voice_joined",
        false => "voice_left",
    };
    if !state.automations.cache.any(kind) {
        return;
    }
    let key = format!("{channel}:{member}:{}", nonce());
    let mut last = None;
    for _ in 0..VOICE_TRIES {
        let tried: sqlx::Result<()> = async {
            let mut tx = state.db.begin().await?;
            in_channel(&mut tx, state, channel, kind, |spot| {
                Event::new(kind, key.clone())
                    .at(spot)
                    .about(member)
                    .with(|e| e.by = by.map(str::to_string))
            })
            .await?;
            tx.commit().await
        }
        .await;
        match tried {
            Ok(()) => {
                state.automations.wake();
                return;
            }
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        tracing::warn!(
            channel,
            kind,
            "queuing a voice event for automations failed: {e}"
        );
    }
}

/// A member joined `server` (`via` says how), as the event `joined_at` takes.
pub fn join(member: &str, via: &str) -> Event {
    Event::new("member_joined", format!("{member}:{}", nonce()))
        .about(member)
        .with(|e| e.via = Some(via.to_string()))
}

/// A join: `member_joined`, and the `join_rate` events the joins in the server's window make for
/// its `join_rate` automations, each automation at most once a window.
async fn joined_at(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    mut ev: Event,
) -> sqlx::Result<()> {
    let cache = &state.automations.cache;
    let caps = state.limits.automation_caps();
    if cache.rules(conn, &caps, server).await?.is_none() {
        return Ok(());
    }
    let (joins, rates) = (
        cache.wants(server, "member_joined"),
        cache.wants(server, "join_rate"),
    );
    if ev.ev.at == 0 {
        ev.ev.at = db_now(&mut *conn).await?;
    }
    let at = ev.ev.at;
    match joins {
        true => {
            event(conn, state, server, &ev).await?;
        }
        false => state.automations.observe(server, &ev.ev),
    }
    if rates {
        let caps = state.limits.automation_caps();
        let Some(rules) = cache.rules(conn, &caps, server).await? else {
            return Ok(());
        };
        let triggers: Vec<&Trigger> = rules
            .automations
            .iter()
            .filter_map(|e| e.live().map(|(a, _)| &a.trigger))
            .collect();
        for (key, rate) in state.automations.join_rates(server, at, triggers) {
            let ev = Event {
                kind: "join_rate",
                key,
                ev: rate,
                old: None,
                text: None,
                observed: false,
            };
            event(conn, state, server, &ev).await?;
        }
    }
    Ok(())
}

/// The time on the database's clock, as an SQL expression of `conn`'s backend.
fn db_clock(conn: &AnyConnection) -> &'static str {
    match conn.backend_name() {
        "PostgreSQL" => "CAST(extract(epoch from now()) AS BIGINT)",
        _ => "unixepoch()",
    }
}

/// A key no other change makes: for events with no row of their own.
pub fn nonce() -> String {
    hex::encode(rand::random::<[u8; 8]>())
}

/// Queues `ev` on the change's transaction as one job that the workers turn into the jobs of the
/// automations it fires (`event`), for a change made where the copy's cache is out of reach.
/// Nothing is written unless an automation of `server` that runs switched on, `ok` and outside the
/// send and join paths listens to its kind (and for a join, to `join_rate`). The job keeps the
/// cause chain of the action that made the change.
pub async fn later(conn: &mut AnyConnection, server: &str, ev: &Event) -> sqlx::Result<bool> {
    let chain = chain::current();
    let bit = |k: &str| i64::from(rchat_automation::validate::event_bit(k).unwrap_or(0));
    let bits = match ev.kind {
        "member_joined" => bit("member_joined") | bit("join_rate"),
        kind => bit(kind),
    };
    let mut payload = ev.payload(true, &chain);
    payload["fan"] = Value::String("event".into());
    let clock = db_clock(conn);
    let sql = format!(
        "INSERT INTO automation_jobs(server, username, kind, payload, cause, due_at, created_at) SELECT $1, $2, 'fanout', $3, $4, {clock}, {clock} WHERE EXISTS(SELECT 1 FROM automations WHERE server = $1 AND enabled <> 0 AND guard = 0 AND status = 'ok' AND (events & $5) <> 0)"
    );
    let done = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(ev.member())
        .bind(payload.to_string())
        .bind(serde_json::to_string(chain.cause.ids()).unwrap_or_else(|_| "[]".into()))
        .bind(bits)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// An audit entry of `server` was recorded: `audit_entry`, with the entry's action and who did it.
pub async fn audited(
    conn: &mut AnyConnection,
    server: &str,
    entry: i64,
    action: &str,
    by: Option<&str>,
) -> sqlx::Result<bool> {
    let ev = Event::new("audit_entry", entry.to_string()).with(|e| {
        e.action = Some(action.to_string());
        e.by = by.map(str::to_string);
    });
    later(conn, server, &ev).await
}

/// Queue a compact reference only for an eligible action when a safety rule is listening.
pub async fn staff_action(
    conn: &mut AnyConnection,
    server: &str,
    entry: i64,
    action: &str,
    actor: &str,
    at: i64,
) -> sqlx::Result<()> {
    let ev = Event::new("staff_action_rate", entry.to_string())
        .about(actor)
        .with(|ev| {
            ev.action = Some(action.into());
            ev.by = Some(actor.into());
            ev.at = at;
        });
    later(conn, server, &ev).await?;
    Ok(())
}

/// Only the last 1,001 of each action matter, given the maximum threshold of 1,000.
/// Use the entry id as a cutoff so a delayed worker never includes a later action.
async fn staff_window(conn: &mut AnyConnection, server: &str, ev: &mut Event) -> sqlx::Result<()> {
    let (Ok(id), Some(actor)) = (ev.key.parse::<i64>(), ev.ev.by.as_deref()) else {
        return Ok(());
    };
    for action in ["member.ban", "member.kick", "channel.delete", "role.delete"] {
        let times: Vec<i64> = sqlx::query_scalar(
            "SELECT created_at FROM audit_log WHERE server = $1 AND actor = $2 AND action = $3
             AND staff_action = 1 AND staff = 0 AND automation_id IS NULL
             AND created_at BETWEEN $4 AND $5 AND id <= $6 ORDER BY created_at DESC, id DESC LIMIT 1001",
        ).bind(server).bind(actor).bind(action).bind(ev.ev.at.saturating_sub(86400))
            .bind(ev.ev.at).bind(id).fetch_all(&mut *conn).await?;
        if !times.is_empty() {
            ev.ev.staff_actions.insert(action.into(), times);
        }
    }
    Ok(())
}

/// The servers a profile change is queued for in its own transaction; the rest go through a
/// `fanout` job, this many at a time.
pub const PROFILE_BATCH: usize = 50;

/// A member's display name, avatar or bio changed: a `profile_updated` event in each server they
/// are in where an automation listens to it, the first `PROFILE_BATCH` on the change's
/// transaction and the rest through `fanout` jobs.
pub async fn profile(conn: &mut AnyConnection, state: &AppState, member: &str) -> sqlx::Result<()> {
    if !state.automations.cache.any("profile_updated") {
        return Ok(());
    }
    let key = format!("{member}:{}", nonce());
    Box::pin(profile_from(conn, state, member, &key, "")).await
}

async fn profile_from(
    conn: &mut AnyConnection,
    state: &AppState,
    member: &str,
    key: &str,
    after: &str,
) -> sqlx::Result<()> {
    let servers: Vec<String> = sqlx::query(
        "SELECT server FROM members WHERE username = $1 AND server > $2 ORDER BY server",
    )
    .bind(member)
    .bind(after)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<sqlx::Result<_>>()?;
    let wanted: Vec<&String> = servers
        .iter()
        .filter(|s| state.automations.cache.wants(s, "profile_updated"))
        .collect();
    for server in wanted.iter().take(PROFILE_BATCH) {
        let ev = Event::new("profile_updated", key).about(member);
        event(conn, state, server, &ev).await?;
    }
    if let Some(last) = wanted.get(PROFILE_BATCH - 1)
        && wanted.len() > PROFILE_BATCH
    {
        let now = db_now(&mut *conn).await?;
        let payload =
            serde_json::json!({"fan": "profile", "member": member, "key": key, "after": last});
        queue::insert(
            conn,
            &NewJob {
                server: None,
                username: Some(member),
                automation: None,
                kind: Kind::Fanout,
                payload: &payload,
                cause: &Cause::none(),
                due_at: now,
                dedupe: None,
            },
            now,
        )
        .await?;
    }
    Ok(())
}

/// Runs a `fanout` job: the events of a change made where the cache was out of reach, or the
/// next servers of a profile change.
pub async fn fan_out(state: &AppState, job: &queue::Job) -> sqlx::Result<super::exec::RunOutcome> {
    let p = &job.payload;
    let text = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
    let mut tx = state.db.begin().await?;
    match p.get("fan").and_then(Value::as_str) {
        Some("profile") => {
            if let (Some(member), Some(key), Some(after)) =
                (text("member"), text("key"), text("after"))
            {
                Box::pin(profile_from(&mut tx, state, &member, &key, &after)).await?;
            }
        }
        Some("event") => {
            let read = (
                job.server.as_deref(),
                p.get("event")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<eval::Event>(v).ok()),
                text("key"),
            );
            if let (Some(server), Some(ev), Some(key)) = read {
                let kind = rchat_automation::validate::EVENTS
                    .iter()
                    .copied()
                    .find(|k| *k == ev.kind);
                if let Some(kind) = kind {
                    let own = key
                        .strip_prefix(kind)
                        .and_then(|k| k.strip_prefix(':'))
                        .unwrap_or(&key)
                        .to_string();
                    let mut ev = Event {
                        kind,
                        key: own,
                        ev,
                        old: text("old"),
                        text: None,
                        observed: false,
                    };
                    if kind == "staff_action_rate" {
                        staff_window(&mut tx, server, &mut ev).await?;
                    }
                    let chain = Chain {
                        cause: job.cause.clone(),
                        answers: answers(p),
                    };
                    match kind {
                        "member_joined" => {
                            chain::within(chain, Box::pin(joined_at(&mut tx, state, server, ev)))
                                .await?
                        }
                        _ => {
                            chain::within(chain, Box::pin(event(&mut tx, state, server, &ev)))
                                .await?;
                        }
                    }
                }
            }
        }
        Some(_) | None => {}
    }
    tx.commit().await?;
    state.automations.wake();
    Ok(super::exec::RunOutcome::Done)
}

/// The member a job's run answers to, as its event stored it: for an event an earlier run caused.
pub fn answers(payload: &Value) -> Option<String> {
    payload
        .get("answers")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The author of a post as the rules read it.
pub fn author_of(username: &str, webhook: bool) -> Author {
    match (webhook, username.strip_prefix("@auto:")) {
        (_, Some(id)) => Author::Automation {
            id: id.parse().map(Id::Num).unwrap_or(Id::Str(id.to_string())),
        },
        (true, None) => Author::Webhook,
        (false, None) => Author::Member,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_keeps_its_kind_in_its_key() {
        let ev = Event::new("message_sent", "41")
            .at(Spot {
                channel: 5,
                category: None,
            })
            .about("bob");
        assert_eq!(ev.key(), "message_sent:41");
        let v = ev.payload(false, &Chain::default());
        assert_eq!(v["key"], "message_sent:41");
        assert_eq!(v["event"]["kind"], "message_sent");
        assert_eq!(v["event"]["channel"], 5);
        assert_eq!(v["event"]["member"]["name"], "bob");
        let kept = Event {
            old: Some("was".into()),
            text: Some("never stored".into()),
            ..ev
        };
        assert_eq!(kept.payload(false, &Chain::default()).get("old"), None);
        assert_eq!(kept.payload(true, &Chain::default())["old"], "was");
        assert!(
            !kept
                .payload(true, &Chain::default())
                .to_string()
                .contains("never stored")
        );
        assert_eq!(
            kept.seen().content.and_then(|c| c.text).as_deref(),
            Some("never stored")
        );
    }

    #[test]
    fn automation_and_webhook_posts_have_their_authors() {
        assert_eq!(author_of("bob", false), Author::Member);
        assert_eq!(author_of("bob", true), Author::Webhook);
        assert_eq!(
            author_of("@auto:7", false),
            Author::Automation { id: Id::Num(7) }
        );
    }
}
