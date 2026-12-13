//! The waiting list of a server: members who are not let in yet, as Kick holders see them, and
//! the two moderator steps on them: Let in, and Send to the waiting room (a hold).

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use rchat_automation::onboarding::{self as onb, Gate, Missing};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::members::{
    GateState, MemberGate, announce_gate, config_of, facts, kept, set_gate, stored_gate,
};
use crate::api::access::{Proof, grants, resolve_server};
use crate::api::audit::{self, Action, Details, Entry, Target};
use crate::api::servers::announce_join;
use crate::api::system_messages::{SystemKind, post_system};
use crate::api::{ApiError, ApiErrorBody, Authed, Paged, Settings, UserRef, user_refs};
use crate::db::{Db, lock_server};
use crate::state::AppState;
use crate::ws::WsEvent;

const PAGE: i64 = 50;
const REASON_MAX: usize = 300;

/// A member who is not let in yet, as the server's moderators see them.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct WaitingMember {
    /// The member.
    pub user: UserRef,
    /// `pending` or `held`.
    pub state: GateState,
    /// When they joined (unix seconds).
    pub joined_at: i64,
    /// When their account was made (unix seconds).
    pub account_created_at: i64,
    /// Whether their account has a backup phrase.
    pub has_phrase: bool,
    /// Whether their account signs in with single sign-on.
    pub has_sso: bool,
    /// What is left for them (see `MemberGate.missing`).
    #[schema(value_type = Vec<Object>)]
    pub missing: Vec<Missing>,
    /// Their picks, by question id.
    #[schema(value_type = std::collections::HashMap<String, Vec<String>>)]
    pub answers: onb::Answers,
    /// Their application, by prompt id.
    #[schema(value_type = std::collections::HashMap<String, String>)]
    pub application: onb::Application,
    /// Why a moderator held them, when one did and said.
    pub hold_reason: Option<String>,
}

/// The stored gates that wait under `settings`: a hold applies with server onboarding off for
/// the site, the rest only while it is on.
fn waiting_gates(settings: &Settings) -> &'static str {
    match settings.on(crate::api::features::Feature::ServerOnboarding) {
        true => "(1, 2)",
        false => "(2)",
    }
}

/// How many members of `server` wait to be let in now.
pub(crate) async fn waiting_count(db: &Db, server: &str) -> sqlx::Result<i64> {
    let settings = Settings::cached(db).await;
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM members WHERE server = $1 AND gate IN {}",
        waiting_gates(&settings)
    )))
    .bind(server)
    .fetch_one(db)
    .await
}

/// Tells the server's moderators how many members wait there now.
pub(crate) async fn announce_count(state: &AppState, server: &str) {
    match waiting_count(&state.db, server).await {
        Ok(count) => state.hub.broadcast(WsEvent::PendingCount {
            server: server.to_string(),
            count,
        }),
        Err(e) => tracing::warn!("could not count the waiting members of {server}: {e}"),
    }
}

fn cursor_of(raw: Option<&str>) -> Result<(Option<(i64, String)>, i64), ApiError> {
    let mut after = None;
    let mut limit = PAGE;
    for (key, value) in url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "cursor" if !value.is_empty() => {
                let (at, name) = value
                    .split_once(':')
                    .and_then(|(at, name)| Some((at.parse::<i64>().ok()?, name.to_string())))
                    .ok_or_else(|| ApiError::invalid("Invalid cursor", "cursor"))?;
                after = Some((at, name));
            }
            "limit" => {
                limit = value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (1..=PAGE).contains(n))
                    .ok_or_else(|| ApiError::invalid("Choose a limit from 1 to 50", "limit"))?;
            }
            _ => {}
        }
    }
    Ok((after, limit))
}

/// List the waiting members
///
/// Members of the server who are not let in yet, the ones who joined first first: what is left
/// for each, their answers and application, and whether a moderator held them. Pages of up to
/// `limit` (at most 50, the default); pass `cursor` from the previous page. With server
/// onboarding off for the site only held members wait. Requires Kick. General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/waiting", tag = "Moderation",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("cursor" = Option<String>, Query, description = "From the `X-Next-Cursor` of the previous page"),
           ("limit" = Option<i64>, Query, description = "1 to 50, default 50")),
    responses((status = 200, description = "A page of waiting members", body = Vec<WaitingMember>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))),
              (status = 400, description = "Invalid cursor or limit", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Kick", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn list_waiting(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Paged<WaitingMember>, ApiError> {
    let (after, limit) = cursor_of(raw.as_deref())?;
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let kick = access.grant::<grants::Kick>(db).await?;
    let server = kick.server();
    let settings = Settings::cached(db).await;
    let (at, from) = after.unwrap_or((i64::MIN, String::new()));
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT m.username FROM members m WHERE m.server = $1 AND m.gate IN {} AND (m.joined_at > $2 OR (m.joined_at = $2 AND m.username > $3)) ORDER BY m.joined_at, m.username LIMIT $4", waiting_gates(&settings))))
        .bind(server)
        .bind(at)
        .bind(&from)
        .bind(limit + 1)
        .fetch_all(db)
        .await?;
    let mut names: Vec<String> = rows
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
    let more = names.len() as i64 > limit;
    names.truncate(limit as usize);
    let refs = user_refs(db, &names).await;
    let now = state.clock.unix();
    let mut conn = db.acquire().await?;
    let config = config_of(&mut conn, server)
        .await?
        .map(|(c, _)| c)
        .unwrap_or_default();
    let mut out = Vec::with_capacity(names.len());
    for name in &names {
        let gate = stored_gate(&mut conn, server, name).await?;
        let kept = kept(db, &mut conn, server, name).await?;
        let f = facts(&mut conn, server, name, gate, kept.as_ref(), now).await?;
        let reason: Option<String> = sqlx::query(
            "SELECT hold_reason FROM member_onboarding WHERE server = $1 AND username = $2",
        )
        .bind(server)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?
        .and_then(|r| r.try_get(0).ok().flatten());
        let kept = kept.unwrap_or_default();
        let Some(user) = refs.get(name).cloned() else {
            continue;
        };
        out.push(WaitingMember {
            user,
            state: gate.into(),
            joined_at: f.joined_at,
            account_created_at: f.account_created_at,
            has_phrase: f.has_phrase,
            has_sso: f.has_sso,
            missing: onb::missing(&config, &f),
            answers: kept.answers,
            application: kept.application,
            hold_reason: reason,
        });
    }
    let next = match (more, out.last()) {
        (true, Some(last)) => Some(format!("{}:{}", last.joined_at, last.user.username)),
        (_, _) => None,
    };
    Ok(Paged(out, next))
}

/// Body of `POST /servers/{name}/waiting/{username}/admit`.
#[derive(Default, Deserialize, ToSchema)]
#[serde(default)]
pub struct AdmitReq {
    /// Also let them in past what is left for them (account age, questions and the rest), not
    /// only past a hold and approval.
    pub anyway: bool,
}

/// What a moderator step left of the member.
async fn moved_gate(
    db: &Db,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    gate: Gate,
    now: i64,
) -> Result<MemberGate, ApiError> {
    let config = config_of(&mut *conn, server)
        .await?
        .map(|(c, _)| c)
        .unwrap_or_default();
    let kept = kept(db, &mut *conn, server, username).await?;
    let f = facts(&mut *conn, server, username, gate, kept.as_ref(), now).await?;
    Ok(MemberGate {
        state: gate.into(),
        missing: match gate {
            Gate::In => Vec::new(),
            _ => onb::missing(&config, &f),
        },
    })
}

/// Let a member in
///
/// Ends the hold of a member who waits and counts as their approval; with `anyway`, also lets
/// them in past everything else left for them. A member with something else left stays
/// pending. Works while the site has server onboarding off, for held members. Requires Kick and
/// ranking above the member. Audited (`member.admit`, or `member.admit_override` with
/// `anyway`). General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/waiting/{username}/admit", tag = "Moderation",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("username" = String, Path, description = "The member, case-insensitive")),
    request_body(content = Option<AdmitReq>, description = "Optional"),
    responses((status = 200, description = "Where the member stands now", body = MemberGate),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Kick, or `You can't moderate this member`", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or not a member", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admit(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
    body: Option<Json<AdmitReq>>,
) -> Result<Json<MemberGate>, ApiError> {
    let anyway = body.is_some_and(|Json(b)| b.anyway);
    let target = username.to_lowercase();
    let db = &state.db;
    let on = Settings::cached(db)
        .await
        .on(crate::api::features::Feature::ServerOnboarding);
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let granted = access.grant::<grants::Kick>(db).await?;
    let kick = granted.moderate(db, &target).await?;
    let server = kick.server().to_string();
    if !granted.has_member(db, &target).await? {
        return Err(crate::api::access::not_found());
    }
    let now = state.clock.unix();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, &server).await?;
    let from = stored_gate(&mut tx, &server, &target).await?;
    let config = match on {
        true => config_of(&mut tx, &server)
            .await?
            .map(|(c, _)| c)
            .unwrap_or_default(),
        false => Default::default(),
    };
    let kept = kept(db, &mut tx, &server, &target).await?;
    let f = facts(&mut tx, &server, &target, from, kept.as_ref(), now).await?;
    let to = match from {
        Gate::Pending | Gate::Held => onb::let_in(&config, &f, anyway),
        gate => gate,
    };
    if from != Gate::In {
        sqlx::query("UPDATE member_onboarding SET hold_kind = NULL, held_by = NULL, held_at = NULL, hold_reason = NULL, approved_by = $3, approved_at = $4 WHERE server = $1 AND username = $2")
            .bind(&server)
            .bind(&target)
            .bind(kick.actor().named())
            .bind(now)
            .execute(&mut *tx)
            .await?;
        set_gate(&mut tx, &server, &target, to, now).await?;
        let action = match anyway {
            true => Action::MemberAdmitOverride,
            false => Action::MemberAdmit,
        };
        audit::record(
            &mut tx,
            Entry::new(&server, kick.actor(), action)
                .target(Target::user(&target))
                .details(Details::new().set("state", gate_word(to))),
        )
        .await?;
    }
    let notice = match (from, to) {
        (Gate::Pending | Gate::Held, Gate::In) => {
            post_system(
                &mut tx,
                &server,
                &target,
                SystemKind::Join,
                state.clock.unix(),
            )
            .await?
        }
        (_, _) => None,
    };
    let gate = moved_gate(db, &mut tx, &server, &target, to, now).await?;
    tx.commit().await?;
    if from != to {
        if to == Gate::In {
            announce_join(
                &state,
                &server,
                access.lite().creator.as_deref(),
                &target,
                notice,
            )
            .await?;
        }
        announce_gate(&state, &server, &target, &gate);
        announce_count(&state, &server).await;
    }
    Ok(Json(gate))
}

fn gate_word(gate: Gate) -> &'static str {
    match gate {
        Gate::In => "in",
        Gate::Pending => "pending",
        Gate::Held => "held",
        Gate::RulesLock => "rules",
    }
}

/// Body of `POST /servers/{name}/waiting/{username}/hold`.
#[derive(Default, Deserialize, ToSchema)]
#[serde(default)]
pub struct HoldReq {
    /// Why, shown to the server's moderators; up to 300 characters.
    pub reason: Option<String>,
}

/// Send a member to the waiting room
///
/// Holds a member: they keep their membership and rank but act and see only as a member who
/// waits, until a moderator lets them in. Checking again, leaving and rejoining, and the site
/// switch do not end a hold. Works on any server, with or without onboarding. Requires Kick and
/// ranking above the member. Audited (`member.hold`). General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/waiting/{username}/hold", tag = "Moderation",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("username" = String, Path, description = "The member, case-insensitive")),
    request_body(content = Option<HoldReq>, description = "Optional"),
    responses((status = 200, description = "The member is held", body = MemberGate),
              (status = 400, description = "The reason is too long", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Kick, or `You can't moderate this member`", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or not a member", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn hold(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
    body: Option<Json<HoldReq>>,
) -> Result<Json<MemberGate>, ApiError> {
    let reason = body
        .and_then(|Json(b)| b.reason)
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty());
    if reason
        .as_ref()
        .is_some_and(|r| r.chars().count() > REASON_MAX)
    {
        return Err(ApiError::invalid("The reason is too long", "reason"));
    }
    let target = username.to_lowercase();
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let granted = access.grant::<grants::Kick>(db).await?;
    let kick = granted.moderate(db, &target).await?.acting();
    if !granted.has_member(db, &target).await? {
        return Err(crate::api::access::not_found());
    }
    let now = state.clock.unix();
    let mut tx = db.begin().await?;
    let gate = hold_in(db, &mut tx, &kick, Holder::Moderator, reason, now).await?;
    tx.commit().await?;
    held(&state, &kick, &gate).await;
    Ok(Json(gate))
}

/// Who holds a member: a moderator, or an automation for its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    Moderator,
    Automation,
}

/// Holds the member of `kick` on the caller's transaction, with its audit entry, as
/// `hold_kind` `moderator` or `automation`. Tell everyone with `held` once it commits.
pub(crate) async fn hold_in(
    db: &Db,
    conn: &mut AnyConnection,
    kick: &grants::Acting<grants::Kick>,
    holder: Holder,
    reason: Option<String>,
    now: i64,
) -> Result<MemberGate, ApiError> {
    let (server, target) = (kick.server(), kick.target());
    lock_server(&mut *conn, server).await?;
    let (kind, by) = match holder {
        Holder::Moderator => ("moderator", kick.actor().named().map(str::to_string)),
        Holder::Automation => ("automation", kick.actor().by()),
    };
    sqlx::query("INSERT INTO member_onboarding(server, username, hold_kind, held_by, held_at, hold_reason, grandfathered, created_at) VALUES($1, $2, $6, $3, $4, $5, 1, $4) ON CONFLICT(server, username) DO UPDATE SET hold_kind = excluded.hold_kind, held_by = excluded.held_by, held_at = excluded.held_at, hold_reason = excluded.hold_reason")
        .bind(server)
        .bind(target)
        .bind(by)
        .bind(now)
        .bind(reason.as_deref())
        .bind(kind)
        .execute(&mut *conn)
        .await?;
    set_gate(&mut *conn, server, target, Gate::Held, now).await?;
    audit::record(
        &mut *conn,
        Entry::new(server, kick.actor(), Action::MemberHold)
            .target(Target::user(target))
            .details(Details::new().set_some("reason", reason)),
    )
    .await?;
    moved_gate(db, &mut *conn, server, target, Gate::Held, now).await
}

/// The gate and waiting count events of a hold `hold_in` made.
pub(crate) async fn held(state: &AppState, kick: &grants::Acting<grants::Kick>, gate: &MemberGate) {
    announce_gate(state, kick.server(), kick.target(), gate);
    announce_count(state, kick.server()).await;
}

#[cfg(test)]
mod tests;
