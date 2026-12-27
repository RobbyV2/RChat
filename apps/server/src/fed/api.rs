//! Local views over federation health. Looking at status never contacts a remote
//! instance, and only a site administrator can read the cause of a closed gate.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
use rchat_fed::{
    health::{self, Dir, Event, Gate, Op, Why},
    levels::Service,
    negotiate::{Gap, service_use},
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::{
    api::{
        ApiError, ApiErrorBody, Authed, MaybeAuthed, Settings, SettingsExt,
        access::not_found,
        admin::SiteAdmin,
        admin_users::protections::check_admin,
        instance_audit,
        reauth::{self, AuthedSession, Purpose, ReAuthBody},
        require_guest_ok,
    },
    db,
    instance::Instance,
    state::AppState,
};

use super::peers::{self, Record, local_caps};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(super::lookup::routes())
        .merge(super::reports::routes())
        .merge(super::rooms::routes())
        .route("/fed/hosts/{host}", get(fed_status))
        .route("/admin/fed/hosts", get(fed_hosts))
        .route("/admin/fed/hosts/{host}/actions", post(fed_action))
}

/// Protocol discovery is a hint. The remote capabilities and policy used to
/// authorize a delivery come from a signed Hello exchange.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FedDiscovery {
    /// Absolute HTTPS base URL for calls between instances, ending in `/fed/`.
    pub endpoint: String,
    /// Major versions of the instance protocol supported by this build.
    pub majors: Vec<u32>,
    /// Feature names advertised for negotiation during Hello.
    pub features: Vec<String>,
}

pub(crate) fn discovery(instance: &Instance) -> Option<FedDiscovery> {
    if instance.keys.call_kids().len() > rchat_fed::limits::hello::CALL_KIDS_MAX {
        return None;
    }
    let origin = instance.public_url.as_ref()?.origin().ascii_serialization();
    let peer = rchat_fed::call::Origin::accept(&origin, &rchat_fed::call::Ports::Any).ok()?;
    Some(FedDiscovery {
        endpoint: format!("{}/fed/", peer.as_str()),
        majors: local_caps().majors.clone(),
        features: local_caps()
            .features
            .iter()
            .map(|f| f.name.clone())
            .collect(),
    })
}

/// Outbound service availability based on saved contact information and local policy.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct FedStatus {
    /// Remote hostname, including the port when it differs from 443.
    pub host: String,
    /// Remote instance's display name, if known.
    pub name: Option<String>,
    /// Whether any service is available. Null until this site has a record for the host.
    pub reachable: Option<bool>,
    /// Availability by service name. Empty for a host this site has never contacted.
    pub services: BTreeMap<String, bool>,
}

fn open(gate: Gate) -> bool {
    matches!(
        gate,
        Gate::Go
            | Gate::No {
                why: Why::Held | Why::Hello,
                ..
            }
    )
}

impl FedStatus {
    fn of(host: String, row: Option<Record>, now: i64) -> Self {
        let mut services = BTreeMap::new();
        let Some(row) = row else {
            return Self {
                host,
                name: None,
                reachable: None,
                services,
            };
        };
        for svc in [
            Service::Letters,
            Service::Invites,
            Service::Profiles,
            Service::Reports,
            Service::Directory,
            Service::Servers,
            Service::Rooms,
            Service::AppLinks,
            Service::Apps,
        ] {
            let gate = health::gate(&row.health, local_caps(), svc, Dir::Out, now, None);
            let enabled = svc.listed_by(local_caps())
                && open(gate)
                && row
                    .health
                    .caps
                    .as_ref()
                    .is_some_and(|caps| service_use(svc.needs(), local_caps(), caps).is_ok());
            services.insert(svc.name().to_string(), enabled);
        }
        let reachable = Some(services.values().any(|on| *on));
        Self {
            host,
            name: row.name,
            reachable,
            services,
        }
    }
}

/// Get the availability of another instance
///
/// Reads this site's saved state. An unknown host returns a null availability.
#[utoipa::path(get,path="/api/v1/fed/hosts/{host}",tag="Instance",
    params(("host"=String,Path,description="Host and optional port")),
    responses((status=200,description="Service availability",body=FedStatus),
              (status=404,description="Invalid host",body=ApiErrorBody)),
    security((),("bearer"=[])))]
pub(crate) async fn fed_status(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    Path(host): Path<String>,
) -> Result<Json<FedStatus>, ApiError> {
    require_guest_ok(&state.db, user.as_ref()).await?;
    let origin = peers::origin(&host).ok_or_else(not_found)?;
    let row = peers::read(&state.db, &host).await?;
    let allowed = row.as_ref().is_some_and(|row| row.allowed);
    let mut status = FedStatus::of(host, row, state.clock.unix());
    if !status.services.is_empty() {
        let settings = Settings::cached(&state.db).await;
        let letters = db::letters::remote_mode(&state.db).await?;
        let letters = db::setting_on(&state.db, "letters").await?
            && !matches!(letters.as_str(), "0" | "off")
            && (letters != "allowlist" || allowed);
        let rooms = super::rooms::allowed(&state.db, &origin, Dir::Out).await?;
        for (name, enabled) in &mut status.services {
            if !*enabled {
                continue;
            }
            *enabled &= settings.fed
                && (!settings.fed_allowlist || allowed)
                && match Service::from_name(name) {
                    Some(Service::Letters) => letters,
                    Some(Service::Invites) => settings.fed_invites,
                    Some(Service::Profiles) => settings.fed_profiles,
                    Some(Service::Directory) => settings.fed_directory,
                    Some(Service::Servers) => match super::servers::permitted(
                        &state.db,
                        &origin,
                        rchat_fed::servers::CALL,
                        Dir::Out,
                    )
                    .await
                    {
                        Ok(()) => true,
                        Err(e) if e.failed() => return Err(e),
                        Err(_) => false,
                    },
                    Some(Service::Rooms) => rooms,
                    Some(Service::Apps) => {
                        settings.workspace_apps && settings.apps_remote && allowed
                    }
                    Some(Service::AppLinks) => {
                        settings.workspace_apps && settings.app_links && allowed
                    }
                    _ => true,
                };
        }
        status.reachable = Some(status.services.values().any(|enabled| *enabled));
    }
    Ok(Json(status))
}

/// A site administrator's view of a link to another instance.
#[derive(Debug, Serialize, ToSchema)]
pub struct FedHost {
    /// Remote hostname and optional port.
    pub host: String,
    /// Last known display name of the remote instance.
    pub name: Option<String>,
    /// Last software version reported by the remote instance.
    pub version: Option<String>,
    /// Current link state, such as `ok`, `degraded`, `paused` or `blocked`.
    pub state: String,
    /// Explanation of the current state for the operator.
    pub notice: String,
    /// Unix time in seconds of the most recent contact in either direction, if any.
    pub last_contact: Option<i64>,
    /// Calls received during the current UTC day and the preceding six days.
    pub calls_in: i64,
    /// Calls sent during the current UTC day and the preceding six days.
    pub calls_out: i64,
    /// Whether a service needs a newer protocol version on this site.
    pub ours_old: bool,
    /// Services advertised in the peer's last recorded capabilities.
    pub services: Vec<String>,
    /// Whether this host is on the site's federation allow list.
    pub allowed: bool,
    /// Known and pending signing keys for this host.
    pub keys: Vec<FedHostKey>,
}

/// A remote signing key and the local history of its use.
#[derive(Debug, Serialize, ToSchema)]
pub struct FedHostKey {
    /// Key thumbprint used to identify the key in a trust decision.
    pub kid: String,
    /// Unix time in seconds when this instance first saw the key.
    pub first_seen: i64,
    /// Unix time in seconds of the most recent observation of the key.
    pub last_seen: i64,
    /// Whether the key is currently eligible to sign calls from this host.
    pub call_key: bool,
    /// Key state, one of `current`, `pending`, `seal_only` or `retired`.
    pub state: String,
    /// Whether the peer has proved possession of this key in its accepted key history.
    pub proven: bool,
    /// Previous state of a pending key that was retired or restricted to seals.
    pub was: Option<String>,
    /// Unix time in seconds of a verified Hello signed by this pending key, if any.
    pub proven_hello_at: Option<i64>,
    /// Unix time in seconds when the key was retired, if recorded.
    pub retired_at: Option<i64>,
}

fn host_keys(row: &Record) -> Vec<FedHostKey> {
    let h = &row.health;
    let pending = h.pending_keys.as_deref().unwrap_or_default();
    let keys = h
        .keys
        .keys()
        .chain(pending.iter().filter(|kid| !h.keys.contains_key(*kid)));
    keys.map(|kid| {
        let known = h.keys.get(kid);
        let ask = pending.contains(kid);
        let kind = match known {
            Some(k) if k.retired => "retired",
            Some(k) if k.seal_only => "seal_only",
            Some(_) => "current",
            None => "pending",
        };
        let first = known
            .map(|k| k.first)
            .or(h.pending_since)
            .unwrap_or_default();
        let proof = h
            .pending_proven
            .iter()
            .find(|p| p.kid == *kid)
            .map(|p| p.at);
        FedHostKey {
            kid: kid.clone(),
            first_seen: first,
            last_seen: proof
                .or_else(|| row.last_seen.get(kid).copied())
                .unwrap_or(first),
            call_key: row.current(kid),
            state: if ask { "pending" } else { kind }.to_string(),
            proven: known.is_some_and(|k| k.proven),
            was: (ask && matches!(kind, "retired" | "seal_only")).then(|| kind.to_string()),
            proven_hello_at: proof,
            retired_at: row.retired_at.get(kid).copied(),
        }
    })
    .collect()
}

impl FedHost {
    fn of(row: Record, now: i64) -> Self {
        let view = health::view(&row.health, local_caps(), now);
        let (calls_in, calls_out) = row.counts(now);
        let mut services = Vec::new();
        let mut ours_old = false;
        if let Some(caps) = row.health.caps.as_ref() {
            for item in &view.services {
                let svc = item.service;
                if svc == Service::Core || !svc.listed_by(caps) {
                    continue;
                }
                services.push(svc.name().into());
                if service_use(svc.needs(), local_caps(), caps)
                    .is_err_and(|n| n.gap == Gap::OursOld)
                {
                    ours_old = true;
                }
            }
        }
        Self {
            allowed: row.allowed,
            keys: host_keys(&row),
            host: row.health.host,
            name: row.name,
            version: row.version,
            state: view.state.name().to_string(),
            notice: view.notice,
            last_contact: row.last_contact,
            calls_in,
            calls_out,
            ours_old,
            services,
        }
    }
}

/// A page of links to other instances, ordered by host.
#[derive(Debug, Serialize, ToSchema)]
pub struct FedHosts {
    /// Up to 50 hosts and their current connection details.
    pub items: Vec<FedHost>,
    /// Send this host as `cursor` for the next page. Null on the last page.
    pub next: Option<String>,
    /// Warning shown if this site's signing keys have all changed since its last check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_notice: Option<String>,
}

#[derive(Deserialize, IntoParams)]
pub struct FedQuery {
    /// Continue after this host.
    pub cursor: Option<String>,
}

/// List known instances
///
/// Each page contains up to 50 hosts with current compatibility and health notices.
#[utoipa::path(get,path="/api/v1/admin/fed/hosts",tag="Admin",params(FedQuery),
    responses((status=200,description="Known instances",body=FedHosts),
              (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn fed_hosts(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<FedQuery>,
) -> Result<Json<FedHosts>, ApiError> {
    SiteAdmin::of(user)?;
    let cursor = query.cursor.unwrap_or_default();
    if !cursor.is_empty() && peers::origin(&cursor).is_none() {
        return Err(ApiError::invalid("Invalid host cursor", "cursor"));
    }
    let rows =
        sqlx::query("SELECT host,record FROM fed_hosts WHERE host>$1 ORDER BY host LIMIT 51")
            .bind(cursor)
            .fetch_all(&state.db)
            .await?;
    let now = state.clock.unix();
    let mut items = Vec::new();
    for row in rows.iter().take(50) {
        let record = Record::decode(row.try_get("host")?, row.try_get("record")?)?;
        items.push(FedHost::of(record, now));
    }
    let next = if rows.len() > 50 {
        items.last().map(|row| row.host.clone())
    } else {
        None
    };
    let key_notice = (db::instance::setting(&state.db, "fed_key_notice")
        .await?
        .as_deref()
        == Some("1"))
    .then(|| rchat_fed::keys::SELF_CHECK_NOTICE.to_string());
    Ok(Json(FedHosts {
        items,
        next,
        key_notice,
    }))
}

/// An administrator's change to one remote instance's link or signing key.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FedAction {
    /// add, allow, unallow, block, block_in, unblock, retry, trust or distrust.
    pub action: String,
    /// Required for trust and distrust. The context is host, newline, then kid.
    pub kid: Option<String>,
    /// Confirmation for `trust` or `distrust`, bound to the host and key. Omit for other actions.
    pub reauth: Option<ReAuthBody>,
}

/// Control communication with an instance
///
/// Blocking either stops both directions or stops inbound calls only. Retry
/// resets temporary pauses and puts queued deliveries back up for negotiation.
#[utoipa::path(post,path="/api/v1/admin/fed/hosts/{host}/actions",tag="Admin",
    params(("host"=String,Path,description="Host and optional port")),
    request_body=FedAction,
    responses((status=200,description="Updated link",body=FedHost),
              (status=400,description="Unknown action",body=ApiErrorBody),
              (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn fed_action(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(host): Path<String>,
    Json(body): Json<FedAction>,
) -> Result<Json<FedHost>, ApiError> {
    let admin = SiteAdmin::of(session.user.clone())?;
    let origin = peers::origin(&host).ok_or_else(not_found)?;
    let existing = peers::read(&state.db, &host).await?;
    let action = body.action.as_str();
    if !matches!(action, "trust" | "distrust") && (body.kid.is_some() || body.reauth.is_some()) {
        return Err(ApiError::invalid(
            "Unexpected confirmation for this action",
            "action",
        ));
    }
    let mut proof = None;
    let key_error =
        || ApiError::invalid("Choose a current or pending key for this instance", "kid");
    let op = match action {
        "add" | "allow" | "unallow" => None,
        "block" => Some(Op::Block),
        "block_in" => Some(Op::BlockIn),
        "unblock" => Some(Op::Unblock),
        "retry" => Some(Op::Retry),
        "trust" | "distrust" => {
            let row = existing.as_ref().ok_or_else(not_found)?;
            let kid = body.kid.as_ref().ok_or_else(key_error)?;
            let trust = action == "trust";
            if (trust && !row.pending(kid)) || (!trust && !row.current(kid)) {
                return Err(key_error());
            }
            let key = format!("{host}\n{kid}");
            let purpose = if trust {
                Purpose::FedTrust { key }
            } else {
                Purpose::FedDistrust { key }
            };
            let reauth = body
                .reauth
                .ok_or_else(|| ApiError::invalid("Confirm this key change", "reauth"))?;
            reauth::check(&state, &session, reauth.try_into()?, purpose).await?;
            if trust {
                let checked = super::outgoing::probe(&state, &origin, row)
                    .await
                    .map_err(|_| {
                        ApiError::invalid("The instance did not confirm this key", "kid")
                    })?;
                if &checked.0.hello.signer != kid {
                    return Err(ApiError::invalid(
                        "The instance signed with a different key",
                        "kid",
                    ));
                }
                proof = Some(checked);
                Some(Op::Trust(kid.clone()))
            } else {
                Some(Op::Distrust(kid.clone()))
            }
        }
        _ => return Err(ApiError::invalid("Unknown instance action", "action")),
    };
    if existing.is_none() && !matches!(action, "add" | "allow" | "block" | "block_in") {
        return Err(not_found());
    }
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    if matches!(action, "trust" | "distrust") {
        check_admin(&mut tx, &session).await?;
    }
    let mut valid = true;
    let row = peers::edit(&mut tx, &host, now, |row| {
        if let Some((peer, keys)) = proof {
            valid = row.trust(peer, &keys, now);
        } else if let Some(op) = op {
            if let Op::Distrust(kid) = &op {
                valid = row.current(kid);
                row.health.next_hello = now;
            }
            row.apply(Event::Op(op), now);
        } else {
            if action != "add" {
                row.allowed = action == "allow";
            }
            row.health.next_hello = now;
        }
    })
    .await?;
    if !valid {
        return Err(key_error());
    }
    if matches!(action, "retry" | "unblock" | "allow" | "trust" | "add") {
        sqlx::query(
            "UPDATE letter_outbox SET next_at=$2 WHERE host=$1 AND state='pending' AND next_at>$2",
        )
        .bind(&host)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    instance_audit::record_in(
        &mut tx,
        &admin.user().username,
        &format!("fed.{}", body.action),
        Some(&host),
        serde_json::json!({"kid": body.kid}),
        now,
    )
    .await?;
    tx.commit().await?;
    // These controls should work even when no outbox job is due. Do the I/O
    // only after the audit and policy transaction committed.
    if matches!(action, "add" | "retry" | "unblock" | "allow") {
        let row = match super::outgoing::probe(&state, &origin, &row).await {
            Ok((peer, keys)) => {
                let at = state.clock.unix();
                peers::change(&state.db, &origin, at, |latest| {
                    if latest.health.blocked.is_none() && latest.allowed == row.allowed {
                        latest.hello(peer, &keys, Dir::Out, at);
                    }
                })
                .await?
            }
            Err(_) => peers::read(&state.db, &host).await?.unwrap_or(row),
        };
        return Ok(Json(FedHost::of(row, state.clock.unix())));
    }
    Ok(Json(FedHost::of(row, now)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, mem_user, temp_state};
    use rchat_fed::health::{Dir, Event, StrikeWhy};
    use rchat_fed::levels::Service;
    use rchat_fed::limits::strikes;

    fn admin() -> Authed {
        Authed(mem_user("root", true))
    }
    fn query() -> Query<FedQuery> {
        Query(FedQuery { cursor: None })
    }
    fn action(value: &str) -> Json<FedAction> {
        Json(FedAction {
            action: value.into(),
            kid: None,
            reauth: None,
        })
    }

    fn session(Authed(user): Authed) -> AuthedSession {
        AuthedSession(reauth::Session {
            user,
            token: String::new(),
            created_at: 0,
        })
    }

    #[tokio::test]
    async fn listed_letters_check_every_destination_and_keep_local_delivery() {
        use crate::api::test_util::each_db;
        use crate::db::letters::{SendInput, create};

        for (state, temp) in each_db("listed_letter_hosts").await {
            let db = &state.db;
            db::NewUser::plain("author").add(db).await;
            db::NewUser::plain("friend").add(db).await;
            let now = state.clock.unix();
            sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'letters_remote',$1,$2 FROM users WHERE username='author'")
                .bind(r#""listed""#).bind(now).execute(db).await.unwrap();
            let listed = peers::origin("school.example:8443").unwrap();
            let unlisted = peers::origin("outside.example").unwrap();
            peers::change(db, &listed, now, |row| row.allowed = true)
                .await
                .unwrap();
            peers::change(db, &unlisted, now, |_| {}).await.unwrap();
            let send = async |to: &str, hidden: Option<&str>| {
                let input = SendInput {
                    to: vec![to.into()],
                    cc: vec![],
                    bcc: hidden.into_iter().map(str::to_owned).collect(),
                    subject: "Class".into(),
                    body: "Today".into(),
                    files: vec![],
                };
                create(db, "author", &input, None, now).await
            };
            send("friend", None).await.unwrap();
            send(
                "teacher@school.example:8443",
                Some("class@school.example:8443"),
            )
            .await
            .unwrap();
            for hidden in ["name@outside.example", "other@school.example"] {
                assert!(matches!(
                    send("teacher@school.example:8443", Some(hidden)).await,
                    Err(sqlx::Error::Protocol(reason)) if reason == "letters_off"
                ));
            }
            peers::change(db, &listed, now, |row| row.allowed = false)
                .await
                .unwrap();
            assert!(send("teacher@school.example:8443", None).await.is_err());
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM letter_outbox")
                    .fetch_one(db)
                    .await
                    .unwrap(),
                1
            );
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn server_status_follows_the_outbound_host_list() {
        let (state, path) = temp_state("fed_server_status").await;
        let host = "holder.example";
        let peer = peers::origin(host).unwrap();
        peers::change(&state.db, &peer, state.clock.unix(), |row| {
            row.health.caps = Some(local_caps().clone());
        })
        .await
        .unwrap();
        let read = async || {
            fed_status(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("alice", false))),
                Path(host.into()),
            )
            .await
            .unwrap()
            .0
            .services
        };
        assert!(read().await["servers"]);
        crate::api::test_util::site_sets(&state, serde_json::json!({"fed_servers_out":"listed"}))
            .await;
        let blocked = read().await;
        assert!(!blocked["servers"]);
        assert!(blocked["invites"]);
        sqlx::query("INSERT INTO fed_server_policies VALUES ('servers.out','host',$1,'allow')")
            .bind(host)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(read().await["servers"]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn unknown_hosts_are_read_locally_and_administration_stays_private() {
        let (state, path) = temp_state("fed_notices").await;
        let host = "unknown.example:8443".to_string();
        let read = || {
            fed_status(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("alice", false))),
                Path(host.clone()),
            )
        };
        let unknown = read().await.unwrap().0;
        assert_eq!(unknown.reachable, None);
        assert!(unknown.services.is_empty());
        assert!(peers::read(&state.db, &host).await.unwrap().is_none());

        let peer = peers::origin(&host).unwrap();
        let now = state.clock.unix();
        peers::change(&state.db, &peer, now, |row| {
            for _ in 0..strikes::PAUSE_AT {
                row.apply(
                    Event::InStrike {
                        svc: Service::Core,
                        kid: "testing".into(),
                        why: StrikeWhy::Malformed,
                    },
                    now,
                );
            }
        })
        .await
        .unwrap();
        let rows = fed_hosts(State(state.clone()), admin(), query())
            .await
            .unwrap()
            .0;
        assert_eq!(rows.items.len(), 1);
        assert_eq!(rows.items[0].state, "halted");
        assert!(!rows.items[0].notice.is_empty());
        let local = serde_json::to_value(read().await.unwrap().0).unwrap();
        assert!(local.get("notice").is_none());
        assert!(local.get("state").is_none());
        let user = || Authed(mem_user("alice", false));
        let error = fed_hosts(State(state.clone()), user(), query())
            .await
            .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::NOT_FOUND);
        let error = fed_action(
            State(state.clone()),
            session(user()),
            Path(host.clone()),
            action("retry"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::NOT_FOUND);
        let row = fed_action(
            State(state.clone()),
            session(admin()),
            Path(host.clone()),
            action("retry"),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(row.state, "unknown");

        let blocked = fed_action(
            State(state.clone()),
            session(admin()),
            Path(host.clone()),
            action("block"),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(blocked.state, "blocked");
        assert_eq!(read().await.unwrap().0.reachable, Some(false));
        let row = peers::read(&state.db, &host).await.unwrap().unwrap();
        assert!(!health::needs_hello(&row.health, now));
        assert!(
            !health::gate(
                &row.health,
                local_caps(),
                Service::Letters,
                Dir::In,
                now,
                None
            )
            .go()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM instance_audit WHERE action='fed.block' AND target=$1"
            )
            .bind(&host)
            .fetch_one(&state.db)
            .await
            .unwrap(),
            1
        );
        done(state, path).await;
    }
}
