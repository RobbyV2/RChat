//! Home-server federation. Only signed protocol handlers construct a remote
//! actor. A local session never crosses the link and no remote identity has a
//! row in users. The hosted access gate still makes each permission decision.

#![allow(clippy::result_large_err)]

use std::{sync::LazyLock, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use prost::Message as _;
use rchat_fed::{
    call::Origin,
    health::Dir,
    limits::relay::BODY,
    pb::{
        self, JoinOutcome, JoinRequest, JoinResponse, LeaveRequest, LeaveResponse,
        join_request::How,
    },
    policy::{Mode, Policy, Rule, Scope},
    registry::budget_domain,
    servers::{CALL, JOIN, LEAVE, Membership, NOTICE, Status},
};
use rchat_wire::{FedServerMode, ReasonKind};
use sqlx::{AnyConnection, Row};
use tokio::time::Instant;

use super::{incoming, outgoing, peers};
use crate::{
    api::{
        self, ApiError, Authed, Settings, SettingsExt,
        access::{self, not_found},
        servers as hosted,
    },
    db::{self, AvatarKind, Db, User},
    limits::bucket::{Keyed, Policy as Budget},
    state::AppState,
};

pub(crate) mod activity;
pub(crate) mod capacity;
pub(crate) mod files;
pub(crate) mod management;
pub(crate) mod member;
mod notices;
pub(crate) mod outbox;
pub(crate) mod people;
pub(crate) mod relay;
pub(crate) mod search;
pub(crate) mod stream;
#[cfg(test)]
mod tests;
pub(crate) mod voice;

pub(super) fn protocol_routes() -> Router<AppState> {
    Router::new()
        .route(&format!("/fed{JOIN}"), post(join))
        .route(&format!("/fed{LEAVE}"), post(leave))
        .route(&format!("/fed{CALL}"), post(relay::call))
        .route(&format!("/fed{NOTICE}"), post(outbox::notice))
        .route(&format!("/fed{}", people::METHOD), post(people::receive))
        .merge(stream::protocol_routes())
        .merge(files::protocol_routes())
}

pub(crate) fn routes() -> Router<AppState> {
    management::routes()
        .merge(member::routes())
        .merge(files::routes())
}

fn proto(message: impl prost::Message) -> Response {
    if message.encoded_len() > BODY {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [(header::CONTENT_TYPE, "application/proto")],
        message.encode_to_vec(),
    )
        .into_response()
}

fn refusal(kind: &str, wait: Option<u64>) -> ApiError {
    use ReasonKind::*;
    let (code, message) = match kind {
        "servers_in_off" => (
            ServersInOff,
            "This instance does not accept members from other instances.",
        ),
        "servers_out_off" => (
            ServersOutOff,
            "Servers on other instances are turned off for this site.",
        ),
        "host_not_allowed" => (
            HostNotAllowed,
            "This site does not connect to that instance.",
        ),
        "host_refused" => (
            HostRefused,
            "That instance does not accept members from this site.",
        ),
        "account_not_allowed" => (
            AccountNotAllowed,
            "Servers on other instances are turned off for your account.",
        ),
        "remote_server_cap" => (
            RemoteServerCap,
            "Leave a server on another instance before joining another.",
        ),
        "remote_member_cap" => (
            RemoteMemberCap,
            "This server is full for members from other instances.",
        ),
        "server_closed" => (
            ServerClosed,
            "This server does not take members from other instances.",
        ),
        "server_lists_only" => (
            ServerListsOnly,
            "This server takes members from listed instances only.",
        ),
        "host_banned" => (HostBanned, "You cannot join this server."),
        "banned" => (Banned, "You cannot join this server."),
        "name_taken_here" => (
            NameTakenHere,
            "That instance already has an account with your name.",
        ),
        "encrypted" => (
            Encrypted,
            "Encrypted servers take members from this instance only.",
        ),
        "halted" => (
            Halted,
            "That instance cannot be reached from here right now.",
        ),
        "unreachable" => (
            Unreachable,
            "That instance cannot be reached from here right now.",
        ),
        "busy" => (Busy, "That instance is busy. Try again in a moment."),
        _ => return not_found(),
    };
    ApiError::federation(code, message, wait)
}

fn mode(setting: FedServerMode) -> Mode {
    match setting {
        FedServerMode::Off => Mode::Off,
        FedServerMode::Listed => Mode::Listed,
        FedServerMode::Any => Mode::Any,
    }
}

/// Rules use the service's role, not just network direction. A notice from
/// the holder is inbound at the instance that let its own member join.
pub(super) async fn permitted(
    db: &Db,
    peer: &Origin,
    method: &str,
    dir: Dir,
) -> Result<(), ApiError> {
    let settings = Settings::cached(db).await;
    let holder = (dir == Dir::In) != matches!(method, NOTICE | rchat_fed::servers::PUSH);
    let (scope, service, setting, off, denied) = if holder {
        (
            Scope::AcceptMembers,
            "servers.in",
            settings.fed_servers_in,
            "servers_in_off",
            "host_refused",
        )
    } else {
        (
            Scope::JoinElsewhere,
            "servers.out",
            settings.fed_servers_out,
            "servers_out_off",
            "host_not_allowed",
        )
    };
    if !settings.fed || setting == FedServerMode::Off {
        return Err(refusal(off, None));
    }
    if settings.fed_allowlist
        && !peers::read(db, peer.authority())
            .await?
            .is_some_and(|r| r.allowed)
    {
        return Err(refusal(denied, None));
    }
    let mut policy = Policy::default();
    policy.set_mode(Scope::All, Mode::Any);
    policy.set_mode(scope, mode(setting));
    let rows = sqlx::query(
        "SELECT kind, pattern, policy FROM fed_server_policies WHERE service=$1
          AND ((kind='host' AND pattern=$2) OR (kind='domain' AND pattern=$3))",
    )
    .bind(service)
    .bind(peer.authority())
    .bind(budget_domain(peer.authority(), false))
    .fetch_all(db)
    .await?;
    for row in rows {
        let rule = match row.try_get::<String, _>("policy")?.as_str() {
            "allow" => Rule::Allow,
            _ => Rule::Block,
        };
        if row.try_get::<String, _>("kind")? == "host" {
            policy.set_host(peer, scope, rule);
        } else if !policy.set_domain(&row.try_get::<String, _>("pattern")?, scope, rule) {
            return Err(refusal(denied, None));
        }
    }
    policy
        .permits(peer, method, dir)
        .then_some(())
        .ok_or_else(|| refusal(denied, None))
}

static BUDGETS: LazyLock<Keyed> = LazyLock::new(|| Keyed::new(Budget::per_minute(1, 1), 100_000));

fn spend(db: &Db, key: String, limit: u32, seconds: u64) -> Result<(), ApiError> {
    let bucket = BUDGETS.under(Budget::Window {
        limit,
        window: Duration::from_secs(seconds),
    });
    let key = format!("{}\n{key}", db::pool_key(db));
    bucket
        .try_take(&key, 1.0, Instant::now())
        .map(|_| ())
        .map_err(|wait| {
            ApiError::rate(
                "Too many requests. Try again later.",
                Some(wait.as_secs() + 1),
            )
        })
}

/// The only capability handed to a protocol handler, issued after signature,
/// audience, replay, Hello and directional health checks. Each handler
/// then checks its service role before using the payload.
struct Peer(Origin);

async fn authenticate<T: prost::Message + Default + pb::Ranged>(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    method: &str,
) -> Result<(Peer, T), Response> {
    let peer = incoming::authorize(state, headers, body, method).await?;
    let value = match pb::decode_ranged(body, BODY) {
        Ok(request) => request,
        Err(_) => return Err(incoming::invalid(state, &peer, headers, method).await),
    };
    Ok((Peer(peer), value))
}

impl Peer {
    fn qualified(&self, name: &str) -> Result<String, ApiError> {
        if !api::names::could_be_username(name)
            || name.trim() != name
            || name != name.to_lowercase()
            || name.chars().any(api::names::hidden_char)
        {
            return Err(not_found());
        }
        Ok(format!("{name}@{}", self.0.authority()))
    }

    /// A stand-in has uid zero and no instance privileges or session secrets.
    /// Never take account flags or a qualified username from the wire.
    fn actor(&self, username: &str, display: &str, bg: Option<u32>) -> Result<User, ApiError> {
        let name = self.qualified(username)?;
        Ok(User::stand_in(
            name,
            display.to_owned(),
            "!remote",
            AvatarKind::Identicon,
            bg.map(|v| format!("#{v:06x}")),
        ))
    }

    async fn person(&self, db: &Db, username: &str) -> Result<User, ApiError> {
        let name = self.qualified(username)?;
        let (display,bg): (String, Option<i64>) = sqlx::query_as(
            "SELECT display_name,identicon_bg FROM fed_people WHERE name=$1 AND host=$2 AND username=$3
             AND gone_at IS NULL AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)",
        ).bind(&name).bind(self.0.authority()).bind(username).fetch_optional(db).await?.ok_or_else(not_found)?;
        self.actor(username, &display, bg.and_then(|n| n.try_into().ok()))
    }
}

pub(crate) async fn known_member(db: &Db, server: &str, name: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("SELECT 1 FROM fed_people p JOIN members m ON m.username=p.name WHERE m.server=$1 AND p.name=$2 AND p.gone_at IS NULL")
        .bind(server).bind(name).fetch_optional(db).await?.is_some())
}

/// Fetch only the two rules that can match this issuer. A new server has
/// no row and is closed. An enabled E2EE space always closes the relay.
pub(super) async fn membership(
    conn: &mut AnyConnection,
    server: &str,
    peer: &Origin,
) -> sqlx::Result<Membership> {
    let row = sqlx::query(
        "SELECT COALESCE((SELECT members_in FROM server_fed WHERE server=$1),'none'),
         (SELECT remote_cap FROM server_fed WHERE server=$1),
         (SELECT COUNT(*) FROM e2ee_spaces WHERE server=$1 AND state='on'),
         (SELECT COUNT(*) FROM server_fed_hosts WHERE server=$1 AND list='allow' AND host=$2),
         (SELECT COUNT(*) FROM server_fed_hosts WHERE server=$1 AND list='ban' AND host=$2)",
    )
    .bind(server)
    .bind(peer.authority())
    .fetch_one(&mut *conn)
    .await?;
    let mut rules = Membership {
        mode: match row.try_get::<String, _>(0)?.as_str() {
            "any" => Mode::Any,
            "listed" => Mode::Listed,
            _ => Mode::Off,
        },
        remote_cap: row
            .try_get::<Option<i64>, _>(1)?
            .map(|n| u32::try_from(n).unwrap_or(0)),
        end_to_end: row.try_get::<i64, _>(2)? != 0,
        ..Default::default()
    };
    if row.try_get::<i64, _>(3)? != 0 {
        rules.allow.insert(peer.clone());
    }
    if row.try_get::<i64, _>(4)? != 0 {
        rules.banned.insert(peer.clone());
    }
    Ok(rules)
}

async fn join(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, request) = match authenticate::<JoinRequest>(&state, &headers, &body, JOIN).await {
        Ok(v) => v,
        Err(response) => return response,
    };
    match Box::pin(admit(&state, &peer, request)).await {
        Ok(answer) => proto(answer),
        Err(e) if e.failed() || e.status() == StatusCode::TOO_MANY_REQUESTS => e.into_response(),
        Err(e) => {
            let kind = if e.error() == access::BANNED {
                "banned".to_string()
            } else {
                e.reason()
                    .and_then(|r| serde_json::to_value(r.kind).ok())
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "not_found".into())
            };
            proto(JoinResponse {
                outcome: JoinOutcome::Refused as i32,
                reason: kind,
                ..Default::default()
            })
        }
    }
}

async fn admit(state: &AppState, peer: &Peer, req: JoinRequest) -> Result<JoinResponse, ApiError> {
    let db = &state.db;
    permitted(db, &peer.0, JOIN, Dir::In).await?;
    let host = peer.0.authority();
    let key = req.server.to_lowercase();
    capacity::join(state, host, &key).await?;
    let person = req.person.ok_or_else(not_found)?;
    let user = peer.actor(&req.username, &person.display_name, person.identicon_bg)?;
    if person.username != req.username || person.display_name.chars().any(api::names::hidden_char) {
        return Err(not_found());
    }
    let given = match req.how.as_ref() {
        Some(How::Open(true)) => None,
        Some(How::Code(c)) if !c.is_empty() => Some(c.as_str()),
        Some(How::Password(p)) if !p.is_empty() => {
            Some(std::str::from_utf8(p).map_err(|_| not_found())?)
        }
        _ => return Err(not_found()),
    };
    // A legacy local name may contain @. Never present it to the gate as
    // the remote party, even to prove access through earlier membership.
    let name = &user.username;
    let conflict = sqlx::query("SELECT 1 FROM users WHERE username=$1")
        .bind(name)
        .fetch_optional(db)
        .await?
        .is_some();
    let settings = Settings::cached(db).await;
    let access = access::resolve_join(
        db,
        &key,
        (!conflict).then_some(&user),
        given,
        settings.server_joining,
    )
    .await?;
    let now = state.clock.unix();
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, access.name()).await?;
    let rules = membership(&mut tx, &key, &peer.0).await?;
    let status = if conflict
        || sqlx::query("SELECT 1 FROM users WHERE username=$1")
            .bind(name)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
    {
        Status::LocalName
    } else if api::bans::banned(&mut *tx, &key, name).await? {
        Status::MemberBanned
    } else if access.member_in(&mut *tx, name).await? {
        if !access.is_member() {
            return Err(not_found());
        }
        Status::Member
    } else {
        if access.is_member() {
            return Err(not_found());
        }
        Status::New
    };
    let count = if status == Status::New {
        sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM members m JOIN fed_people p ON m.username=p.name WHERE m.server=$1")
            .bind(&key).fetch_one(&mut *tx).await?
    } else {
        0
    };
    rules
        .check(
            &peer.0,
            state.limits.fed_remote_members_per_server,
            count.try_into().unwrap_or(u32::MAX),
            status,
        )
        .map_err(|e| refusal(e.kind(), None))?;
    let pass = access.join_pass(&mut tx, name, false, now).await?;
    sqlx::query(
        "INSERT INTO fed_people(name,host,username,display_name,avatar_sha256,identicon_bg,profile_at,first_seen,last_seen)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$8)
         ON CONFLICT(name) DO UPDATE SET display_name=excluded.display_name, avatar_sha256=excluded.avatar_sha256,
          identicon_bg=excluded.identicon_bg,profile_at=excluded.profile_at,last_seen=excluded.last_seen,gone_at=NULL",
    ).bind(name).bind(host).bind(&req.username).bind(&person.display_name)
        .bind((!person.avatar_sha256.is_empty()).then(||hex::encode(&person.avatar_sha256)))
        .bind(person.identicon_bg.map(i64::from)).bind(person.updated_at).bind(now).execute(&mut *tx).await?;
    let inserted = Box::pin(hosted::insert_member_locked(
        db,
        &mut tx,
        &state.limits,
        &settings,
        pass,
        name,
        None,
        Some(state),
        now,
    ))
    .await?;
    let membership_tag = if inserted.as_ref().is_none_or(|v| v.refused.is_none()) {
        outbox::cancel(&mut tx, host, &req.username, &key, NOTICE).await?;
        Some(notices::admit(&mut tx, &key, name, status == Status::New).await?)
    } else {
        None
    };
    tx.commit().await?;
    let Json(detail) = Box::pin(hosted::finish_join(state.clone(), user, key, inserted)).await?;
    let mut detail = serde_json::to_value(detail).map_err(ApiError::internal)?;
    if let Some(tag) = membership_tag {
        detail["membership_tag"] = tag.into();
    }
    let mut reply = JoinResponse {
        outcome: JoinOutcome::Joined as i32,
        server: serde_json::to_vec(&detail).map_err(ApiError::internal)?,
        ..Default::default()
    };
    if req.document {
        reply.prefer_document();
    }
    Ok(reply)
}

async fn leave(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, req) = match authenticate::<LeaveRequest>(&state, &headers, &body, LEAVE).await {
        Ok(v) => v,
        Err(response) => return response,
    };
    match drop_member(&state, &peer, req).await {
        Ok(()) => proto(LeaveResponse {}),
        Err(e) if e.status() == StatusCode::NOT_FOUND => proto(LeaveResponse {}),
        Err(e) => e.into_response(),
    }
}

async fn drop_member(state: &AppState, peer: &Peer, req: LeaveRequest) -> Result<(), ApiError> {
    permitted(&state.db, &peer.0, LEAVE, Dir::In).await?;
    let user = peer.person(&state.db, &req.username).await?;
    let server = req.server.to_lowercase();
    if known_member(&state.db, &server, &user.username).await? {
        let _ = Box::pin(hosted::leave_server(
            State(state.clone()),
            Authed(user),
            Path(server),
        ))
        .await?;
    }
    Ok(())
}
