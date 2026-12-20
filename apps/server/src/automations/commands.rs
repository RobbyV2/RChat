//! Server commands: the command automations a member may run from the palette, and a run of one,
//! which happens at once and answers what came of it to the member alone: what its `notify`
//! actions said and where its post went.

use crate::api::SettingsExt as _;
use std::collections::{BTreeMap, HashMap};

use rchat_automation::command::{self, ArgProblem};
use rchat_automation::eval::{self, Id};
use rchat_automation::model::{Arg, ArgKind, Scope, Trigger};
use sqlx::{AnyConnection, Row};

use super::press::{FeedbackBody, FeedbackJump, FeedbackKind, FeedbackSpan, jobs_of, settle};
use super::produce::{self, Event};
use crate::api::access::members::Roster;
use crate::api::access::{CommandRight, Proof, resolve_channel};
use crate::api::{ApiError, Settings};
use crate::db::{User, db_now};
use crate::state::AppState;

// A command can finish in this HTTP request or on a background worker. Only
// replies produced inside this request are delivered in its HTTP response.
// Retried and delayed jobs outside the scope still announce their notices.
tokio::task_local! {
    static ANSWERING: String;
}

pub(super) fn answering(key: &str) -> bool {
    ANSWERING
        .try_with(|current| current == key)
        .unwrap_or(false)
}

/// The window `AUTOMATION_COMMAND_RUNS_PER_MINUTE` counts runs in, on this copy.
pub const RUN_WINDOW_MS: i64 = 60_000;

/// One command a member may run.
pub struct Listed {
    pub automation: i64,
    pub name: String,
    pub description: String,
    pub args: Vec<Arg>,
    pub scope: Scope,
}

/// What this copy remembers of recent runs: when each account ran a command in each server.
#[derive(Default)]
pub struct Runs {
    by: HashMap<String, Vec<i64>>,
}

impl Runs {
    /// Takes a run of `key` at `now_ms`, or the milliseconds until one is free.
    fn admit(&mut self, key: &str, now_ms: i64, per_minute: usize) -> Result<(), i64> {
        self.by.retain(|_, at| {
            at.retain(|t| now_ms - *t < RUN_WINDOW_MS);
            !at.is_empty()
        });
        let recent = self.by.entry(key.to_string()).or_default();
        if recent.len() >= per_minute {
            return Err(recent.first().map_or(0, |t| RUN_WINDOW_MS - (now_ms - t)));
        }
        recent.push(now_ms);
        Ok(())
    }
}

/// The commands of `server` that run now, by name, at most `AUTOMATION_COMMANDS_PER_SERVER` in
/// id order: Pause all leaves only the locked ones.
pub async fn listed(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
) -> Result<(i64, Vec<Listed>), ApiError> {
    let caps = state.limits.automation_caps();
    let Some(rules) = state.automations.cache.rules(conn, &caps, server).await? else {
        return Ok((0, Vec::new()));
    };
    let most = usize::try_from(state.limits.automation_commands_per_server).unwrap_or(0);
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Listed> = rules
        .automations
        .iter()
        .filter(|e| !rules.paused || e.locked())
        .filter_map(|e| e.live().map(|(a, _)| (e.id, a)))
        .filter_map(|(id, a)| match &a.trigger {
            Trigger::Command {
                name,
                description,
                args,
                channels,
            } if seen.insert(name.clone()) => Some(Listed {
                automation: id,
                name: name.clone(),
                description: description.clone(),
                args: args.clone(),
                scope: channels.clone(),
            }),
            _ => None,
        })
        .take(most)
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((rules.version, out))
}

/// Where a command of `scope` may run among the text channels of `server`: `None` everywhere.
pub async fn channels_of(
    conn: &mut AnyConnection,
    server: &str,
    scope: &Scope,
) -> sqlx::Result<Option<Vec<i64>>> {
    if *scope == Scope::All {
        return Ok(None);
    }
    let rows = sqlx::query(
        "SELECT id, category_id FROM channels WHERE server = $1 AND kind = 'text' ORDER BY id",
    )
    .bind(server)
    .fetch_all(conn)
    .await?;
    let mut out = Vec::new();
    for r in rows {
        let id: i64 = r.try_get(0)?;
        let category: Option<i64> = r.try_get(1)?;
        if scope.covers(&Id::Num(id), category.map(Id::Num).as_ref()) {
            out.push(id);
        }
    }
    Ok(Some(out))
}

/// Why a run is refused before it starts.
pub enum Refused {
    NotHere,
    Args(ArgProblem),
    NoMember(String),
    NoChannel(String),
    TooMany { wait_ms: i64 },
}

/// Runs command `found` where `right` lets `user` run commands, with `args`: member arguments
/// must be in the server's member list as `user` may see it in the channel, channel arguments
/// among the channels `viewed` that the access gate resolved for them.
pub async fn run(
    state: &AppState,
    right: &CommandRight<'_>,
    user: &User,
    found: &Listed,
    args: &BTreeMap<String, String>,
    viewed: &std::collections::HashSet<i64>,
) -> Result<Result<FeedbackBody, Refused>, ApiError> {
    let (server, channel) = (right.server(), right.channel_id());
    let category: Option<i64> = sqlx::query("SELECT category_id FROM channels WHERE id = $1")
        .bind(channel)
        .fetch_optional(&state.db)
        .await?
        .and_then(|r| r.try_get::<Option<i64>, _>(0).ok().flatten());
    if !found
        .scope
        .covers(&Id::Num(channel), category.map(Id::Num).as_ref())
    {
        return Ok(Err(Refused::NotHere));
    }
    let mut args = match command::checked(&found.args, args) {
        Ok(args) => args,
        Err(problem) => return Ok(Err(Refused::Args(problem))),
    };
    let roster = right
        .member_list(&state.db, &Settings::cached(&state.db).await)
        .await?;
    for a in &found.args {
        let Some(value) = args.get_mut(&a.name) else {
            continue;
        };
        match &a.kind {
            ArgKind::Member => {
                let name = value.trim_start_matches('@').to_lowercase();
                let listed = match &roster {
                    Roster::Shown(list) => list.has(&state.db, &name).await?,
                    Roster::Hidden(_) => false,
                };
                if !listed {
                    return Ok(Err(Refused::NoMember(a.name.clone())));
                }
                *value = name;
            }
            ArgKind::Channel => {
                let id = value.trim_start_matches('#').parse::<i64>().ok();
                match id {
                    Some(id) if viewed.contains(&id) => *value = id.to_string(),
                    Some(_) | None => return Ok(Err(Refused::NoChannel(a.name.clone()))),
                }
            }
            ArgKind::Text { .. } | ArgKind::Number { .. } | ArgKind::Choice { .. } => {}
        }
    }
    let per_minute = usize::try_from(state.limits.automation_command_runs_per_minute).unwrap_or(1);
    let now_ms = state.clock.unix_ms();
    if let Err(wait_ms) = state.automations.command_runs().admit(
        &format!("{server}\n{}", user.username),
        now_ms,
        per_minute,
    ) {
        return Ok(Err(Refused::TooMany { wait_ms }));
    }
    let mut conn = state.db.acquire().await?;
    let author = format!("@auto:{}", found.automation);
    let posts_before = last_id(
        &mut conn,
        "SELECT MAX(id) FROM messages WHERE author = $1",
        &author,
    )
    .await?;
    drop(conn);
    let key = produce::nonce();
    let mut ev = Event::new("command", key)
        .about(user.username.clone())
        .with(|e| {
            e.channel = Some(Id::Num(channel));
            e.category = category.map(Id::Num);
            e.command = Some(found.name.clone());
            e.args = std::mem::take(&mut args);
        });
    let mut tx = state.db.begin().await?;
    ev.ev.at = db_now(&mut tx).await?;
    let produced = produce::event(&mut tx, state, server, &ev).await?;
    tx.commit().await?;
    let keys: Vec<String> = produced
        .queued
        .iter()
        .map(|id| format!("{id}:{}", ev.key()))
        .collect();
    let jobs = jobs_of(state, &keys).await?;
    let more = ANSWERING.scope(ev.key(), settle(state, &jobs)).await;
    Ok(Ok(answer(
        state,
        server,
        user,
        &author,
        &ev.key(),
        posts_before,
        more,
    )
    .await?))
}

async fn last_id(conn: &mut AnyConnection, sql: &'static str, who: &str) -> sqlx::Result<i64> {
    Ok(sqlx::query(sql)
        .bind(who)
        .fetch_one(conn)
        .await?
        .try_get::<Option<i64>, _>(0)?
        .unwrap_or(0))
}

/// Replies to this exact command, marked seen as they are answered here, and its newest post since
/// `posts_before` when the access gate lets them read its channel.
async fn answer(
    state: &AppState,
    server: &str,
    user: &User,
    author: &str,
    command_key: &str,
    posts_before: i64,
    more: bool,
) -> Result<FeedbackBody, ApiError> {
    let mut tx = state.db.begin().await?;
    let said = sqlx::query(
        "SELECT id, text, spans FROM notices WHERE username = $1 AND server = $2 AND command_key = $3 AND kind = 'automation' ORDER BY id",
    )
    .bind(&user.username)
    .bind(server)
    .bind(command_key)
    .fetch_all(&mut *tx)
    .await?;
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut offset = 0_u32;
    for row in said {
        let id: i64 = row.try_get(0)?;
        let line: String = row.try_get(1)?;
        let raw: Option<String> = row.try_get(2)?;
        if !text.is_empty() {
            text.push('\n');
            offset += 1;
        }
        let units = u32::try_from(line.encode_utf16().count()).unwrap_or(u32::MAX);
        if let Some(parts) = crate::api::notices::spans_of(raw.as_deref(), &line) {
            spans.extend(parts.into_iter().map(|p| FeedbackSpan {
                start: offset + p.start,
                end: offset + p.end,
                arg: p.arg,
            }));
        } else {
            // An unusable marker must never expose a possibly transformed argument.
            spans.push(FeedbackSpan {
                start: offset,
                end: offset + units,
                arg: String::new(),
            });
        }
        offset += units;
        text.push_str(&line);
        sqlx::query("UPDATE notices SET seen = 1 WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let post = sqlx::query(
        "SELECT id, channel_id FROM messages WHERE author = $1 AND id > $2 AND channel_id IS NOT NULL ORDER BY id DESC LIMIT 1",
    )
    .bind(author)
    .bind(posts_before)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let jump = post
        .map(|r| {
            Ok::<_, sqlx::Error>(FeedbackJump {
                channel_id: r.try_get(1)?,
                message_id: Some(r.try_get(0)?),
            })
        })
        .transpose()?;
    let jump = match jump {
        Some(j) => {
            let readable = resolve_channel(&state.db, j.channel_id, Some(user), &Proof::none())
                .await
                .is_ok_and(|c| c.server().name() == server);
            readable.then_some(j)
        }
        None => None,
    };
    Ok(FeedbackBody {
        kind: FeedbackKind::Command,
        text,
        jump,
        only_you: true,
        more,
        spans,
    })
}

/// The values a command's arguments put in its templates, `args.<name>`: members by username
/// and channels by `#name`.
pub async fn vars(
    conn: &mut AnyConnection,
    trigger: &Trigger,
    ev: &eval::Event,
) -> sqlx::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (name, kind, value) in command::kinds(trigger, ev) {
        let shown = match kind {
            ArgKind::Channel => {
                let id = value.parse::<i64>().unwrap_or_default();
                sqlx::query("SELECT name FROM channels WHERE id = $1")
                    .bind(id)
                    .fetch_optional(&mut *conn)
                    .await?
                    .map(|r| r.try_get::<String, _>(0))
                    .transpose()?
                    .map_or_else(|| value.to_string(), |n| format!("#{n}"))
            }
            ArgKind::Member
            | ArgKind::Text { .. }
            | ArgKind::Number { .. }
            | ArgKind::Choice { .. } => value.to_string(),
        };
        out.push((format!("args.{name}"), shown));
    }
    Ok(out)
}
