//! Presses on the buttons and menus of automation posts (`panel::pressed`). A role button or menu
//! gives or takes the presser's roles as the automation that posted it; the rest run the
//! automations whose component trigger names the component. A press runs at once and answers
//! what came of it, to the presser alone; a presser with no connection open finds the answer as
//! a notice.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use std::time::Duration;

use rchat_automation::eval::{self, Id};
use rchat_automation::model::{Components, ModerationAction};
use rchat_automation::panel::{self, Change, Mode, Pressed, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, AssertSqlSafe, Row};
use utoipa::ToSchema;

use super::exec::{Phase, giveaway};
use super::produce::{self, Event};
use super::queue::{self, Cause, Kind, NewJob};
use crate::api::access::{PressRight, plain_member_perms_in};
use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::api::{ApiError, Authed};
use crate::db::{User, db_now};
use crate::state::AppState;

/// The window `COMPONENT_PRESSES_PER_10S` counts presses in, on this copy.
pub const PRESS_WINDOW_MS: i64 = 10_000;
/// A press repeated within this answers as the first one did, without acting again.
pub const SAME_PRESS_MS: i64 = 2_000;
/// How long a press waits for its runs; what they do after that goes on as jobs.
pub const PRESS_BUDGET: Duration = Duration::from_secs(2);

/// What a press came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    /// A role button or menu: the presser's roles.
    Roles,
    /// A button or menu that runs automations.
    Run,
    /// A server command.
    Command,
    /// A moderation action from an alert card.
    Moderation,
}

pub use rchat_wire::{FeedbackJump, FeedbackSpan};

/// What a press came to, for the person who pressed alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FeedbackBody {
    /// What was pressed: a role button or menu, or one that runs automations.
    pub kind: FeedbackKind,
    /// What came of it in plain words; empty when there is nothing to tell.
    pub text: String,
    /// Where to go next; `null` when nowhere.
    pub jump: Option<FeedbackJump>,
    /// Shown to the presser only.
    pub only_you: bool,
    /// Runs went on past the time the press waits for them.
    pub more: bool,
    /// The parts of `text` that came from what the person typed; none for a press.
    pub spans: Vec<FeedbackSpan>,
}

impl FeedbackBody {
    fn of(kind: FeedbackKind, text: impl Into<String>, more: bool) -> FeedbackBody {
        FeedbackBody {
            kind,
            text: text.into(),
            jump: None,
            only_you: true,
            more,
            spans: Vec::new(),
        }
    }
}

/// What this copy remembers of recent presses: when each account pressed, and the answer of
/// each press.
#[derive(Default)]
pub struct Presses {
    by: HashMap<String, Vec<i64>>,
    answered: HashMap<String, (i64, FeedbackBody)>,
}

/// Whether a press may go on.
enum Admitted {
    Go,
    Again(FeedbackBody),
    TooMany { wait_ms: i64 },
}

impl Presses {
    fn admit(&mut self, user: &str, same: &str, now_ms: i64, presses: usize) -> Admitted {
        self.answered
            .retain(|_, (at, _)| now_ms - *at < SAME_PRESS_MS);
        if let Some((_, answer)) = self.answered.get(same) {
            return Admitted::Again(answer.clone());
        }
        self.by.retain(|_, at| {
            at.retain(|t| now_ms - *t < PRESS_WINDOW_MS);
            !at.is_empty()
        });
        let recent = self.by.entry(user.to_string()).or_default();
        if recent.len() >= presses {
            let wait_ms = recent.first().map_or(0, |t| PRESS_WINDOW_MS - (now_ms - t));
            return Admitted::TooMany { wait_ms };
        }
        recent.push(now_ms);
        Admitted::Go
    }

    fn answered(&mut self, same: String, now_ms: i64, answer: &FeedbackBody) {
        self.answered.insert(same, (now_ms, answer.clone()));
    }
}

/// Presses component `cid` of the message `right` names, as `user`, with the options `values`
/// picked in a menu.
pub async fn press(
    state: &AppState,
    right: &PressRight<'_>,
    user: &User,
    cid: &str,
    values: &[String],
) -> Result<FeedbackBody, ApiError> {
    let message = right.message_id();
    let server = right.server();
    let mut conn = state.db.acquire().await?;
    let components = components(&mut conn, message).await?;
    let held = held(&mut conn, server, &user.username).await?;
    let caps = state.limits.automation_caps();
    let rules = state
        .automations
        .cache
        .rules(&mut conn, &caps, server)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    let entry = rules.get(right.automation());
    let poster = entry.and_then(|e| e.rules.as_ref()).map(|(a, _)| a);
    let mode = poster.map_or(Mode::Toggle, |a| a.panel_mode());
    let pressed = panel::pressed(&components, &mode, cid, values, &held);
    if matches!(pressed, Pressed::Missing | Pressed::Client) {
        return Err(crate::api::access::not_found());
    }
    let same = format!("{message}:{cid}:{}:{}", user.username, values.join("\n"));
    let now_ms = state.clock.unix_ms();
    let presses = usize::try_from(state.limits.component_presses_per_10s).unwrap_or(1);
    let admitted = state
        .automations
        .presses()
        .admit(&user.username, &same, now_ms, presses);
    match admitted {
        Admitted::Go => {}
        Admitted::Again(answer) => return Ok(answer),
        Admitted::TooMany { wait_ms } => {
            let wait = u64::try_from((wait_ms + 999) / 1000).unwrap_or(1).max(1);
            return Err(ApiError::rate("Too many presses", Some(wait)));
        }
    }
    let event = PressEvent {
        server,
        channel: right.channel_id(),
        message,
        user: &user.username,
        cid,
    };
    let answer = match pressed {
        Pressed::Roles { change, .. } => {
            let live = entry.and_then(|e| e.live()).is_some()
                && (!rules.paused || entry.is_some_and(|e| e.locked()));
            match (live, poster) {
                (true, Some(automation)) => {
                    let owner =
                        owner_bits(&mut conn, server, entry.and_then(|e| e.owner.as_deref()))
                            .await?;
                    let bits = role_bits(&mut conn, server, &change.add).await?;
                    let checked = panel::checked(
                        change,
                        |r| match r {
                            Id::Num(n) => bits.get(n).copied().unwrap_or(rchat_perms::Mask::MAX),
                            Id::Str(_) => rchat_perms::Mask::MAX,
                        },
                        |r| automation.gives_permissions(r),
                        owner,
                    );
                    drop(conn);
                    Box::pin(roles(state, &event, right.automation(), checked, &held)).await?
                }
                (_, _) => {
                    drop(conn);
                    FeedbackBody::of(FeedbackKind::Roles, NOT_RUNNING, false)
                }
            }
        }
        Pressed::Run { values } => {
            drop(conn);
            if matches!(cid, giveaway::ENTER | giveaway::LEAVE)
                && let Some(text) = Box::pin(giveaway::enter(
                    state,
                    right,
                    &user.username,
                    cid == giveaway::LEAVE,
                ))
                .await?
            {
                // A quick change of mind must not replay the answer to the opposite button.
                let other = if cid == giveaway::ENTER {
                    giveaway::LEAVE
                } else {
                    giveaway::ENTER
                };
                state
                    .automations
                    .presses()
                    .answered
                    .remove(&format!("{message}:{other}:{}:", user.username));
                FeedbackBody::of(FeedbackKind::Run, text, false)
            } else {
                Box::pin(run(state, &event, values)).await?
            }
        }
        Pressed::Moderation { action, target } => {
            drop(conn);
            moderation(state, right.server(), user, action, target).await?
        }
        Pressed::Client | Pressed::Missing => return Err(crate::api::access::not_found()),
    };
    state.automations.presses().answered(same, now_ms, &answer);
    if !answer.text.is_empty() && !state.hub.is_online_anywhere(&user.username) {
        let kept = NewNotice {
            username: &user.username,
            server: Some(server),
            channel_id: Some(right.channel_id()),
            kind: NoticeKind::Automation,
            text: &answer.text,
            jump: answer.jump.clone(),
        };
        notices::send(state, &kept).await?;
    }
    Ok(answer)
}

/// Carries out an alert card's moderation button through the same handlers as the REST routes.
/// The `Authed` user is always the person who pressed the button, so every route re-checks that
/// person's current permission and rank.
async fn moderation(
    state: &AppState,
    server: &str,
    user: &User,
    action: ModerationAction,
    target: Id,
) -> Result<FeedbackBody, ApiError> {
    let target = target.to_string();
    match action {
        ModerationAction::Unban => {
            let _ = crate::api::servers::unban_member(
                State(state.clone()),
                Authed(user.clone()),
                Path((server.to_string(), target)),
            )
            .await?;
            Ok(FeedbackBody::of(
                FeedbackKind::Moderation,
                "Ban lifted.",
                false,
            ))
        }
        ModerationAction::Restore => {
            let _ = Box::pin(crate::api::onboarding::waiting::restore_quarantine(
                State(state.clone()),
                Authed(user.clone()),
                Path((server.to_string(), target)),
            ))
            .await?;
            Ok(FeedbackBody::of(
                FeedbackKind::Moderation,
                "Member restored.",
                false,
            ))
        }
        ModerationAction::LetIn => {
            let _ = crate::api::onboarding::waiting::admit(
                State(state.clone()),
                Authed(user.clone()),
                Path((server.to_string(), target)),
                None,
            )
            .await?;
            Ok(FeedbackBody::of(
                FeedbackKind::Moderation,
                "Member let in.",
                false,
            ))
        }
        ModerationAction::DeleteMessage => {
            let id = target
                .parse::<i64>()
                .map_err(|_| crate::api::access::not_found())?;
            let _ = crate::api::messages::delete_message(
                State(state.clone()),
                Path(id),
                Authed(user.clone()),
            )
            .await?;
            Ok(FeedbackBody::of(
                FeedbackKind::Moderation,
                "Message deleted.",
                false,
            ))
        }
        ModerationAction::Timeout => {
            let _ = crate::api::timeouts::set_timeout(
                State(state.clone()),
                Authed(user.clone()),
                Path((server.to_string(), target)),
                Json(crate::api::timeouts::TimeoutReq {
                    seconds: 600,
                    reason: None,
                }),
            )
            .await?;
            Ok(FeedbackBody::of(
                FeedbackKind::Moderation,
                "Member timed out.",
                false,
            ))
        }
    }
}

pub const NOT_RUNNING: &str = "This automation isn't running right now.";
pub const CANT_CHANGE: &str = "This automation can't change your roles right now.";
pub const NOTHING_CHANGED: &str = "Nothing changed.";

/// The refusal of a press in words.
fn refusal_text(why: Refusal) -> &'static str {
    match why {
        Refusal::NotInPanel | Refusal::Grant(_) => "That role can't be given here any more.",
        Refusal::Binding => "Your first pick is final.",
        Refusal::Limit => "You have as many of these roles as you can.",
        Refusal::TooMany => "Pick only one.",
    }
}

/// The press as the automations read it.
struct PressEvent<'a> {
    server: &'a str,
    channel: i64,
    message: i64,
    user: &'a str,
    cid: &'a str,
}

impl PressEvent<'_> {
    fn event(&self, values: &[String]) -> eval::Event {
        eval::Event {
            kind: "component".into(),
            channel: Some(Id::Num(self.channel)),
            message: Some(Id::Num(self.message)),
            member: Some(eval::Member {
                name: self.user.to_string(),
                ..eval::Member::default()
            }),
            component: Some(self.cid.to_string()),
            values: values.to_vec(),
            ..eval::Event::default()
        }
    }

    fn key(&self, now_ms: i64) -> String {
        format!("{}:{}:{}:{now_ms}", self.message, self.cid, self.user)
    }
}

/// Gives and takes the roles of a role press as the automation that posted the message, in a
/// job of its own run at once, and tells the presser what changed.
async fn roles(
    state: &AppState,
    event: &PressEvent<'_>,
    automation: i64,
    change: Change<Id>,
    held: &[Id],
) -> Result<FeedbackBody, ApiError> {
    if let Some(why) = change.refused {
        return Ok(FeedbackBody::of(
            FeedbackKind::Roles,
            refusal_text(why),
            false,
        ));
    }
    let nums = |list: &[Id]| -> Vec<i64> {
        list.iter()
            .filter_map(|r| match r {
                Id::Num(n) => Some(*n),
                Id::Str(_) => None,
            })
            .collect()
    };
    let (add, remove) = (nums(&change.add), nums(&change.remove));
    if add.is_empty() && remove.is_empty() {
        return Ok(FeedbackBody::of(
            FeedbackKind::Roles,
            NOTHING_CHANGED,
            false,
        ));
    }
    let key = format!("press:{}", event.key(state.clock.unix_ms()));
    let mut ev = event.event(&[]);
    let mut conn = state.db.acquire().await?;
    let now = db_now(&mut conn).await?;
    ev.at = now;
    let payload = json!({
        "key": key,
        "guard": Phase::PRESS,
        "event": ev,
        "press": {"add": add, "remove": remove},
    });
    let job = queue::insert_id(
        &mut conn,
        &NewJob {
            server: Some(event.server),
            username: Some(event.user),
            automation: Some(automation),
            kind: Kind::Event,
            payload: &payload,
            cause: &Cause::none(),
            due_at: now,
            dedupe: Some(&format!("{automation}:{key}")),
        },
        now,
    )
    .await?;
    drop(conn);
    let more = settle(state, job.as_slice()).await;
    let mut conn = state.db.acquire().await?;
    let after = holding(&mut conn, event.server, event.user).await?;
    let names = role_names(&mut conn, event.server, &add, &remove).await?;
    let had = |r: i64| held.contains(&Id::Num(r));
    let mut said = Vec::new();
    for r in &add {
        if after.contains(r) && !had(*r) {
            said.push(format!("You have the role {} now.", name_of(&names, *r)));
        }
    }
    for r in &remove {
        if !after.contains(r) && had(*r) {
            said.push(format!(
                "You don't have the role {} any more.",
                name_of(&names, *r)
            ));
        }
    }
    let text = match (said.is_empty(), more) {
        (false, _) => said.join(" "),
        (true, true) => String::new(),
        (true, false) => CANT_CHANGE.to_string(),
    };
    Ok(FeedbackBody::of(FeedbackKind::Roles, text, more))
}

/// Runs the automations whose component trigger names the pressed component, at once.
async fn run(
    state: &AppState,
    event: &PressEvent<'_>,
    values: Vec<String>,
) -> Result<FeedbackBody, ApiError> {
    if !state.automations.cache.wants(event.server, "component") {
        return Ok(FeedbackBody::of(FeedbackKind::Run, "", false));
    }
    let mut ev = Event::new("component", event.key(state.clock.unix_ms()))
        .about(event.user)
        .with(|e| *e = PressEvent::event(event, &values));
    let mut tx = state.db.begin().await?;
    let at = db_now(&mut tx).await?;
    ev.ev.at = at;
    let produced = produce::event(&mut tx, state, event.server, &ev).await?;
    tx.commit().await?;
    let keys: Vec<String> = produced
        .queued
        .iter()
        .map(|id| format!("{id}:{}", ev.key()))
        .collect();
    let jobs = jobs_of(state, &keys).await?;
    let more = settle(state, &jobs).await;
    Ok(FeedbackBody::of(FeedbackKind::Run, "", more))
}

/// Runs `jobs` at once, within `PRESS_BUDGET`: true when they didn't all finish by then.
/// Runs `jobs` at once within `PRESS_BUDGET`, for the API: true when they didn't all finish.
pub(crate) async fn settle_jobs(state: &AppState, jobs: &[i64]) -> bool {
    settle(state, jobs).await
}

pub(super) async fn settle(state: &AppState, jobs: &[i64]) -> bool {
    if jobs.is_empty() {
        return false;
    }
    match tokio::time::timeout(PRESS_BUDGET, Box::pin(queue::run_now(state, jobs))).await {
        Ok(Ok(())) => false,
        Ok(Err(e)) => {
            tracing::warn!("running the jobs of a press failed: {e}");
            state.automations.wake();
            true
        }
        Err(_) => {
            state.automations.wake();
            true
        }
    }
}

pub(super) async fn jobs_of(state: &AppState, keys: &[String]) -> sqlx::Result<Vec<i64>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT id FROM automation_jobs WHERE dedupe IN ({}) ORDER BY id",
        crate::api::placeholders(1, keys.len())
    );
    let mut query = sqlx::query(AssertSqlSafe(sql));
    for k in keys {
        query = query.bind(k);
    }
    query
        .fetch_all(&state.db)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect()
}

/// The components of an automation's post.
async fn components(conn: &mut AnyConnection, message: i64) -> sqlx::Result<Components> {
    let stored: Option<Option<String>> =
        sqlx::query("SELECT components FROM automation_posts WHERE message_id = $1")
            .bind(message)
            .fetch_optional(conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    Ok(crate::api::messages::components_of(
        stored.flatten().as_deref(),
    ))
}

async fn holding(conn: &mut AnyConnection, server: &str, user: &str) -> sqlx::Result<Vec<i64>> {
    sqlx::query("SELECT role_id FROM user_roles WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(user)
        .fetch_all(conn)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect()
}

async fn held(conn: &mut AnyConnection, server: &str, user: &str) -> sqlx::Result<Vec<Id>> {
    Ok(holding(conn, server, user)
        .await?
        .into_iter()
        .map(Id::Num)
        .collect())
}

async fn role_names(
    conn: &mut AnyConnection,
    server: &str,
    add: &[i64],
    remove: &[i64],
) -> sqlx::Result<HashMap<i64, String>> {
    let ids: Vec<i64> = add.iter().chain(remove).copied().collect();
    let sql = format!(
        "SELECT id, name FROM roles WHERE server = $1 AND id IN ({})",
        crate::api::placeholders(2, ids.len())
    );
    let mut query = sqlx::query(AssertSqlSafe(sql)).bind(server);
    for id in &ids {
        query = query.bind(*id);
    }
    let mut out = HashMap::new();
    for r in query.fetch_all(conn).await? {
        out.insert(r.try_get(0)?, r.try_get(1)?);
    }
    Ok(out)
}

fn name_of(names: &HashMap<i64, String>, role: i64) -> &str {
    names.get(&role).map_or("that role", String::as_str)
}

/// The bits each of `roles` carries now.
async fn role_bits(
    conn: &mut AnyConnection,
    server: &str,
    roles: &[Id],
) -> sqlx::Result<HashMap<i64, rchat_perms::Mask>> {
    let ids: Vec<i64> = roles
        .iter()
        .filter_map(|r| match r {
            Id::Num(n) => Some(*n),
            Id::Str(_) => None,
        })
        .collect();
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let sql = format!(
        "SELECT id, perms FROM roles WHERE server = $1 AND id IN ({})",
        crate::api::placeholders(2, ids.len())
    );
    let mut query = sqlx::query(AssertSqlSafe(sql)).bind(server);
    for id in &ids {
        query = query.bind(*id);
    }
    for r in query.fetch_all(conn).await? {
        out.insert(r.try_get(0)?, r.try_get::<i64, _>(1)? as rchat_perms::Mask);
    }
    Ok(out)
}

/// The bits the owner of the posting automation holds as a member; none for one who is gone.
async fn owner_bits(
    conn: &mut AnyConnection,
    server: &str,
    owner: Option<&str>,
) -> sqlx::Result<rchat_perms::Mask> {
    Ok(match owner {
        Some(name) => plain_member_perms_in(conn, server, name).await? as rchat_perms::Mask,
        None => 0,
    })
}
