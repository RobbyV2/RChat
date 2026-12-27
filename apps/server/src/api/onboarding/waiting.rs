//! The waiting list of a server: members who are not let in yet, as Kick holders see them, and
//! the two moderator steps on them: Let in, and Send to the waiting room (a hold).

use crate::api::SettingsExt as _;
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
    /// Staff safety removed their privileges. Only Restore can release this hold.
    pub quarantined: bool,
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
        let f = facts(db, &mut conn, server, name, gate, kept.as_ref(), now).await?;
        let (reason, snapshot) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT hold_reason, hold_snapshot FROM member_onboarding WHERE server = $1 AND username = $2",
        )
        .bind(server)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?.unwrap_or_default();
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
            quarantined: snapshot.is_some(),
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
    let f = facts(db, &mut *conn, server, username, gate, kept.as_ref(), now).await?;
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
    if snapshot(&mut tx, &server, &target).await?.is_some() {
        return Err(ApiError::perm(
            "Use Restore to release a quarantine",
            "ManageAdmins",
        ));
    }
    let config = match on {
        true => config_of(&mut tx, &server)
            .await?
            .map(|(c, _)| c)
            .unwrap_or_default(),
        false => Default::default(),
    };
    let kept = kept(db, &mut tx, &server, &target).await?;
    let f = facts(db, &mut tx, &server, &target, from, kept.as_ref(), now).await?;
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

pub(crate) async fn snapshot(
    conn: &mut AnyConnection,
    server: &str,
    target: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT hold_snapshot FROM member_onboarding WHERE server = $1 AND username = $2 AND hold_snapshot IS NOT NULL")
        .bind(server).bind(target).fetch_optional(conn).await
}

pub(crate) async fn announce_standing(
    state: &AppState,
    server: &str,
    target: &str,
    is_admin: bool,
    perms: i64,
) {
    state.hub.broadcast(WsEvent::AdminChanged {
        server: server.to_string(),
        username: target.to_string(),
        is_admin,
        perms,
    });
    crate::api::servers::announce_member_roles(state, server, target).await;
}

/// Restore a quarantined member
///
/// Returns the saved admin flag, permissions and surviving roles, and releases the hold in
/// one step. Requires the creator or Manage admins and permission to grant what is restored.
/// Also works with onboarding and automations turned off. Audited as `member.restore`.
#[utoipa::path(post, path = "/api/v1/servers/{name}/waiting/{username}/restore", tag = "Moderation",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("username" = String, Path, description = "The member, case-insensitive")),
    responses((status = 200, description = "Member restored", body = MemberGate),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing permission to restore this member", body = ApiErrorBody),
              (status = 404, description = "No access to the server, or no quarantined member", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn restore_quarantine(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
) -> Result<Json<MemberGate>, ApiError> {
    use crate::api::access::{not_found, perms::ALL_PERMS};
    use crate::api::servers;
    use rchat_automation::safety::Snapshot;

    let target = username.to_lowercase();
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let manage = access.grant::<grants::ManageAdmins>(db).await?;
    let server = manage.server();
    let now = state.clock.unix();
    let mut edit = manage.editing(db).await?;
    let actor = edit.actor().clone();
    let tx = edit.conn();
    if target == user.username
        || !access.member_in(&mut *tx, &target).await?
        || stored_gate(&mut *tx, server, &target).await? != Gate::Held
    {
        return Err(not_found());
    }
    let raw = snapshot(&mut *tx, server, &target)
        .await?
        .ok_or_else(not_found)?;
    let saved: Snapshot = serde_json::from_str(&raw).map_err(ApiError::internal)?;
    // A full admin is stored with zero explicit bits. Check the role definitions as they
    // stand now, since a role may have changed or been deleted during the hold.
    let mut grant = if saved.is_admin && saved.perms == 0 {
        ALL_PERMS
    } else {
        saved.perms as i64
    };
    let mut roles = Vec::new();
    for id in saved.roles {
        if let Some(bits) =
            sqlx::query_scalar::<_, i64>("SELECT perms FROM roles WHERE server = $1 AND id = $2")
                .bind(server)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
        {
            grant |= bits;
            roles.push(id);
        }
    }
    let creator =
        sqlx::query_scalar::<_, Option<String>>("SELECT creator FROM servers WHERE name = $1")
            .bind(server)
            .fetch_one(&mut *tx)
            .await?;
    if creator.as_deref() != Some(&user.username) {
        edit.require_grant(grant).await?;
    }
    let tx = edit.conn();
    crate::fed::rooms::require_mutable(tx, server).await?;
    sqlx::query("UPDATE members SET is_admin = $3, perms = $4 WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(&target)
        .bind(i64::from(saved.is_admin))
        .bind(saved.perms as i64)
        .execute(&mut *tx)
        .await?;
    let by = actor.by();
    for id in roles {
        servers::grant_role(&mut *tx, server, &target, id, by.as_deref()).await?;
    }
    sqlx::query("UPDATE member_onboarding SET hold_kind = NULL, held_by = NULL, held_at = NULL, hold_reason = NULL, hold_snapshot = NULL, approved_by = $3, approved_at = $4 WHERE server = $1 AND username = $2")
        .bind(server).bind(&target).bind(actor.named()).bind(now).execute(&mut *tx).await?;
    set_gate(&mut *tx, server, &target, Gate::In, now).await?;
    audit::record(
        &mut *tx,
        Entry::new(server, &actor, Action::MemberRestore).target(Target::user(&target)),
    )
    .await?;
    edit.commit().await?;
    let gate = MemberGate {
        state: GateState::In,
        missing: Vec::new(),
    };
    announce_gate(&state, server, &target, &gate);
    announce_count(&state, server).await;
    announce_standing(&state, server, &target, saved.is_admin, saved.perms as i64).await;
    Ok(Json(gate))
}

/// Only people who joined before this cut-off are covered by the confirmation.
#[derive(Deserialize, ToSchema)]
pub struct AdmitAllReq {
    /// Exclusive upper bound on join time, in Unix seconds.
    pub before: i64,
}

/// How many pending members were admitted by this request.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdmitAllResult {
    /// Number admitted, between 0 and 500.
    pub count: i64,
}

/// Let pending members in
///
/// Lets in up to 500 pending members who joined before the confirmed time, oldest first.
/// Requires Kick and a higher rank than each admitted member. Skips holds and rules locks.
/// Records one `member.admit_all` entry with the number admitted. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/waiting/admit_all", tag = "Moderation",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = AdmitAllReq,
    responses((status = 200, description = "Number let in", body = AdmitAllResult),
              (status = 400, description = "Invalid request", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Kick", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admit_all(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<AdmitAllReq>,
) -> Result<Json<AdmitAllResult>, ApiError> {
    use crate::api::access::{plain_member_perms_in, ranks};
    use rchat_perms::{
        Mask,
        hier::{self, Actor, Tier},
    };
    const CAP: usize = 500;
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let granted = access.grant::<grants::Kick>(db).await?;
    let server = granted.server();
    let mine = access.actor(db).await?;
    let now = state.clock.unix();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let guard = ranks::guard_in(&mut *tx, server).await?;
    let member = ranks::rank_in(&mut tx, server, &user.username).await?;
    let actor = Actor {
        rank: if mine.rank.tier == Tier::Staff {
            mine.rank
        } else {
            member
        },
        bits: mine.bits,
    };
    let mut staff = false;
    let mut admitted = Vec::new();
    let mut after = (i64::MIN, String::new());
    // The limit is on admissions. A high-ranked member at the head of the queue must
    // never prevent the next page of eligible members from being seen.
    while admitted.len() < CAP {
        let rows = sqlx::query("SELECT username, joined_at FROM members WHERE server = $1 AND gate = 1 AND joined_at < $2 AND (joined_at, username) > ($3, $4) ORDER BY joined_at, username LIMIT 500")
            .bind(server).bind(req.before).bind(after.0).bind(&after.1)
            .fetch_all(&mut *tx).await?;
        let names = rows
            .iter()
            .map(|r| r.try_get::<String, _>(0))
            .collect::<sqlx::Result<Vec<_>>>()?;
        let placed = ranks::ranks_in(&mut tx, server, &names).await?;
        for (row, name) in rows.iter().zip(names) {
            after = (row.try_get(1)?, name.clone());
            if name == user.username || !hier::outranks(&actor.rank, &placed[&name]) {
                continue;
            }
            if guard {
                let other = Actor {
                    rank: placed[&name],
                    bits: plain_member_perms_in(&mut tx, server, &name).await? as Mask,
                };
                if !hier::may_moderate(&actor, &other, 0, true) {
                    continue;
                }
            }
            staff |= !hier::outranks(&member, &placed[&name]);
            let by = granted.actor().clone().staff_if(staff);
            sqlx::query("UPDATE member_onboarding SET approved_by = $3, approved_at = $4 WHERE server = $1 AND username = $2")
                .bind(server).bind(&name).bind(by.named()).bind(now).execute(&mut *tx).await?;
            set_gate(&mut tx, server, &name, Gate::In, now).await?;
            let notice = post_system(&mut tx, server, &name, SystemKind::Join, now).await?;
            admitted.push((name, notice));
            if admitted.len() == CAP {
                break;
            }
        }
        if rows.len() < CAP {
            break;
        }
    }
    let count = admitted.len() as i64;
    if count > 0 {
        let by = granted.actor().clone().staff_if(staff);
        audit::record(
            &mut tx,
            Entry::new(server, &by, Action::MemberAdmitAll)
                .details(Details::new().set("count", count)),
        )
        .await?;
    }
    tx.commit().await?;
    let gate = MemberGate {
        state: GateState::In,
        missing: Vec::new(),
    };
    for (name, notice) in admitted {
        announce_gate(&state, server, &name, &gate);
        if let Err(e) = announce_join(
            &state,
            server,
            access.lite().creator.as_deref(),
            &name,
            notice,
        )
        .await
        {
            tracing::warn!("failed to announce a bulk admission in {server}: {e:?}");
        }
    }
    if count > 0 {
        announce_count(&state, server).await;
    }
    Ok(Json(AdmitAllResult { count }))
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
