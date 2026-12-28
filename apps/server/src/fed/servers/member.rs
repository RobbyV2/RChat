//! Account-side relay. Only an authenticated local account can choose to
//! contact a holder, and each request is tied to one active membership.

use super::*;
use axum::{
    extract::{Query, RawQuery},
    routing::{delete, get, put},
};
use rchat_access_policy::Switch;
use rchat_fed::{
    health::{self, Gate, Why},
    levels::Service,
    negotiate::Payload,
    pb::{CallRequest, CallResponse, Ranged},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::activity::RemoteChannelActivity;
use super::relay::Operation;
use crate::api::{
    ApiErrorBody, Member, Message, OkResp, ServerDetail,
    messages::{EditReq, PageQuery, SendReq},
    polls::{AddOptionReq, Poll, PollVoter, VoteReq, VotersQuery},
    servers::MemberListQuery,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/remote", get(remote_servers))
        .route(
            "/remote/{host}/channels/{id}/read",
            post(activity::remote_read),
        )
        .route("/remote/{host}/instance", get(remote_instance))
        .route("/remote/{host}/servers/{name}/join", post(remote_join))
        .route(
            "/remote/{host}/servers/{name}/members/@me",
            delete(remote_leave),
        )
        .route("/remote/{host}/servers/{name}", get(remote_server))
        .route("/remote/{host}/servers/{name}/members", get(remote_members))
        .route("/remote/{host}/channels/{id}/pins", get(remote_pins))
        .route(
            "/remote/{host}/channels/{id}/search",
            get(super::search::remote_search),
        )
        .route(
            "/remote/{host}/messages/{id}/pin",
            put(remote_pin).delete(remote_unpin),
        )
        .route("/remote/{host}/polls/{id}", get(remote_poll))
        .route(
            "/remote/{host}/polls/{id}/vote",
            put(remote_vote).delete(remote_retract_vote),
        )
        .route("/remote/{host}/polls/{id}/options", post(remote_add_option))
        .route("/remote/{host}/polls/{id}/close", post(remote_close_poll))
        .route("/remote/{host}/polls/{id}/reopen", post(remote_reopen_poll))
        .route("/remote/{host}/polls/{id}/voters", get(remote_voters))
        .route(
            "/remote/{host}/channels/{id}/messages",
            get(remote_messages).post(remote_send),
        )
        .route(
            "/remote/{host}/messages/{id}/thread",
            get(remote_thread).post(remote_reply),
        )
        .route(
            "/remote/{host}/messages/{id}/reactions/{emoji}",
            put(remote_react).delete(remote_unreact),
        )
        .route(
            "/remote/{host}/messages/{id}",
            delete(remote_delete).patch(remote_edit),
        )
}

fn local(user: &User) -> Result<(), ApiError> {
    if user.principal.grant().is_some() || !api::names::could_be_username(&user.username) {
        return Err(not_found());
    }
    Ok(())
}

async fn can_join(state: &AppState, user: &User) -> Result<bool, ApiError> {
    local(user)?;
    let mut conn = state.db.acquire().await?;
    current(&mut conn, user).await?;
    Ok(
        api::access_profiles::enabled_in(
            &mut conn,
            &user.username,
            Switch::JoinRemoteServers,
            true,
        )
        .await?,
    )
}

pub(super) async fn account(state: &AppState, user: &User) -> Result<(), ApiError> {
    if !can_join(state, user).await? {
        return Err(refusal("account_not_allowed", None));
    }
    Ok(())
}

/// A username can be reused. An in-flight request only belongs to the account
/// whose session opened it.
async fn current(conn: &mut AnyConnection, user: &User) -> Result<(), ApiError> {
    sqlx::query("SELECT 1 FROM users WHERE username=$1 AND uid=$2 AND suspended_at IS NULL AND password_hash <> '!purging'")
        .bind(&user.username)
        .bind(user.uid)
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
    Ok(())
}

pub(super) async fn check(
    state: &AppState,
    user: &User,
    host: &str,
    method: &str,
) -> Result<Origin, ApiError> {
    let peer = peers::origin(host).ok_or_else(not_found)?;
    if peer.authority() != host
        || state
            .instance
            .public_url
            .as_ref()
            .is_none_or(|url| url.origin().ascii_serialization() == peer.as_str())
        || state.instance.verifier.accept(peer.as_str()).is_err()
    {
        return Err(not_found());
    }
    permitted(&state.db, &peer, method, Dir::Out).await?;
    account(state, user).await?;
    capacity::relay(state, format!("account\n{}", user.uid)).await?;
    Ok(peer)
}

type Interruption = (&'static str, &'static str);

// A block changes the displayed state of an active membership without
// changing its stored state. The list and the holder view must agree.
async fn interruption(
    state: &AppState,
    host: &str,
    enabled: bool,
    row: Option<&peers::Record>,
) -> Result<Option<Interruption>, ApiError> {
    if !enabled {
        return Ok(Some(("blocked_here", "account_not_allowed")));
    }
    let peer = peers::origin(host).ok_or_else(not_found)?;
    if let Err(e) = permitted(&state.db, &peer, CALL, Dir::Out).await {
        if e.failed() {
            return Err(e);
        }
        let why = if e
            .reason()
            .is_some_and(|r| r.kind == ReasonKind::ServersOutOff)
        {
            "servers_out_off"
        } else {
            "host_not_allowed"
        };
        return Ok(Some(("blocked_here", why)));
    }
    Ok(row.and_then(|r| classify(r, state.clock.unix())))
}

fn classify(row: &peers::Record, now: i64) -> Option<Interruption> {
    match health::gate(
        &row.health,
        peers::local_caps(),
        Service::Servers,
        Dir::Out,
        now,
        None,
    ) {
        Gate::No {
            why: Why::Blocked, ..
        } => Some(("blocked_here", "host_not_allowed")),
        Gate::No {
            why: Why::RefusedByThem,
            ..
        } => Some(("blocked_there", "host_refused")),
        Gate::No {
            why: Why::Paused | Why::Halted | Why::PausedByThem,
            ..
        } => Some(("halted", "halted")),
        Gate::No { why: Why::Held, .. } => Some(("unreachable", "busy")),
        Gate::No {
            why: Why::Hello, ..
        }
        | Gate::Go => None,
        _ => Some(("unreachable", "unreachable")),
    }
}

pub(super) async fn send(
    state: &AppState,
    peer: &Origin,
    method: &str,
    payload: Vec<u8>,
) -> Result<Vec<u8>, ApiError> {
    send_with(state, peer, method, payload.len(), |_| payload).await
}

async fn send_with(
    state: &AppState,
    peer: &Origin,
    method: &str,
    size: usize,
    prepare: impl FnOnce(&peers::Record) -> Vec<u8>,
) -> Result<Vec<u8>, ApiError> {
    if size > BODY {
        return Err(ApiError::invalid("Request too large", "body"));
    }
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        outgoing::call_with(state, peer, method, prepare, BODY, None),
    )
    .await;
    match result {
        Ok(Ok(bytes)) => Ok(bytes),
        Err(_) => Err(refusal("unreachable", None)),
        Ok(Err(failure)) => {
            let now = state.clock.unix();
            let status = peers::read(&state.db, peer.authority())
                .await?
                .and_then(|row| classify(&row, now));
            let wait = failure.until.map(|t| t.saturating_sub(now).max(1) as u64);
            Err(refusal(status.map_or("unreachable", |(_, why)| why), wait))
        }
    }
}

fn documents(peer: &peers::Record) -> bool {
    peer.negotiated
        && peer
            .health
            .caps
            .as_ref()
            .is_some_and(|caps| Payload::server_api(peers::local_caps(), caps) == Payload::Protobuf)
}

/// Pagination for a local account's remote memberships.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RemotePage {
    /// Opaque continuation returned in the previous page.
    cursor: Option<String>,
}

/// The local record of an account joining a server on another instance.
#[derive(Serialize, ToSchema)]
pub struct RemoteMembership {
    /// Host and optional port of the instance that runs the server.
    pub host: String,
    /// Server key on that instance, used together with the host.
    pub server: String,
    /// Membership status, including temporary blocks and connection failures.
    pub state: String,
    /// Reason code for a refusal or interruption, when known.
    pub reason: Option<String>,
    /// Unix seconds when the latest join attempt started.
    pub joined_at: i64,
    /// Unread posts delivered for this membership, when active.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub unread: Option<i64>,
    /// Unread mentions and replies to this account, when active.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub mentions: Option<i64>,
    /// Read positions and activity in channels the holder has shown the member.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub channels: Option<Vec<RemoteChannelActivity>>,
}

/// One page of remote memberships, sorted by host and server key.
#[derive(Serialize, ToSchema)]
pub struct RemoteServers {
    /// Up to 50 memberships, excluding servers the account has left.
    pub items: Vec<RemoteMembership>,
    /// Pass this value as `cursor` for the next page. Null on the last page.
    pub next: Option<String>,
}

/// List the account's servers on other instances
///
/// Returns up to 50 memberships. Temporary site blocks and outages leave membership intact.
#[utoipa::path(get,path="/api/v1/remote",tag="Servers",params(RemotePage),
    responses((status=200,description="Remote memberships",body=RemoteServers),
    (status=401,description="Sign in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_servers(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(page): Query<RemotePage>,
) -> Result<Json<RemoteServers>, ApiError> {
    let enabled = can_join(&state, &user).await?;
    let after = match page.cursor {
        Some(raw) => api::decode_cursor(&raw, 2)?,
        None => vec![String::new(), String::new()],
    };
    let rows = sqlx::query(
        "SELECT host,server,state,reason,joined_at FROM fed_joined
         WHERE username=(SELECT username FROM users WHERE username=$1 AND uid=$2) AND state<>'left'
         AND (host>$3 OR (host=$3 AND server>$4)) ORDER BY host,server LIMIT 51",
    )
    .bind(&user.username)
    .bind(user.uid)
    .bind(&after[0])
    .bind(&after[1])
    .fetch_all(&state.db)
    .await?;
    let mut items = Vec::new();
    let mut cached = std::collections::HashMap::new();
    for r in rows.iter().take(50) {
        let host: String = r.try_get(0)?;
        let mut item = RemoteMembership {
            host: host.clone(),
            server: r.try_get(1)?,
            state: r.try_get(2)?,
            reason: r.try_get(3)?,
            joined_at: r.try_get(4)?,
            unread: None,
            mentions: None,
            channels: None,
        };
        if item.state == "active" {
            let status = if let Some(value) = cached.get(&host) {
                *value
            } else {
                let row = peers::read(&state.db, &host).await?;
                let result = interruption(&state, &host, enabled, row.as_ref()).await?;
                cached.insert(host.clone(), result);
                result
            };
            if let Some((state, why)) = status {
                item.state = state.into();
                item.reason = Some(why.into());
            } else {
                let channels = activity::list(&state.db, &user, &item.host, &item.server).await?;
                item.unread = Some(channels.iter().map(|c| c.unread).sum());
                item.mentions = Some(channels.iter().map(|c| c.mentions).sum());
                item.channels = Some(channels);
            }
        }
        items.push(item);
    }
    let next = if rows.len() > 50 {
        items
            .last()
            .map(|m| api::encode_cursor(&[&m.host, &m.server]))
    } else {
        None
    };
    Ok(Json(RemoteServers { items, next }))
}

/// Cached information about an instance hosting a joined server.
#[derive(Serialize, ToSchema)]
pub struct RemoteInstance {
    /// Host and optional port of the remote instance.
    pub host: String,
    /// Display name advertised by the instance, when available.
    pub name: Option<String>,
    /// Version of the server API used by the relay.
    pub api_version: String,
    /// Feature names from the most recent capability exchange.
    pub features: Vec<String>,
    /// Current connection status for remote server requests.
    pub state: String,
}

/// Read the holder's cached capabilities
///
/// Only hosts with an active membership are visible. This never contacts a peer.
#[utoipa::path(get,path="/api/v1/remote/{host}/instance",tag="Servers",params(("host"=String,Path,description="Hosting instance and optional port")),
    responses((status=200,description="Holder capabilities",body=RemoteInstance),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_instance(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(host): Path<String>,
) -> Result<Json<RemoteInstance>, ApiError> {
    let enabled = can_join(&state, &user).await?;
    sqlx::query(
        "SELECT 1 FROM fed_joined WHERE username=(SELECT username FROM users WHERE username=$1 AND uid=$2)
         AND host=$3 AND state='active' LIMIT 1",
    )
    .bind(&user.username)
    .bind(user.uid)
    .bind(&host)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let row = peers::read(&state.db, &host).await?.ok_or_else(not_found)?;
    let status = interruption(&state, &host, enabled, Some(&row))
        .await?
        .map_or("active", |(s, _)| s);
    let features = row
        .health
        .caps
        .as_ref()
        .map(|c| c.features.iter().map(|f| f.name.clone()).collect())
        .unwrap_or_default();
    Ok(Json(RemoteInstance {
        host,
        name: row.name,
        api_version: "v1".into(),
        features,
        state: status.into(),
    }))
}

/// Provide an invite code or a password. Leave both out to join by name.
#[derive(Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteJoin {
    /// Invite link code. Omit for an open join or a password.
    code: Option<String>,
    /// Server password. Never sent with a code.
    password: Option<String>,
}

/// Bind a response to a single join attempt, even across same-second rejoins.
#[derive(Clone, Copy)]
struct Attempt {
    generation: i64,
    joining: bool,
}

/// Hold a place under the account lock, without keeping a transaction open
/// during negotiation. An expired reservation may be retried after a crash.
async fn reserve(
    state: &AppState,
    user: &User,
    host: &str,
    server: &str,
) -> Result<Attempt, ApiError> {
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    hosted::lock_account(&mut tx, &user.username).await?;
    current(&mut tx, user).await?;
    let prior: Option<(String, i64, i64)> = sqlx::query_as(
        "SELECT state,updated_at,generation FROM fed_joined WHERE username=$1 AND host=$2 AND server=$3",
    )
    .bind(&user.username)
    .bind(host)
    .bind(server)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((s, at, generation)) = prior {
        if s == "active" {
            return Ok(Attempt {
                generation,
                joining: false,
            });
        }
        if s == "joining" && at > now - 30 {
            return Err(refusal("busy", Some(1)));
        }
    }
    if sqlx::query("SELECT 1 FROM fed_server_outbox WHERE host=$1 AND username=$2 AND server=$3 AND method=$4 AND expires_at>$5")
        .bind(host).bind(&user.username).bind(server).bind(LEAVE).bind(now).fetch_optional(&mut *tx).await?.is_some() {
        return Err(refusal("busy",Some(1)));
    }
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM fed_joined WHERE username=$1 AND (state='active' OR (state='joining' AND updated_at>$2))")
        .bind(&user.username).bind(now-30).fetch_one(&mut *tx).await?;
    if count >= i64::from(state.limits.fed_remote_servers_per_account) {
        return Err(refusal("remote_server_cap", None));
    }
    let generation = i64::from_be_bytes(
        rchat_crypto::random::array::<8>().map_err(|_| refusal("busy", Some(1)))?,
    );
    sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation) VALUES($1,$2,$3,'joining',$4,$4,$5)
        ON CONFLICT(username,host,server) DO UPDATE SET state='joining',reason=NULL,joined_at=$4,updated_at=$4,generation=$5")
        .bind(&user.username).bind(host).bind(server).bind(now).bind(generation).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Attempt {
        generation,
        joining: true,
    })
}

#[derive(Deserialize)]
struct Summary {
    name: String,
    channels: Vec<ChannelId>,
}
#[derive(Deserialize)]
struct ChannelId {
    id: i64,
}

async fn remember(
    state: &AppState,
    user: &User,
    host: &str,
    server: &str,
    raw: &[u8],
    attempt: Attempt,
) -> Result<(), ApiError> {
    save_channels(state, user, host, server, raw, attempt, None).await
}

async fn save_channels(
    state: &AppState,
    user: &User,
    host: &str,
    server: &str,
    raw: &[u8],
    attempt: Attempt,
    admission: Option<Option<&str>>,
) -> Result<(), ApiError> {
    let detail: Summary = serde_json::from_slice(raw).map_err(|_| refusal("unreachable", None))?;
    if detail.name != server
        || detail.channels.len() > 10_000
        || detail.channels.iter().any(|c| c.id <= 0)
    {
        return Err(refusal("unreachable", None));
    }
    let mut channels = detail
        .channels
        .iter()
        .map(|c| c.id)
        .collect::<std::collections::BTreeSet<_>>();
    if channels.len() != detail.channels.len() {
        return Err(refusal("unreachable", None));
    }
    let mut tx = db::begin_write(&state.db).await?;
    hosted::lock_account(&mut tx, &user.username).await?;
    current(&mut tx, user).await?;
    let changed=sqlx::query("UPDATE fed_joined SET state='active',reason=NULL,updated_at=$4 WHERE username=$1 AND host=$2 AND server=$3 AND state=$5 AND generation=$6")
        .bind(&user.username).bind(host).bind(server).bind(state.clock.unix())
        .bind(if attempt.joining{"joining"}else{"active"}).bind(attempt.generation).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(not_found());
    }
    if attempt.joining {
        db::letters::remember_host(&mut tx, &user.username, host, state.clock.unix()).await?;
    }
    if let Some(tag) = admission {
        notices::remember(
            &mut tx,
            &user.username,
            host,
            server,
            attempt.generation,
            tag,
        )
        .await?;
    }
    let old: Vec<i64> = sqlx::query_scalar(
        "SELECT channel FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3",
    )
    .bind(&user.username)
    .bind(host)
    .bind(server)
    .fetch_all(&mut *tx)
    .await?;
    for id in old {
        if !channels.remove(&id) {
            sqlx::query("DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3 AND channel=$4")
                .bind(&user.username).bind(host).bind(server).bind(id).execute(&mut *tx).await?;
        }
    }
    for id in channels {
        let inserted = sqlx::query("INSERT INTO fed_joined_channels(username,host,server,channel) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(&user.username).bind(host).bind(server).bind(id).execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(refusal("unreachable", None));
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn attempt(
    state: &AppState,
    user: &User,
    peer: &Origin,
    req: &mut JoinRequest,
    reservation: Attempt,
) -> Result<Response, ApiError> {
    let bytes = send_with(state, peer, JOIN, req.encoded_len(), |row| {
        req.document = documents(row);
        req.encode_to_vec()
    })
    .await?;
    let reply: JoinResponse =
        pb::decode_ranged(&bytes, BODY).map_err(|_| refusal("unreachable", None))?;
    match reply.outcome() {
        JoinOutcome::Joined if reply.bind_ik.is_empty() => {
            permitted(&state.db, peer, JOIN, Dir::Out).await?;
            account(state, user).await?;
            // Only an admission can set the tag. Never expose it to clients or
            // let a GET refresh rebind a membership.
            let view = reply
                .into_json_server(req.document)
                .ok_or_else(|| refusal("unreachable", None))?;
            let mut detail: serde_json::Value =
                serde_json::from_slice(&view).map_err(|_| refusal("unreachable", None))?;
            let tag = detail
                .as_object_mut()
                .ok_or_else(not_found)?
                .remove("membership_tag");
            let tag = tag
                .as_ref()
                .map(|v| v.as_str().ok_or_else(not_found))
                .transpose()?;
            let server = serde_json::to_vec(&detail).map_err(ApiError::internal)?;
            save_channels(
                state,
                user,
                peer.authority(),
                &req.server,
                &server,
                reservation,
                Some(tag),
            )
            .await?;
            Ok(([(header::CONTENT_TYPE, "application/json")], server).into_response())
        }
        JoinOutcome::Refused => Err(refusal(&reply.reason, None)),
        _ => Err(refusal("unreachable", None)),
    }
}

/// Join a server on another instance
///
/// Sends only the account's public profile and its chosen server credential.
#[utoipa::path(post,path="/api/v1/remote/{host}/servers/{name}/join",tag="Servers",
    params(("host"=String,Path,description="Hosting instance and optional port"),("name"=String,Path,description="Server key on the hosting instance")),request_body=Option<RemoteJoin>,
    responses((status=200,description="Joined server",body=ServerDetail),
    (status=403,description="Refused by a site, account or server policy",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="The holder is not available",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_join(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, name)): Path<(String, String)>,
    body: Option<Json<RemoteJoin>>,
) -> Result<Response, ApiError> {
    let peer = check(&state, &user, &host, JOIN).await?;
    let Json(input) = body.unwrap_or_default();
    let how = match (input.code, input.password) {
        (Some(c), None) if !c.is_empty() => How::Code(c),
        (None, Some(p)) if !p.is_empty() => How::Password(p.into_bytes()),
        (None, None) => How::Open(true),
        _ => return Err(ApiError::invalid("Choose a code or a password", "code")),
    };
    let mut req = JoinRequest {
        username: user.username.clone(),
        server: name.to_lowercase(),
        how: Some(how),
        person: Some(people::profile(&state, &user).await?),
        document: false,
    };
    if !req.in_range() {
        return Err(ApiError::invalid("Invalid server or credential", "name"));
    }
    let reservation = reserve(&state, &user, &host, &req.server).await?;
    let result = attempt(&state, &user, &peer, &mut req, reservation).await;
    if reservation.joining
        && let Err(error) = &result
    {
        let why = error
            .reason()
            .and_then(|r| serde_json::to_value(r.kind).ok())
            .and_then(|v| v.as_str().map(str::to_owned));
        sqlx::query("UPDATE fed_joined SET state='refused',reason=$4,updated_at=$5 WHERE username=$1 AND host=$2 AND server=$3 AND state='joining' AND generation=$6")
            .bind(&user.username).bind(&host).bind(&req.server).bind(why.as_deref().unwrap_or("not_found")).bind(state.clock.unix()).bind(reservation.generation).execute(&state.db).await?;
    }
    result
}

/// Leave a server on another instance
///
/// Ends local access immediately. A failed delivery is retried for seven days.
#[utoipa::path(delete,path="/api/v1/remote/{host}/servers/{name}/members/@me",tag="Servers",
    params(("host"=String,Path,description="Hosting instance and optional port"),("name"=String,Path,description="Server key on the hosting instance")),responses((status=200,description="Left the server",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_leave(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, name)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    local(&user)?;
    let peer = peers::origin(&host).ok_or_else(not_found)?;
    let server = name.to_lowercase();
    let mut tx = db::begin_write(&state.db).await?;
    hosted::lock_account(&mut tx, &user.username).await?;
    current(&mut tx, &user).await?;
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT state FROM fed_joined WHERE username=$1 AND host=$2 AND server=$3",
    )
    .bind(&user.username)
    .bind(&host)
    .bind(&server)
    .fetch_optional(&mut *tx)
    .await?;
    let previous = previous.ok_or_else(not_found)?;
    Box::pin(crate::fed::rooms::admission::leave_copy(
        &state,
        &mut tx,
        &host,
        &server,
        &user.username,
    ))
    .await?;
    let now = state.clock.unix();
    sqlx::query("UPDATE fed_joined SET state='left',reason=NULL,updated_at=$4 WHERE username=$1 AND host=$2 AND server=$3")
        .bind(&user.username).bind(&host).bind(&server).bind(now).execute(&mut *tx).await?;
    crate::fed::rooms::detach(&mut tx, &host, &server, &user.username).await?;
    sqlx::query("DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3")
        .bind(&user.username)
        .bind(&host)
        .bind(&server)
        .execute(&mut *tx)
        .await?;
    let pending = if matches!(previous.as_str(), "active" | "joining") {
        let req = LeaveRequest {
            username: user.username.clone(),
            server: server.clone(),
            deleted: false,
        };
        Some(
            outbox::enqueue(
                &mut tx,
                &host,
                &user.username,
                &server,
                LEAVE,
                req.encode_to_vec(),
                now,
            )
            .await?,
        )
    } else {
        None
    };
    tx.commit().await?;
    stream::membership_changed(&state, &host, &user.username);
    if let Some(id) = pending
        && permitted(&state.db, &peer, LEAVE, Dir::Out).await.is_ok()
    {
        let _ =
            tokio::time::timeout(Duration::from_secs(5), outbox::deliver(&state, Some(id))).await;
    }
    Ok(api::ok())
}

#[derive(Deserialize)]
struct SeenMessage {
    id: i64,
    channel_id: i64,
    dm_id: Option<i64>,
    thread_root_id: Option<i64>,
}

async fn seen(
    state: &AppState,
    username: &str,
    host: &str,
    channel: i64,
    generation: i64,
    op: Operation,
    raw: &[u8],
) -> Result<(), ApiError> {
    let list: Vec<SeenMessage> = match op {
        Operation::History | Operation::Thread | Operation::Pins => {
            serde_json::from_slice(raw).map_err(|_| refusal("unreachable", None))?
        }
        Operation::Send | Operation::Reply | Operation::Edit => {
            vec![serde_json::from_slice(raw).map_err(|_| refusal("unreachable", None))?]
        }
        _ => return Ok(()),
    };
    // A holder can have more pins than a single page of message history.
    let max = if op == Operation::Pins {
        rchat_settings::items::CHANNEL_PINS_MAX.max()
    } else {
        api::LIST_MAX
    };
    if list.len() > max as usize
        || list.iter().any(|m| {
            m.id <= 0
                || m.dm_id.is_some()
                || m.channel_id != channel
                || m.thread_root_id
                    .is_some_and(|root| root <= 0 || root == m.id)
        })
    {
        return Err(refusal("unreachable", None));
    }
    if list.is_empty() {
        return Ok(());
    }
    let mut tx = db::begin_write(&state.db).await?;
    let now = state.clock.unix();
    for m in list {
        let stored = sqlx::query(
            "INSERT INTO fed_seen_messages(username,host,channel,message,seen_at,thread_root_id)
             SELECT c.username,c.host,c.channel,$4,$5,$7 FROM fed_joined_channels c
             JOIN fed_joined j ON j.username=c.username AND j.host=c.host AND j.server=c.server
             WHERE c.username=$1 AND c.host=$2 AND c.channel=$3 AND j.state='active' AND j.generation=$6
             ON CONFLICT(username,host,message) DO UPDATE SET seen_at=excluded.seen_at,thread_root_id=excluded.thread_root_id
             WHERE fed_seen_messages.channel=excluded.channel",
        ).bind(username).bind(host).bind(channel).bind(m.id).bind(now).bind(generation).bind(m.thread_root_id).execute(&mut *tx).await?;
        if stored.rows_affected() != 1 {
            return Err(not_found());
        }
    }
    tx.commit().await?;
    Ok(())
}

pub(super) enum Place {
    Server(String),
    Channel(i64),
    Message(i64, Option<String>),
}

pub(super) async fn active_generation(
    db: &Db,
    user: &User,
    host: &str,
    server: &str,
    channel: Option<i64>,
) -> Result<i64, ApiError> {
    sqlx::query_scalar(
        "SELECT j.generation FROM fed_joined j
         WHERE username=$1 AND host=$2 AND server=$3 AND state='active'
         AND (CAST($4 AS BIGINT) IS NULL OR EXISTS(
             SELECT 1 FROM fed_joined_channels c WHERE c.username=j.username
               AND c.host=j.host AND c.server=j.server AND c.channel=$4))",
    )
    .bind(&user.username)
    .bind(host)
    .bind(server)
    .bind(channel)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)
}

pub(super) async fn relay(
    state: AppState,
    user: User,
    host: String,
    op: Operation,
    place: Place,
    query: Option<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let peer = check(&state, &user, &host, CALL).await?;
    let mut req = CallRequest {
        username: user.username.clone(),
        operation: op.id().into(),
        query: query.unwrap_or_default(),
        body: body.to_vec(),
        ..Default::default()
    };
    let (server, channel) = match place {
        Place::Server(name) => {
            let server = name.to_lowercase();
            req.path.insert("name".into(), server.clone());
            (server, None)
        }
        Place::Channel(id) => {
            let server=sqlx::query_scalar::<_,String>("SELECT server FROM fed_joined_channels WHERE username=$1 AND host=$2 AND channel=$3")
                .bind(&user.username).bind(&host).bind(id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
            req.path.insert("id".into(), id.to_string());
            (server, Some(id))
        }
        Place::Message(id, emoji) => {
            let (server,channel):(String,i64)=sqlx::query_as("SELECT c.server,c.channel FROM fed_seen_messages m JOIN fed_joined_channels c
                ON c.username=m.username AND c.host=m.host AND c.channel=m.channel WHERE m.username=$1 AND m.host=$2 AND m.message=$3")
                .bind(&user.username).bind(&host).bind(id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
            req.path.insert("id".into(), id.to_string());
            if let Some(emoji) = emoji {
                req.path.insert("emoji".into(), emoji);
            }
            (server, Some(channel))
        }
    };
    let generation = active_generation(&state.db, &user, &host, &server, channel).await?;
    if op.write() {
        req.once = rchat_crypto::random::array::<16>()
            .map_err(|_| refusal("busy", Some(1)))?
            .to_vec();
    }
    if !req.in_range() {
        return Err(ApiError::invalid("Invalid request", "body"));
    }
    let bytes = send_with(&state, &peer, CALL, req.encoded_len(), |row| {
        if documents(row) {
            req.prefer_document();
        }
        req.encode_to_vec()
    })
    .await?;
    // Never return a delayed response to a membership that has ended.
    permitted(&state.db, &peer, CALL, Dir::Out).await?;
    account(&state, &user).await?;
    if active_generation(&state.db, &user, &host, &server, channel).await? != generation {
        return Err(not_found());
    }
    let reply: CallResponse =
        pb::decode_ranged(&bytes, BODY).map_err(|_| refusal("unreachable", None))?;
    let status =
        StatusCode::from_u16(reply.status as u16).map_err(|_| refusal("unreachable", None))?;
    if matches!(
        status,
        StatusCode::NOT_IMPLEMENTED | StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED
    ) {
        return Err(not_found());
    }
    if status.is_redirection() {
        return Err(refusal("unreachable", None));
    }
    let wait = reply
        .headers
        .get("retry-after")
        .and_then(|v| v.parse().ok());
    let body = reply
        .into_json_body(req.document)
        .ok_or_else(|| refusal("unreachable", None))?;
    if serde_json::from_slice::<serde::de::IgnoredAny>(&body).is_err() {
        return Err(refusal("unreachable", None));
    }
    if status.is_success() {
        if op == Operation::Server {
            remember(
                &state,
                &user,
                &host,
                &server,
                &body,
                Attempt {
                    generation,
                    joining: false,
                },
            )
            .await?;
        } else if let Some(channel) = channel {
            if op == Operation::Search {
                super::search::validate_reply(&server, channel, &body)?;
            }
            seen(
                &state,
                &user.username,
                &host,
                channel,
                generation,
                op,
                &body,
            )
            .await?;
        }
    }
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response();
    if let Some(wait) = wait {
        response.headers_mut().insert(header::RETRY_AFTER, wait);
    }
    Ok(response)
}

/// Read a joined server and refresh its visible channels
///
/// Fetches the current server details and updates the channels this account can reach through the
/// relay.
#[utoipa::path(get,path="/api/v1/remote/{host}/servers/{name}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("name"=String,Path,description="Server name")),
    responses((status=200,description="Hosted response",body=ServerDetail),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_server(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, name)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Server,
        Place::Server(name),
        None,
        Bytes::new(),
    )
    .await
}

/// List members of a joined server
///
/// Forwards the member filters to the hosting instance, which checks the caller's membership and
/// visibility.
#[utoipa::path(get,path="/api/v1/remote/{host}/servers/{name}/members",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("name"=String,Path,description="Server name"),MemberListQuery),
    responses((status=200,description="Hosted response",body=Vec<Member>),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_members(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, name)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Members,
        Place::Server(name),
        query,
        Bytes::new(),
    )
    .await
}

/// Read messages in a remote channel
///
/// Returns a page of messages the caller may read. Use a channel id from the joined server's
/// visible channels.
#[utoipa::path(get,path="/api/v1/remote/{host}/channels/{id}/messages",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Channel id"),PageQuery),
    responses((status=200,description="Hosted response",body=Vec<Message>),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_messages(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::History,
        Place::Channel(id),
        query,
        Bytes::new(),
    )
    .await
}

/// Post a message to a remote channel
///
/// Sends the message as the caller on the hosting instance and returns the stored message.
#[utoipa::path(post,path="/api/v1/remote/{host}/channels/{id}/messages",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Channel id")),request_body=SendReq,
    responses((status=200,description="Hosted response",body=Message),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_send(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Send,
        Place::Channel(id),
        None,
        body,
    )
    .await
}

/// Read replies to a remote message
///
/// Returns a page of replies to a message the caller has already loaded through this relay.
#[utoipa::path(get,path="/api/v1/remote/{host}/messages/{id}/thread",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id"),PageQuery),
    responses((status=200,description="Hosted response",body=Vec<Message>),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_thread(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Thread,
        Place::Message(id, None),
        query,
        Bytes::new(),
    )
    .await
}

/// Reply to a remote message
///
/// Posts a reply under a previously loaded message and returns the stored reply.
#[utoipa::path(post,path="/api/v1/remote/{host}/messages/{id}/thread",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),request_body=SendReq,
    responses((status=200,description="Hosted response",body=Message),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_reply(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Reply,
        Place::Message(id, None),
        None,
        body,
    )
    .await
}

/// React to a remote message
///
/// Adds the specified emoji as the caller's reaction to a previously loaded message.
#[utoipa::path(put,path="/api/v1/remote/{host}/messages/{id}/reactions/{emoji}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id"),("emoji"=String,Path,description="Reaction emoji")),
    responses((status=200,description="Hosted response",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_react(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id, emoji)): Path<(String, i64, String)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::React,
        Place::Message(id, Some(emoji)),
        None,
        Bytes::new(),
    )
    .await
}

/// Remove a reaction from a remote message
///
/// Removes the caller's reaction for this emoji. Other members' reactions remain unchanged.
#[utoipa::path(delete,path="/api/v1/remote/{host}/messages/{id}/reactions/{emoji}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id"),("emoji"=String,Path,description="Reaction emoji")),
    responses((status=200,description="Hosted response",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_unreact(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id, emoji)): Path<(String, i64, String)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Unreact,
        Place::Message(id, Some(emoji)),
        None,
        Bytes::new(),
    )
    .await
}

/// Edit a remote message
///
/// Forwards the edit to the hosting instance, which checks permission and returns the updated
/// message.
#[utoipa::path(patch,path="/api/v1/remote/{host}/messages/{id}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),request_body=EditReq,
    responses((status=200,description="Hosted response",body=Message),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_edit(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Edit,
        Place::Message(id, None),
        None,
        body,
    )
    .await
}

/// Delete a remote message
///
/// Asks the hosting instance to delete a previously loaded message using the caller's current
/// permissions.
#[utoipa::path(delete,path="/api/v1/remote/{host}/messages/{id}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_delete(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Delete,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// A page of visible voters. The cursor travels inside the response body
/// because the federation service relays only content type and retry delays.
#[derive(Serialize, ToSchema)]
pub struct RemoteVoters {
    /// Visible voters in the order supplied by the poll.
    pub(super) items: Vec<PollVoter>,
    /// Cursor for the next page, if any.
    pub(super) next: Option<String>,
}

/// Read pins in a remote channel
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(get,path="/api/v1/remote/{host}/channels/{id}/pins",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Channel id")),
    responses((status=200,description="Hosted response",body=Vec<Message>),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_pins(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Pins,
        Place::Channel(id),
        None,
        Bytes::new(),
    )
    .await
}

/// Pin a remote channel message
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(put,path="/api/v1/remote/{host}/messages/{id}/pin",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_pin(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Pin,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// Unpin a remote channel message
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(delete,path="/api/v1/remote/{host}/messages/{id}/pin",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=OkResp),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_unpin(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Unpin,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// Read a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(get,path="/api/v1/remote/{host}/polls/{id}",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_poll(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Poll,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// Vote in a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(put,path="/api/v1/remote/{host}/polls/{id}/vote",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),request_body=VoteReq,
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_vote(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Vote,
        Place::Message(id, None),
        None,
        body,
    )
    .await
}

/// Retract a remote vote
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(delete,path="/api/v1/remote/{host}/polls/{id}/vote",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_retract_vote(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Retract,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// Add an option to a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(post,path="/api/v1/remote/{host}/polls/{id}/options",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),request_body=AddOptionReq,
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_add_option(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    body: Bytes,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::AddOption,
        Place::Message(id, None),
        None,
        body,
    )
    .await
}

/// Close a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(post,path="/api/v1/remote/{host}/polls/{id}/close",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_close_poll(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Close,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// Reopen a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(post,path="/api/v1/remote/{host}/polls/{id}/reopen",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id")),
    responses((status=200,description="Hosted response",body=Poll),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_reopen_poll(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Reopen,
        Place::Message(id, None),
        None,
        Bytes::new(),
    )
    .await
}

/// List voters in a remote poll
///
/// The hosting instance checks the member's current permissions and visibility.
#[utoipa::path(get,path="/api/v1/remote/{host}/polls/{id}/voters",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Message id"),VotersQuery),
    responses((status=200,description="Hosted response",body=RemoteVoters),
    (status=404,description="Not found",body=ApiErrorBody),
    (status=503,description="Holder unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remote_voters(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, id)): Path<(String, i64)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    relay(
        state,
        user,
        host,
        Operation::Voters,
        Place::Message(id, None),
        query,
        Bytes::new(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};

    const PEER: &str = "home.example";
    const DETAIL: &[u8] = br#"{"name":"club","channels":[{"id":1},{"id":2}]}"#;

    #[tokio::test]
    async fn membership_and_holder_follow_site_and_account_changes_without_rejoining() {
        use crate::api::test_util::{each_db, site_sets};
        use serde_json::json;

        for (state, temp) in each_db("fed_membership_policy").await {
            let db = &state.db;
            db::NewUser::plain("alice").add(db).await;
            let user = db::get_user(db, "alice").await.unwrap().unwrap();
            let join = reserve(&state, &user, PEER, "club").await.unwrap();
            remember(&state, &user, PEER, "club", DETAIL, join)
                .await
                .unwrap();
            let origin = peers::origin(PEER).unwrap();
            peers::change(db, &origin, state.clock.unix(), |_| {})
                .await
                .unwrap();
            let list = |who| {
                remote_servers(
                    State(state.clone()),
                    Authed(who),
                    Query(RemotePage { cursor: None }),
                )
            };
            let holder =
                |who| remote_instance(State(state.clone()), Authed(who), Path(PEER.into()));
            let check = async |why: Option<&str>| {
                let Json(page) = list(user.clone()).await.unwrap();
                assert_eq!(page.items.len(), 1);
                let item = &page.items[0];
                assert_eq!(item.reason.as_deref(), why);
                assert_eq!(
                    item.state,
                    if why.is_some() {
                        "blocked_here"
                    } else {
                        "active"
                    }
                );
                assert_eq!(holder(user.clone()).await.unwrap().0.state, item.state);
            };
            check(None).await;
            site_sets(&state, json!({"fed":false})).await;
            check(Some("servers_out_off")).await;
            site_sets(&state, json!({"fed":true,"fed_allowlist":true})).await;
            check(Some("host_not_allowed")).await;
            peers::change(db, &origin, state.clock.unix(), |row| row.allowed = true)
                .await
                .unwrap();
            check(None).await;
            site_sets(&state, json!({"fed_servers_out":"listed"})).await;
            check(Some("host_not_allowed")).await;
            sqlx::query("INSERT INTO fed_server_policies VALUES ('servers.out','host',$1,'allow')")
                .bind(PEER)
                .execute(db)
                .await
                .unwrap();
            check(None).await;
            sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) VALUES($1,'join_remote_servers','false',1)")
                .bind(user.uid).execute(db).await.unwrap();
            check(Some("account_not_allowed")).await;
            sqlx::query("DELETE FROM user_policy WHERE uid=$1 AND key='join_remote_servers'")
                .bind(user.uid)
                .execute(db)
                .await
                .unwrap();
            check(None).await;
            assert_eq!(
                active_generation(db, &user, PEER, "club", Some(1))
                    .await
                    .unwrap(),
                join.generation
            );
            let mut stale = user.clone();
            stale.uid += 1;
            assert!(list(stale.clone()).await.is_err());
            assert!(holder(stale).await.is_err());
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn a_delayed_response_cannot_reopen_a_membership_or_change_message_ownership() {
        let (state, path) = temp_state("fed_member_responses").await;
        let db = &state.db;
        db::NewUser::plain("alice").add(db).await;
        let mut user = db::get_user(db, "alice").await.unwrap().unwrap();
        let first = reserve(&state, &user, PEER, "club").await.unwrap();
        sqlx::query("UPDATE fed_joined SET state='removed' WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        let next = reserve(&state, &user, PEER, "club").await.unwrap();
        assert_ne!(first.generation, next.generation);
        assert!(
            remember(&state, &user, PEER, "club", DETAIL, first)
                .await
                .is_err()
        );
        remember(&state, &user, PEER, "club", DETAIL, next)
            .await
            .unwrap();
        let stored = active_generation(db, &user, PEER, "club", Some(2))
            .await
            .unwrap();
        assert_eq!(stored, next.generation);
        let record = |generation, channel| {
            let raw: &[u8] = match channel {
                1 => br#"[{"id":42,"channel_id":1}]"#,
                _ => br#"[{"id":41,"channel_id":2},{"id":42,"channel_id":2}]"#,
            };
            seen(
                &state,
                "alice",
                PEER,
                channel,
                generation,
                Operation::History,
                raw,
            )
        };
        assert!(record(first.generation, 1).await.is_err());
        record(stored, 1).await.unwrap();
        record(stored, 1).await.unwrap();
        assert!(record(stored, 2).await.is_err());
        let rows: Vec<(i64, i64)> =
            sqlx::query_as("SELECT message,channel FROM fed_seen_messages WHERE username='alice'")
                .fetch_all(db)
                .await
                .unwrap();
        assert_eq!(rows, vec![(42, 1)]);
        let active = reserve(&state, &user, PEER, "club").await.unwrap();
        assert!(!active.joining);
        assert_eq!(active.generation, next.generation);
        let hidden = br#"{"name":"club","channels":[{"id":2}]}"#;
        assert!(
            remember(
                &state,
                &user,
                PEER,
                "club",
                hidden,
                Attempt {
                    joining: false,
                    ..first
                }
            )
            .await
            .is_err()
        );
        remember(&state, &user, PEER, "club", hidden, active)
            .await
            .unwrap();
        assert!(
            active_generation(db, &user, PEER, "club", Some(1))
                .await
                .is_err()
        );
        let rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM fed_seen_messages WHERE username='alice'")
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(rows, 0);
        user.uid += 1;
        assert!(reserve(&state, &user, PEER, "club").await.is_err());
        assert!(
            remember(&state, &user, PEER, "club", DETAIL, active)
                .await
                .is_err()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn ambiguous_channel_maps_are_rejected_atomically() {
        let (state, path) = temp_state("fed_member_channels").await;
        let db = &state.db;
        db::NewUser::plain("bob").add(db).await;
        let user = db::get_user(db, "bob").await.unwrap().unwrap();
        let club = reserve(&state, &user, PEER, "club").await.unwrap();
        remember(&state, &user, PEER, "club", DETAIL, club)
            .await
            .unwrap();
        let other = reserve(&state, &user, PEER, "other").await.unwrap();
        let overlap = br#"{"name":"other","channels":[{"id":3},{"id":2}]}"#;
        let repeated = br#"{"name":"other","channels":[{"id":3},{"id":3}]}"#;
        for raw in [overlap, repeated] {
            assert!(
                remember(&state, &user, PEER, "other", raw, other)
                    .await
                    .is_err()
            );
        }
        assert!(
            active_generation(db, &user, PEER, "other", None)
                .await
                .is_err()
        );
        let channels: Vec<i64> = sqlx::query_scalar(
            "SELECT channel FROM fed_joined_channels WHERE username='bob' ORDER BY channel",
        )
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(channels, vec![1, 2]);
        done(state, path).await;
    }
}
