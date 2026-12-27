//! Signed, read-only profile projections. The authenticated origin supplies
//! the reader's domain. A remote name is never resolved as a local user.

use std::time::Duration;

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use prost::Message;
use rchat_fed::{
    call::Origin,
    connect::ConnectError,
    health::{self, Dir},
    levels::Service,
    pb::{self, PostsServiceReadRequest as Request, PostsServiceReadResponse as Reply},
    registry,
};

use super::{incoming, lookup, outgoing, peers};
use crate::{
    api::{self, ApiError, Settings, SettingsExt, access::not_found, profile_posts::remote},
    db::User,
    state::AppState,
};

const METHOD: &str = "/rchat.fed.v1.PostsService/Read";
const REQUEST_BYTES: usize = 1024;
const REPLY_BYTES: usize = 64 * 1024;
const PAGE: u32 = 20;

pub(super) fn protocol_routes() -> Router<AppState> {
    Router::new().route(&format!("/fed{METHOD}"), post(receive))
}

fn username(name: &str) -> bool {
    name == name.trim()
        && api::names::could_be_username(name)
        && !name.chars().any(api::names::hidden_char)
        && name == name.to_lowercase()
}

pub(crate) fn target(host: &str, name: &str) -> Result<(Origin, String), ApiError> {
    let peer = peers::origin(&host.to_ascii_lowercase()).ok_or_else(not_found)?;
    let name = name.to_lowercase();
    if !username(&name) {
        return Err(not_found());
    }
    Ok((peer, name))
}

fn valid(request: &Request) -> bool {
    username(&request.reader)
        && username(&request.username)
        && request.before >= 0
        && (1..=PAGE).contains(&request.limit)
        && (!request.follow || (request.before == 0 && request.limit == 1))
}

fn busy(wait: u64) -> Response {
    let error = ConnectError::refused(pb::Refusal {
        reason: pb::RefusalReason::Busy as i32,
        ..Default::default()
    })
    .expect("valid refusal");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::RETRY_AFTER, wait.to_string()),
        ],
        error.to_json(),
    )
        .into_response()
}

async fn receive(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let peer = match incoming::authorize(&state, &headers, &body, METHOD).await {
        Ok(origin) => origin,
        Err(response) => return response,
    };
    let host = peer.authority();
    let Ok(cold) = lookup::cold_host(&state, host).await else {
        return busy(30);
    };
    let domain = registry::budget_domain(host, cold);
    let key = format!("in:profiles:{domain}");
    if let Err(wait) = lookup::cache::spend(&state, &key, 600, 60).await {
        return busy(wait.as_secs_f64().ceil().max(1.0) as u64);
    }
    let Some(request) = pb::decode::<Request>(&body, REQUEST_BYTES)
        .ok()
        .filter(valid)
    else {
        return incoming::invalid(&state, &peer, &headers, METHOD).await;
    };
    let reply = match remote::public_page(&state, host, &request).await {
        Ok(reply) => reply,
        Err(error) if error.status().is_server_error() => return busy(30),
        Err(_) => Reply::default(),
    };
    (
        [
            (header::CONTENT_TYPE, "application/proto"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        reply.encode_to_vec(),
    )
        .into_response()
}

async fn budget(state: &AppState, peer: &Origin, me: &User) -> Result<(), ApiError> {
    let limited = |wait| api::lookup::limited("fed_lookup", api::lookup::TOO_MANY, wait);
    let limits = &state.limits;
    lookup::cache::spend(
        state,
        &format!("reads:user:{}", me.username),
        limits.fed_lookups_per_account_hour,
        3600,
    )
    .await
    .map_err(limited)?;
    if peers::read(&state.db, peer.authority()).await?.is_none() {
        lookup::cache::spend(
            state,
            &format!("new:user:{}", me.username),
            limits.fed_lookup_new_hosts_per_account_hour as u32,
            3600,
        )
        .await
        .map_err(limited)?;
        lookup::cache::spend(
            state,
            "new",
            limits.fed_lookup_new_hosts_per_minute as u32,
            60,
        )
        .await
        .map_err(limited)?;
    }
    Ok(())
}

fn text(value: &str, limit: usize) -> bool {
    value.chars().count() <= limit
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

pub(crate) fn valid_account(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn matches_request(request: &Request, reply: &Reply) -> bool {
    if reply.username != request.username
        || reply.display_name.chars().count() > api::NAME_MAX
        || reply.display_name.chars().any(api::names::hidden_char)
        || !valid_account(&reply.account)
        || reply.posts.is_empty()
        || reply.posts.len() > request.limit as usize
        || (request.follow && !reply.can_follow)
    {
        return false;
    }
    let mut cursor = request.before;
    for post in &reply.posts {
        if !(1..=9_007_199_254_740_991).contains(&post.id)
            || (cursor != 0 && post.id >= cursor)
            || post.body.trim().is_empty()
            || !text(&post.body, 500)
            || !text(&post.content_warning, 200)
            || !(1..=253_402_300_799).contains(&post.created_at)
            || !(0..=253_402_300_799).contains(&post.edited_at)
        {
            return false;
        }
        cursor = post.id;
    }
    reply.next_before == 0 || reply.next_before == cursor
}

/// Recheck both the policy and the negotiated instance after the network
/// round trip. Pairing its id with the account token protects subscriptions
/// against either a new owner of the domain or a reused username.
pub(crate) async fn read(
    state: &AppState,
    me: &User,
    peer: &Origin,
    name: &str,
    before: Option<i64>,
    size: usize,
    follow: bool,
) -> Result<(Reply, String), ApiError> {
    let request = Request {
        username: name.to_owned(),
        reader: me.username.clone(),
        before: before.unwrap_or_default(),
        limit: size.min(PAGE as usize) as u32,
        follow,
    };
    if !valid(&request) {
        return Err(not_found());
    }
    budget(state, peer, me).await?;
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        outgoing::call(state, peer, METHOD, request.encode_to_vec(), REPLY_BYTES),
    )
    .await
    .map_err(|_| not_found())?
    .map_err(|_| not_found())?;
    let reply = pb::decode::<Reply>(&bytes, REPLY_BYTES).ok();
    if reply
        .as_ref()
        .is_some_and(|value| value == &Reply::default())
    {
        return Err(not_found());
    }
    let Some(reply) = reply.filter(|value| matches_request(&request, value)) else {
        let now = state.clock.unix();
        peers::change(&state.db, peer, now, |row| {
            row.apply(
                health::Event::OutBadReply {
                    svc: Service::Profiles,
                },
                now,
            )
        })
        .await?;
        return Err(not_found());
    };
    let row = peers::read(&state.db, peer.authority())
        .await?
        .ok_or_else(not_found)?;
    let settings = Settings::cached(&state.db).await;
    let now = state.clock.unix();
    if !settings.fed
        || !settings.fed_profiles
        || (settings.fed_allowlist && !row.allowed)
        || !health::gate(
            &row.health,
            peers::local_caps(),
            Service::Profiles,
            Dir::Out,
            now,
            None,
        )
        .go()
        || !peers::sibling_gate(&state.db, &row, Service::Profiles, Dir::Out, now)
            .await?
            .go()
    {
        return Err(not_found());
    }
    Ok((reply, row.health.id.ok_or_else(not_found)?))
}

#[cfg(test)]
mod tests;
