//! Multiple holders of a hosted text server. The home signs the
//! initial roster and channels. Each door signs only for its own accounts.
//! Durable delivery is in admission order, with a cursor advanced only by
//! an exact acknowledgement from the configured partner.
use super::{incoming, outgoing, peers};
use crate::{
    api::{
        self, ApiError, ApiErrorBody, Authed, Settings, SettingsExt,
        access::{self, Proof, not_found},
        audit::{self, Action, Details, Entry},
        reauth::{self, AuthedSession, ReAuthBody},
    },
    crypt::secrets,
    db::{self, Db, User},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post as rpc},
};
use prost::Message;
use rchat_crypto::random;
use rchat_fed::{
    call::Origin,
    health::Dir,
    limits::relay::{BODY, EVENTS},
    pb::{self, Ranged},
    policy::{Mode, Policy, Rule, Scope},
    registry::budget_domain,
};
use rchat_p2p_proto::bytes::{b64u, bytes_of};
use rchat_wire::{FedServerMode, ReasonKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;
// The original link remains in fed_rooms, including on existing installations.
// Other holders have separate leases, cursors and invitations. Read them
// through one relation so a stopped first link never hides a live sibling.
macro_rules! links {
    ($sql:literal) => {
        concat!("WITH links AS (
            SELECT room,server,home,original,host,state,sent,created_at,next_at,attempts,last_ok,reason FROM fed_rooms
            UNION ALL
            SELECT p.room,r.server,r.home,r.original,p.host,p.state,p.sent,p.created_at,p.next_at,p.attempts,p.last_ok,p.reason
            FROM fed_room_peers p JOIN fed_rooms r ON p.room=r.room) ", $sql)
    };
}
pub(crate) mod admission;
mod bindings;
pub(crate) mod categories;
pub(crate) mod channels;
mod delivery;
mod engine;
mod files;
pub(crate) mod hidden;
mod history;
mod holders;
pub(crate) mod interactions;
pub(crate) mod overwrites;
pub(crate) mod profiles;
mod project;
mod protocol;
mod reconcile;
pub(crate) mod roles;
pub(crate) mod settings;
mod sharing;
mod store;
pub(crate) use delivery::sync;
use engine::{Event, Keys};
pub(crate) use files::{UNAVAILABLE as FILE_UNAVAILABLE, sync as sync_files};
pub(crate) use holders::kind;
pub(super) use protocol::protocol_routes;
pub(crate) use roles::{frozen, require_mutable};
use store::*;
pub(crate) use store::{detach, edit, post, redact};

fn invalid() -> ApiError {
    ApiError::invalid("Invalid shared server event.", "room")
}
fn unavailable(message: &'static str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, message)
}
fn here(state: &AppState) -> Result<String, ApiError> {
    let origin = state
        .instance
        .public_url
        .as_ref()
        .ok_or_else(not_found)?
        .origin()
        .ascii_serialization();
    Ok(Origin::accept(&origin, &rchat_fed::call::Ports::Any)
        .map_err(|_| not_found())?
        .authority()
        .to_owned())
}
fn account(name: &str) -> bool {
    api::names::could_be_username(name)
        && name.trim() == name
        && name == name.to_lowercase()
        && !name.chars().any(api::names::hidden_char)
}
fn id_bytes(value: &str) -> Result<Vec<u8>, ApiError> {
    bytes_of::<32>(value)
        .map(|b| b.to_vec())
        .ok_or_else(invalid)
}
async fn work<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(ApiError::internal)?
}

pub(super) async fn allowed(db: &Db, peer: &Origin, dir: Dir) -> Result<bool, ApiError> {
    let settings = Settings::cached(db).await;
    if !settings.fed {
        return Ok(false);
    }
    let mode = match settings.fed_servers_hold {
        FedServerMode::Off => return Ok(false),
        FedServerMode::Listed => Mode::Listed,
        FedServerMode::Any => Mode::Any,
    };
    let mut p = Policy::default();
    p.set_mode(Scope::All, Mode::Any);
    p.set_mode(Scope::HoldCopies, mode);
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT kind,pattern,policy FROM fed_server_policies WHERE service='servers.hold'
         AND ((kind='host' AND pattern=$1) OR (kind='domain' AND pattern=$2))",
    )
    .bind(peer.authority())
    .bind(budget_domain(peer.authority(), false))
    .fetch_all(db)
    .await?;
    for (kind, pattern, policy) in rows {
        let rule = if policy == "allow" {
            Rule::Allow
        } else {
            Rule::Block
        };
        if kind == "host" {
            p.set_host(peer, Scope::HoldCopies, rule);
        } else if !p.set_domain(&pattern, Scope::HoldCopies, rule) {
            return Ok(false);
        }
    }
    Ok(p.permits(peer, protocol::OFFER, dir))
}

/// A projection is private. Local accounts must still have both the
/// verified remote join and the local identity for that exact room. A
/// temporarily offline home is fine, a blocked or halted home is not.
pub(crate) async fn can_read_copy(
    db: &Db,
    server: &str,
    home: &str,
    username: &str,
) -> Result<bool, ApiError> {
    use rchat_fed::{
        health::{self, Gate, Why},
        levels::Service,
    };

    let Some(peer) = peers::origin(home) else {
        return Ok(false);
    };
    let Some(record) = peers::read(db, home).await? else {
        return Ok(false);
    };
    let settings = Settings::cached(db).await;
    if (settings.fed_allowlist && !record.allowed) || !allowed(db, &peer, Dir::In).await? {
        return Ok(false);
    }
    if let Err(e) = super::servers::permitted(db, &peer, rchat_fed::servers::JOIN, Dir::Out).await {
        return if e.failed() { Err(e) } else { Ok(false) };
    }
    let now = db::now();
    for (service, dir) in [
        (Service::Rooms, Dir::In),
        (Service::Rooms, Dir::Out),
        (Service::Servers, Dir::Out),
    ] {
        if !matches!(
            health::gate(&record.health, peers::local_caps(), service, dir, now, None),
            Gate::Go
                | Gate::No {
                    why: Why::Hello | Why::Held | Why::Waiting,
                    ..
                }
        ) {
            return Ok(false);
        }
    }
    if !api::access_profiles::policy_for(db, username)
        .await?
        .enabled(rchat_access_policy::Switch::JoinRemoteServers)
    {
        return Ok(false);
    }
    Ok(sqlx::query(
        "SELECT 1 FROM fed_rooms r
        JOIN fed_room_identities i ON i.room=r.room AND i.joined=1
        JOIN users u ON u.username=i.member AND u.uid=i.uid
        JOIN fed_joined j ON j.host=r.home AND j.server=r.original AND j.username=u.username
        WHERE r.server=$1 AND r.home=$2 AND r.host=$2 AND u.username=$3
          AND NOT EXISTS(SELECT 1 FROM server_fed_hosts h
                         WHERE h.server=r.server AND h.list='ban' AND h.host=i.door)
          AND j.state='active' AND u.suspended_at IS NULL AND u.password_hash<>'!purging'",
    )
    .bind(server)
    .bind(home)
    .bind(username)
    .fetch_optional(db)
    .await?
    .is_some())
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(hidden::routes())
        .route(
            "/servers/{name}/federation/partners",
            get(list_partners).post(add_partner),
        )
        .route(
            "/servers/{name}/federation/partners/{host}",
            delete(remove_partner),
        )
}

/// Replication status for one instance invited to hold a server copy.
#[derive(Serialize, ToSchema)]
pub struct Partner {
    /// Partner host and optional port.
    host: String,
    /// Sharing progress, such as `offered`, `joining`, `live`, `paused`, `refused` or `leaving`.
    state: String,
    /// Unix seconds of the last successful exchange, or null before the first success.
    last_ok: Option<i64>,
    /// Explanation of a delay or refusal, when available.
    reason: Option<String>,
}
/// Recent partners and pending offers for a server.
#[derive(Serialize, ToSchema)]
pub struct Partners {
    /// Configured number of additional instances, excluding the original.
    max_partners: usize,
    /// Up to 50 entries, current holders and pending offers first, excluding stopped partnerships.
    items: Vec<Partner>,
}

/// A server owner's request to offer a copy to another instance.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ShareServer {
    /// Partner host and optional port, without a URL scheme or path.
    host: String,
    /// Fresh confirmation from the owner for this server and partner.
    reauth: ReAuthBody,
}

/// Confirmation that the owner wants to end sharing with the named partner.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UnshareServer {
    /// Fresh confirmation from the owner for this server and partner.
    reauth: ReAuthBody,
}

async fn owner(
    state: &AppState,
    name: &str,
    user: &User,
) -> Result<access::ServerAccess, ApiError> {
    let access = access::resolve_server(&state.db, name, Some(user), &Proof::none()).await?;
    access.member()?;
    if user.principal.grant().is_some()
        || !account(&user.username)
        || access.member_rank(&state.db, &user.username).await?.tier
            != rchat_perms::hier::Tier::Owner
    {
        return Err(ApiError::perm(
            "Only a server owner can change partners.",
            "owner",
        ));
    }
    Ok(access)
}
async fn partners(state: &AppState, server: &str) -> Result<Json<Partners>, ApiError> {
    let db = &state.db;
    let rows = sqlx::query(links!(
        "SELECT host,CASE WHEN attempts>0 AND state IN ('joining','live') THEN 'paused' ELSE state END,
         last_ok,reason FROM links WHERE server=$1 AND state<>'stopped'
         ORDER BY CASE WHEN state IN ('offered','joining','live') THEN 0 ELSE 1 END,created_at DESC,host LIMIT 50"
    ))
    .bind(server)
    .fetch_all(db)
    .await?;
    let mut items = Vec::new();
    for row in rows {
        items.push(Partner {
            host: row.try_get(0)?,
            state: row.try_get(1)?,
            last_ok: row.try_get(2)?,
            reason: row.try_get(3)?,
        });
    }
    Ok(Json(Partners {
        items,
        max_partners: state.limits.fed_shared_partners.saturating_sub(1),
    }))
}

/// List the holders and their replication status.
///
/// Requires server ownership. Returns the latest offers, active copies and partnerships that are
/// ending.
#[utoipa::path(get,path="/api/v1/servers/{name}/federation/partners",tag="Servers",
    params(("name"=String,Path,description="Server name")),
    responses((status=200,description="Partner status",body=Partners),
    (status=403,description="Server owner required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn list_partners(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<Partners>, ApiError> {
    let access = owner(&state, &name, &user).await?;
    partners(&state, access.name()).await
}

/// Offer a copy of a text server to another instance
///
/// Requires server ownership and fresh confirmation. Sharing remains pending until the partner
/// accepts the offer.
#[utoipa::path(post,path="/api/v1/servers/{name}/federation/partners",tag="Servers",
    params(("name"=String,Path,description="Server name")),request_body=ShareServer,
    responses((status=200,description="Partner status",body=Partners),
    (status=403,description="Server owner or policy required",body=ApiErrorBody),
    (status=409,description="Server cannot be shared",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn add_partner(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(req): Json<ShareServer>,
) -> Result<Json<Partners>, ApiError> {
    let access = owner(&state, &name, &session.user).await?;
    let server = access.name();
    let peer = peers::origin(&req.host)
        .filter(|p| p.authority() == req.host)
        .ok_or_else(|| ApiError::invalid("Invalid instance.", "host"))?;
    if here(&state)? == peer.authority()
        || state.instance.verifier.accept(peer.as_str()).is_err()
        || !allowed(&state.db, &peer, Dir::Out).await?
    {
        return Err(ApiError::federation(
            ReasonKind::HostNotAllowed,
            "Sharing with this instance is disabled.",
            None,
        ));
    }
    reauth::check(
        &state,
        &session,
        req.reauth.try_into()?,
        reauth::Purpose::ServerShare {
            target: json!(["add", server, req.host]).to_string(),
        },
    )
    .await?;
    let sealer = secrets::Sealer::of(&state.db)
        .await
        .map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    lock_owner(&mut tx, server, &session.user.username).await?;
    Box::pin(sharing::start(
        &state,
        &mut tx,
        &sealer,
        server,
        &session.user.username,
        peer.authority(),
    ))
    .await?;
    let row = Entry::new(
        server,
        &access.own_act(&session.user.username),
        Action::ServerUpdate,
    )
    .details(
        Details::new()
            .set("partner", req.host)
            .set("action", "offer"),
    );
    audit::record(&mut tx, row).await?;
    tx.commit().await?;
    partners(&state, server).await
}

/// Stop sharing a server with a partner
///
/// Requires server ownership and fresh confirmation. Stops sending changes and queues a departure
/// notice when needed.
#[utoipa::path(delete,path="/api/v1/servers/{name}/federation/partners/{host}",tag="Servers",
    params(("name"=String,Path,description="Server name"),("host"=String,Path,description="Partner instance")),request_body=UnshareServer,
    responses((status=200,description="Partner status",body=Partners),
    (status=403,description="Server owner required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remove_partner(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((name, host)): Path<(String, String)>,
    Json(req): Json<UnshareServer>,
) -> Result<Json<Partners>, ApiError> {
    let access = owner(&state, &name, &session.user).await?;
    let server = access.name();
    reauth::check(
        &state,
        &session,
        req.reauth.try_into()?,
        reauth::Purpose::ServerShare {
            target: json!(["remove", server, host]).to_string(),
        },
    )
    .await?;
    let mut tx = db::begin_write(&state.db).await?;
    lock_owner(&mut tx, server, &session.user.username).await?;
    let signed = holders::remove(&state, &mut tx, server, &host, &session.user.username).await?;
    let row = Entry::new(
        server,
        &access.own_act(&session.user.username),
        Action::ServerUpdate,
    )
    .details(
        Details::new()
            .set("partner", host)
            .set("action", "remove")
            .set("signed", signed),
    );
    audit::record(&mut tx, row).await?;
    tx.commit().await?;
    partners(&state, server).await
}

#[cfg(test)]
mod partner_tests;
#[cfg(test)]
mod tests;
