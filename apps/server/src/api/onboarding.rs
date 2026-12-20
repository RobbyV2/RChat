use crate::api::SettingsExt as _;
use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use rchat_automation::model::Id;
use rchat_automation::onboarding::{self, Onboarding};
use rchat_perms::Mask;
use rchat_settings::features::ServerOnboarding as Switch;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::switches::On;
use crate::api::access::{Proof, ServerAccess, grants, resolve_server};
use crate::api::audit::{self, Action, Details, Entry};
use crate::api::servers::{guard_rchat, invite_password, roles_beyond};
use crate::api::{
    ApiError, ApiErrorBody, Authed, MaybeAuthed, Problem, ProfanityTarget, ReasonKind, Settings,
    header_grants, require_guest_ok,
};
use crate::db::{Db, lock_server};
use crate::state::AppState;
use crate::ws::WsEvent;

/// A server's onboarding: the steps people take to join it and the welcome they see.
#[derive(Serialize, ToSchema)]
pub struct ServerOnboarding {
    /// Whether onboarding is on.
    pub enabled: bool,
    /// Goes up by one on every save.
    pub version: i64,
    /// Goes up when the list of rules changes.
    pub rules_version: i64,
    /// The rules, questions, application, welcome, requirements and channels. `may_give` is
    /// empty unless the caller holds Manage automations.
    pub config: Onboarding,
    /// Who saved it last; for callers with Manage automations, and empty for staff.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// `ok`, or `paused` while its owner lacks a right it needs; for callers with Manage
    /// automations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Why it is paused; for callers with Manage automations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// For a member: where they stand, what is left, and what they agreed to and answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = members::MyOnboarding, required = false)]
    pub me: Option<members::MyOnboarding>,
    /// The proof-of-work choices and exemptions for a hosted manager, while enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<members::proof::ProofOptions>,
}

/// What a server keeps of its onboarding.
#[derive(Default)]
struct Stored {
    config: Onboarding,
    version: i64,
    rules_version: i64,
    owner: Option<String>,
    status: Option<String>,
    status_detail: Option<String>,
}

/// What `server` keeps, read while server onboarding is on.
async fn stored<'e, E: sqlx::Executor<'e, Database = sqlx::Any>>(
    ex: E,
    _on: &On<'_, Switch>,
    server: &str,
) -> Result<Stored, ApiError> {
    let row = sqlx::query("SELECT config, version, rules_version, owner, status, status_detail FROM server_onboarding WHERE server = $1")
        .bind(server)
        .fetch_optional(ex)
        .await?;
    let Some(r) = row else {
        return Ok(Stored::default());
    };
    let config: String = r.try_get(0)?;
    Ok(Stored {
        config: serde_json::from_str(&config).map_err(ApiError::internal)?,
        version: r.try_get(1)?,
        rules_version: r.try_get(2)?,
        owner: r.try_get(3)?,
        status: r.try_get(4)?,
        status_detail: r.try_get(5)?,
    })
}

/// `Ok(None)` for a refusal of the caller's rights, so a read can leave out what needs them.
fn unless_refused<T>(held: Result<T, ApiError>) -> Result<Option<T>, ApiError> {
    match held {
        Ok(granted) => Ok(Some(granted)),
        Err(e)
            if e.reason()
                .is_some_and(|r| matches!(r.kind, ReasonKind::Perm | ReasonKind::Locked)) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Read a server's onboarding
///
/// Returns the steps people take to join the server and the welcome they see: the rules,
/// questions, application prompts, welcome, requirements and the channels it names, with
/// `version` and `rules_version`. Anyone who can see the server may read it, including guests
/// when guest access is on and people holding the server's password or an invite through
/// `X-Invite-Password`. Callers with Manage automations also get `owner`, `status`,
/// `status_detail` and the roles marked in `may_give`. Answers 404 while the site has server
/// onboarding off. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/onboarding", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"),
           ("X-Invite-Password" = Option<String>, Header, description = "Percent-encoded server password or invite code"),
           ("X-Guest-Grant" = Option<String>, Header, description = "Guest grants, comma-separated")),
    responses((status = 200, description = "The server's onboarding", body = ServerOnboarding),
              (status = 401, description = "Guest access is disabled (no or unknown token)", body = ApiErrorBody),
              (status = 403, description = "You are banned from this server", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn get_onboarding(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<ServerOnboarding>, ApiError> {
    let db = &state.read();
    require_guest_ok(db, viewer.as_ref()).await?;
    let given = invite_password(&headers);
    let grants = match viewer {
        Some(_) => Vec::new(),
        None => header_grants(&headers),
    };
    let proof = match given.as_deref() {
        Some(password) => Proof::password(Some(password)).and_grants(grants, &state.limits),
        None => Proof::grants(grants, &state.limits),
    };
    let access = resolve_server(db, &name, viewer.as_ref(), &proof).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let manage = unless_refused(access.grant::<grants::ManageAutomations>(db).await)?;
    let Stored {
        mut config,
        version,
        rules_version,
        owner,
        status,
        status_detail,
    } = stored(db, &on, access.name()).await?;
    let me = match (&viewer, access.is_member()) {
        (Some(user), true) => {
            Some(members::mine(db, &access, &config, &user.username, state.clock.unix()).await?)
        }
        (_, _) => None,
    };
    let proof = if manage.is_some() {
        members::proof::options(&state).await
    } else {
        None
    };
    let (owner, status, status_detail) = match manage {
        Some(_) => (
            owner,
            Some(status.unwrap_or_else(|| "ok".to_string())),
            status_detail,
        ),
        None => {
            config.may_give.clear();
            (None, None, None)
        }
    };
    Ok(Json(ServerOnboarding {
        enabled: config.enabled,
        version,
        rules_version,
        config,
        owner,
        status,
        status_detail,
        me,
        proof,
    }))
}

/// What a config saved by the viewer may name: the server's text channels and the ones the
/// viewer can view, its roles with their bits, and the viewer's bits.
async fn place_of(db: &Db, access: &ServerAccess) -> Result<onboarding::Server, ApiError> {
    let text: BTreeSet<i64> =
        sqlx::query("SELECT id FROM channels WHERE server = $1 AND kind = 'text'")
            .bind(access.name())
            .fetch_all(db)
            .await?
            .iter()
            .map(|r| r.try_get(0))
            .collect::<sqlx::Result<_>>()?;
    let rights = access.channel_rights(db).await?;
    let roles: BTreeMap<Id, Mask> = sqlx::query("SELECT id, perms FROM roles WHERE server = $1")
        .bind(access.name())
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| Ok((Id::Num(r.try_get(0)?), r.try_get::<i64, _>(1)? as Mask)))
        .collect::<sqlx::Result<_>>()?;
    Ok(onboarding::Server {
        views: text
            .iter()
            .filter(|id| rights.shows(**id))
            .map(|id| Id::Num(*id))
            .collect(),
        text_channels: text.into_iter().map(Id::Num).collect(),
        roles,
        owner_bits: access.perms(db).await? as Mask,
    })
}

fn problem(path: &str, reason: impl Serialize) -> Problem {
    Problem {
        path: path.to_string(),
        reason: serde_json::to_value(reason)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
    }
}

/// What is wrong with `config` saved by the viewer: the shared rules, the role checks of
/// `assign_role` for every role a choice gives, and the instance's profanity filter.
async fn problems_of(
    db: &Db,
    access: &ServerAccess,
    config: &Onboarding,
) -> Result<Vec<Problem>, ApiError> {
    let place = place_of(db, access).await?;
    let mut out: Vec<Problem> = onboarding::validate(config, &place)
        .into_iter()
        .map(|p| problem(&p.path, p.reason))
        .collect();
    let config = &onboarding::normalized(config);
    let given: Vec<(String, i64, i64)> = config
        .questions
        .iter()
        .enumerate()
        .flat_map(|(i, q)| {
            q.options.iter().enumerate().flat_map(move |(j, o)| {
                o.roles
                    .iter()
                    .enumerate()
                    .filter_map(move |(k, role)| match role {
                        Id::Num(id) => Some((format!("questions.{i}.options.{j}.roles.{k}"), *id)),
                        Id::Str(_) => None,
                    })
            })
        })
        .filter_map(|(path, id)| {
            let bits = *place.roles.get(&Id::Num(id))?;
            Some((path, id, bits as i64))
        })
        .collect();
    let roles: Vec<(i64, i64)> = given.iter().map(|(_, id, bits)| (*id, *bits)).collect();
    let beyond = roles_beyond(db, access, &roles).await?;
    for (path, id, _) in &given {
        if beyond.contains(id) && !out.iter().any(|p| &p.path == path) {
            out.push(problem(
                path,
                rchat_automation::validate::Reason::OwnerCantGrant,
            ));
        }
    }
    let settings = Settings::cached(db).await;
    for (path, text) in onboarding::texts(config) {
        if settings.blocks(ProfanityTarget::ChannelTopics, text) {
            out.push(Problem {
                path,
                reason: "blocked".to_string(),
            });
        }
    }
    Ok(out)
}

/// The roles `after` marks in `may_give` that `before` didn't: marking one needs Manage admins.
fn marked(
    before: &Onboarding,
    after: &Onboarding,
    admins: Option<&grants::Granted<'_, grants::ManageAdmins>>,
) -> Result<Vec<i64>, ApiError> {
    let added: Vec<i64> = after
        .may_give
        .iter()
        .filter(|id| !before.may_give.contains(id))
        .filter_map(|id| match id {
            Id::Num(id) => Some(*id),
            Id::Str(_) => None,
        })
        .collect();
    match (added.is_empty(), admins) {
        (true, _) | (false, Some(_)) => Ok(added),
        (false, None) => Err(ApiError::perm("Missing permission", "ManageAdmins")),
    }
}

/// Save a server's onboarding
///
/// Replaces the whole config. Every channel it names must be a text channel of the server you
/// can view, every role one of its roles other than @everyone that you could assign, and a
/// role a choice gives may carry no permission beyond Mention everyone unless it is marked in
/// `may_give`, which needs Manage admins. Text goes through the instance's profanity filter.
/// Problems come back together in `reason.problems`. You become the config's owner,
/// `version` goes up by one and `rules_version` goes up when the rules change. Requires Manage
/// automations and Manage channels. Audited; emits `onboarding_changed`. Answers 404 while the
/// site has server onboarding off. Strict rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/servers/{name}/onboarding", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = Onboarding,
    responses((status = 200, description = "The saved onboarding", body = ServerOnboarding),
              (status = 400, description = "Problems with the config, listed in `reason.problems`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, Manage channels or Manage admins, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn put_onboarding(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(config): Json<Onboarding>,
) -> Result<Json<ServerOnboarding>, ApiError> {
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    guard_rchat(db, access.name()).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let automations = access.grant::<grants::ManageAutomations>(db).await?;
    let channels = access.grant::<grants::ManageChannels>(db).await?;
    let admins = unless_refused(access.grant::<grants::ManageAdmins>(db).await)?;
    marked(
        &stored(db, &on, access.name()).await?.config,
        &onboarding::normalized(&config),
        admins.as_ref(),
    )?;
    let problems = problems_of(db, &access, &config).await?;
    if !problems.is_empty() {
        return Err(ApiError::problems(
            "Fix the problems in the onboarding",
            "config",
            problems,
        ));
    }
    let saved = save(
        &state,
        &on,
        &automations,
        &channels,
        admins.as_ref(),
        onboarding::normalized(&config),
    )
    .await?;
    Ok(Json(saved))
}

async fn save(
    state: &AppState,
    on: &On<'_, Switch>,
    automations: &grants::Granted<'_, grants::ManageAutomations>,
    _channels: &grants::Granted<'_, grants::ManageChannels>,
    admins: Option<&grants::Granted<'_, grants::ManageAdmins>>,
    mut config: Onboarding,
) -> Result<ServerOnboarding, ApiError> {
    let server = automations.server();
    let actor = automations.actor();
    let settings = crate::api::trust::settings::PowSettings::cached(&state.db, &state.limits).await;
    if config.requirements.pow_work > 0 {
        config.requirements.pow_work = config
            .requirements
            .pow_work
            .clamp(settings.core.work_general, settings.core.work_max);
    }
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let before = stored(&mut *tx, on, server).await?;
    let given = marked(&before.config, &config, admins)?;
    let version = before.version + 1;
    let rules_version = match onboarding::rules_changed(&before.config.rules, &config.rules) {
        true => before.rules_version + 1,
        false => before.rules_version,
    };
    config.rules.version = u32::try_from(rules_version).map_err(ApiError::internal)?;
    let body = serde_json::to_string(&config).map_err(ApiError::internal)?;
    let pending_view = serde_json::to_value(config.pending_view)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    sqlx::query("INSERT INTO server_onboarding(server, enabled, pending_view, config, rules_version, owner, status, status_detail, version, updated_by, updated_at) VALUES($1, $2, $3, $4, $5, $6, 'ok', NULL, $7, $6, $8) ON CONFLICT(server) DO UPDATE SET enabled = excluded.enabled, pending_view = excluded.pending_view, config = excluded.config, rules_version = excluded.rules_version, owner = excluded.owner, status = excluded.status, status_detail = excluded.status_detail, version = excluded.version, updated_by = excluded.updated_by, updated_at = excluded.updated_at")
        .bind(server)
        .bind(i64::from(config.enabled))
        .bind(&pending_view)
        .bind(&body)
        .bind(rules_version)
        .bind(actor.named())
        .bind(version)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        Entry::new(server, actor, Action::OnboardingUpdate).details(
            Details::new()
                .set("version", version)
                .set("rules_version", rules_version)
                .set("enabled", config.enabled)
                .set_some("may_give", (!given.is_empty()).then_some(given)),
        ),
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::OnboardingChanged {
        server: server.to_string(),
        version,
    });
    Ok(ServerOnboarding {
        enabled: config.enabled,
        version,
        rules_version,
        owner: actor.named().map(str::to_string),
        status: Some("ok".to_string()),
        status_detail: None,
        config,
        me: None,
        proof: members::proof::options(state).await,
    })
}

/// Body of `POST /servers/{name}/onboarding/reprompt`.
#[derive(Default, Deserialize, ToSchema)]
#[serde(default)]
pub struct RepromptReq {
    /// Also keep members from acting until they agree (their views stay), except members who
    /// manage the server's people and members you don't rank above.
    pub hold: bool,
}

/// Ask everyone to agree to the rules again
///
/// Raises the rules version, so every member who agreed to an earlier one, and every member who
/// was there before onboarding, is asked again by a banner. With `hold`, members you rank above
/// who don't hold Manage admins, Kick or Delete server (nor are admins) are also locked until
/// they agree: they keep every view but can't act. Requires Manage automations. Audited
/// (`server.onboarding_reprompt`); emits `onboarding_changed` and, to each locked member,
/// `member_gate`. Answers 400 when there are no rules and 404 while the site has server
/// onboarding off. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/reprompt", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body(content = Option<RepromptReq>, description = "Optional"),
    responses((status = 200, description = "The onboarding with its new rules version", body = ServerOnboarding),
              (status = 400, description = "`There are no rules to agree to`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage automations, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn reprompt(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    body: Option<Json<RepromptReq>>,
) -> Result<Json<ServerOnboarding>, ApiError> {
    let hold = body.is_some_and(|Json(b)| b.hold);
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    guard_rchat(db, access.name()).await?;
    let switches = access.switches(&Settings::cached(db).await);
    let on = switches.on::<Switch>()?;
    let automations = access.grant::<grants::ManageAutomations>(db).await?;
    let server = automations.server();
    let now = state.clock.unix();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let Stored {
        mut config,
        version,
        rules_version,
        owner,
        status,
        status_detail,
    } = stored(&mut *tx, &on, server).await?;
    if config.rules.items.is_empty() {
        return Err(ApiError::invalid("There are no rules to agree to", "rules"));
    }
    let (version, rules_version) = (version + 1, rules_version + 1);
    config.rules.version = u32::try_from(rules_version).map_err(ApiError::internal)?;
    let body = serde_json::to_string(&config).map_err(ApiError::internal)?;
    sqlx::query("UPDATE server_onboarding SET config = $2, rules_version = $3, version = $4, updated_at = $5 WHERE server = $1")
        .bind(server)
        .bind(&body)
        .bind(rules_version)
        .bind(version)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        Entry::new(server, automations.actor(), Action::OnboardingReprompt).details(
            Details::new()
                .set("rules_version", rules_version)
                .set("hold", hold),
        ),
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::OnboardingChanged {
        server: server.to_string(),
        version,
    });
    if hold {
        members::lock_behind(&state, &access, rules_version).await?;
    }
    Ok(Json(ServerOnboarding {
        enabled: config.enabled,
        version,
        rules_version,
        config,
        owner,
        status: Some(status.unwrap_or_else(|| "ok".to_string())),
        status_detail,
        me: None,
        proof: members::proof::options(&state).await,
    }))
}

/// Opens the approval window of the server `manage` changes until `until` (Unix seconds,
/// `servers.raid_until`), audited as its actor: everyone who joins while it lasts keeps needing
/// a moderator's approval while onboarding is on. False when a window already lasts as long.
pub(crate) async fn approval_window(
    db: &Db,
    manage: &grants::Managing<'_, grants::Kick>,
    until: i64,
) -> Result<bool, ApiError> {
    let server = manage.server();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let opened = sqlx::query(
        "UPDATE servers SET raid_until = $2 WHERE name = $1 AND (raid_until IS NULL OR raid_until < $2)",
    )
    .bind(server)
    .bind(until)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if opened {
        audit::record(
            &mut tx,
            Entry::new(server, manage.actor(), Action::ApprovalWindow)
                .details(Details::new().set("until", until)),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(opened)
}

pub mod members;
#[cfg(test)]
mod tests;
pub mod waiting;
