//! ActivityPub discovery and delivery. Remote I/O is confined to http.rs.
//! No ambient credential, request header or response URL supplies a signer.
use super::*;
use crate::single_flight::SingleFlight;
use std::time::Duration;

mod budget;
mod cache;
mod documents;
mod http;
#[cfg(test)]
mod tests;

static FETCHES: SingleFlight = SingleFlight::new();

async fn allowed(state: &AppState, url: &Url) -> Result<(), ApiError> {
    // The registry checks the configured federation ports, public origin,
    // instance aliases, allowlist and directional blocks. Include domains
    // served by this runtime, even before consulting the actor cache.
    if state.domains.serves(url) || !policy::host_allowed(state, url.authority(), false).await? {
        return Err(not_found());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Purpose {
    Discover,
    Publish,
    Withdraw,
}

#[derive(Clone, Copy)]
struct Signer<'a> {
    name: &'a str,
    uid: i64,
    purpose: Purpose,
}

impl<'a> Signer<'a> {
    async fn current(
        state: &AppState,
        name: &'a str,
        uid: i64,
        purpose: Purpose,
    ) -> Result<Self, ApiError> {
        let signer = Self { name, uid, purpose };
        signer.check(state).await?;
        Ok(signer)
    }

    async fn check(self, state: &AppState) -> Result<(), ApiError> {
        if self.uid <= 0 {
            return Err(not_found());
        }
        let allowed = match self.purpose {
            Purpose::Withdraw => sqlx::query(
                "SELECT 1 FROM users WHERE username=$1 AND uid=$2
                     AND suspended_at IS NULL AND password_hash<>'!purging'",
            )
            .bind(self.name)
            .bind(self.uid)
            .fetch_optional(&state.db)
            .await?
            .is_some(),
            Purpose::Discover | Purpose::Publish => {
                account(state, self.name).await? == self.uid
                    && policy::actor_allowed(state, self.name).await?
                    && (!matches!(self.purpose, Purpose::Discover)
                        || social_policy::author(state, self.name)
                            .await?
                            .activitypub_receive)
            }
        };
        allowed.then_some(()).ok_or_else(not_found)
    }
}

pub(super) async fn discover(state: &AppState, handle: &str) -> Result<RemoteActor, ApiError> {
    resolve(state, handle, None).await
}

/// Only the authenticated owner's explicit discovery can authorize a retry
/// as their public actor. WebFinger itself is always anonymous.
pub(super) async fn discover_as(
    state: &AppState,
    handle: &str,
    username: &str,
    uid: i64,
) -> Result<RemoteActor, ApiError> {
    let signer = Signer::current(state, username, uid, Purpose::Discover).await?;
    resolve(state, handle, Some(signer)).await
}

async fn resolve(
    state: &AppState,
    handle: &str,
    signer: Option<Signer<'_>>,
) -> Result<RemoteActor, ApiError> {
    let who = documents::Handle::parse(handle)?;
    let url = who.webfinger()?;
    allowed(state, &url).await?;
    budget::lookup(state, &who.host, signer.map(|s| s.uid)).await?;
    let id = who.actor_url(&http::webfinger(state, &url).await?)?;
    fetch(state, &id, false, signer, Some(&who)).await
}

/// An unverified incoming activity may never make us sign a request on
/// behalf of its addressee. Resolve the exact actor, never the key URL.
pub(super) async fn actor_by_id(
    state: &AppState,
    id: &str,
    refresh: bool,
) -> Result<RemoteActor, ApiError> {
    fetch(state, &documents::endpoint(id)?, refresh, None, None).await
}

/// Outbound delivery only. A challenge can be answered as the currently
/// authorized sender, never as a user named in a remote document.
pub(super) async fn actor_by_id_as(
    state: &AppState,
    id: &str,
    refresh: bool,
    username: &str,
    uid: i64,
) -> Result<RemoteActor, ApiError> {
    let signer = Signer::current(state, username, uid, Purpose::Publish).await?;
    fetch(
        state,
        &documents::endpoint(id)?,
        refresh,
        Some(signer),
        None,
    )
    .await
}

async fn fetch(
    state: &AppState,
    url: &Url,
    refresh: bool,
    signer: Option<Signer<'_>>,
    handle: Option<&documents::Handle>,
) -> Result<RemoteActor, ApiError> {
    allowed(state, url).await?;
    let key = format!("{}\n{url}", db::pool_key(&state.db));
    let _fetch = tokio::time::timeout(Duration::from_secs(12), FETCHES.enter(&key))
        .await
        .map_err(|_| ApiError::rate("ActivityPub lookup is busy.", Some(1)))?;
    let cached = if refresh {
        None
    } else {
        cache::fresh(state, url.as_str()).await?
    };
    let persist = cached.is_none();
    let peer = match cached {
        Some(peer) => peer,
        None => {
            if handle.is_none() {
                budget::lookup(state, url.authority(), None).await?;
            }
            let bytes = http::actor(state, url, signer).await?;
            documents::parse_actor(url, &bytes)?
        }
    };
    if peer.id != url.as_str()
        || handle.is_some_and(|who| {
            who.host != peer.host || !who.username.eq_ignore_ascii_case(&peer.username)
        })
    {
        return Err(invalid());
    }
    allowed(state, url).await?;
    if persist {
        cache::store(state, &peer).await?;
    }
    Ok(peer)
}

pub(super) async fn send(
    state: &AppState,
    username: &str,
    uid: i64,
    peer: &RemoteActor,
    body: &[u8],
) -> Result<u16, ApiError> {
    let signer = Signer::current(state, username, uid, Purpose::Publish).await?;
    deliver(state, signer, peer, body).await
}

pub(super) async fn withdraw(
    state: &AppState,
    username: &str,
    uid: i64,
    peer: &RemoteActor,
    body: &[u8],
) -> Result<u16, ApiError> {
    let signer = Signer::current(state, username, uid, Purpose::Withdraw).await?;
    deliver(state, signer, peer, body).await
}

async fn deliver(
    state: &AppState,
    signer: Signer<'_>,
    peer: &RemoteActor,
    body: &[u8],
) -> Result<u16, ApiError> {
    if body.len() > state.limits.fed_body_kib.saturating_mul(1024) {
        return Err(invalid());
    }
    let withdrawal = matches!(signer.purpose, Purpose::Withdraw);
    documents::outgoing(body, &actor(&origin(state)?, signer.name), withdrawal)?;
    let inbox = documents::validate(peer)?;
    allowed(state, &inbox).await?;
    // Delivery refreshes the actor before its final lease, audience and
    // publication checks. If routing changed meanwhile, require the worker
    // to repeat those checks instead of issuing a GET with a prepared body.
    if !cache::fresh(state, &peer.id).await?.is_some_and(|current| {
        current.id == peer.id && current.host == peer.host && current.inbox == peer.inbox
    }) {
        return Err(ApiError::unavailable(
            "ActivityPub recipient changed.",
            Some(1),
        ));
    }
    http::post(state, &inbox, signer, body).await
}
