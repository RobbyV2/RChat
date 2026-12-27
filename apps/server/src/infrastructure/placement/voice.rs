//! Select an SFU only after admission. The placement view suggests an owner
//! for an empty room. Redis serializes simultaneous joins and pins that owner
//! until the last participant leaves, across catalog changes and rolling drains.
use super::{PlacementCopy, View};
use crate::sfu::{Admitted, Refusal, SfuTarget};
use crate::state::AppState;
use redis::aio::ConnectionManager;
use sha2::{Digest, Sha256};
use std::time::Duration;

#[cfg(test)]
mod tests;

const WAIT: Duration = Duration::from_secs(2);
const LIFE: u64 = 20;

// A call's identity does not include its current group. Neither a channel
// rename nor moving its server should separate the next caller from the room.
// In particular the shared P2P secret must never be present in a Redis key.
fn unit(target: &SfuTarget) -> String {
    let mut hash = Sha256::new();
    hash.update(b"rchat-sfu-call-v1\0");
    match target {
        SfuTarget::Voice { channel_id } => {
            hash.update(b"voice");
            hash.update(channel_id.to_be_bytes());
        }
        SfuTarget::Dm { dm_id } => {
            hash.update(b"dm");
            hash.update(dm_id.to_be_bytes());
        }
        SfuTarget::P2p { rid } => {
            hash.update(b"peer");
            hash.update(rid);
        }
    }
    hex::encode(hash.finalize())
}

fn running(copy: &PlacementCopy) -> bool {
    !copy.older && !copy.draining && copy.roles.iter().any(|r| r == "sfu")
}

// The sfu role alone doesn't prove a media port is running. Apply the same
// required tags, preferences, dedicated-pool fallback and rendezvous hash as
// other placed work, restricted to origins with a ready signaling worker.
fn choose(view: &View, server: Option<&str>, call: &str, ready: &[u32]) -> Option<u32> {
    let key = view.group(server);
    let available = View {
        bus: true,
        copies: ready
            .iter()
            .filter_map(|id| {
                let c = view.copies.get(id)?;
                (running(c) && c.origin == *id).then(|| (*id, c.clone()))
            })
            .collect(),
        ..View::default()
    };
    let choices = available.candidates(view.catalog.groups.get(key), "sfu");
    let winner = choices.choose(key, call)?;
    available
        .copies
        .values()
        .find(|c| c.id == winner)
        .map(|c| c.origin)
}

fn marker(prefix: &str, origin: u32) -> String {
    format!("{prefix}:sfu:ready:{origin}")
}

/// Only advertise after subscribing to the sealed signaling channel. These
/// short TTLs also exclude pre-placement builds and disabled SFU roles.
pub(crate) async fn advertise(state: &AppState) {
    let Some(bus) = &state.bus else { return };
    if state.sfu.is_none() || !bus.frames().sealed() || !state.hub.ready() || state.hub.draining() {
        return;
    }
    let (conn, prefix) = bus.placement_connection();
    let mut conn = conn.clone();
    let mut set = redis::cmd("SET");
    set.arg(marker(prefix, state.hub.instance()))
        .arg("1")
        .arg("EX")
        .arg(12);
    let _ = tokio::time::timeout(WAIT, set.query_async::<()>(&mut conn)).await;
}

async fn candidate(
    state: &AppState,
    admitted: &Admitted,
    call: &str,
    conn: &mut ConnectionManager,
    prefix: &str,
    relay: bool,
) -> Result<Option<u32>, Refusal> {
    let server = match admitted.target() {
        SfuTarget::Voice { channel_id } => Some(
            state
                .hub
                .room_server(*channel_id)
                .ok_or(Refusal::NotFound)?,
        ),
        _ => None,
    };
    let runtime = state.hub.placement();
    let me = state.hub.instance();
    let mut ready = Vec::new();
    if relay {
        let ids: Vec<u32> = runtime
            .view
            .read()
            .unwrap()
            .copies
            .values()
            .filter(|c| c.origin != me && running(c))
            .map(|c| c.origin)
            .collect();
        if !ids.is_empty() {
            let keys: Vec<_> = ids.iter().map(|id| marker(prefix, *id)).collect();
            let live: Vec<Option<String>> = redis::cmd("MGET")
                .arg(keys)
                .query_async(conn)
                .await
                .map_err(|_| Refusal::Full)?;
            ready.extend(
                ids.into_iter()
                    .zip(live)
                    .filter_map(|(id, present)| (present.as_deref() == Some("1")).then_some(id)),
            );
        }
    }
    if state.sfu.is_some() && !state.hub.draining() {
        ready.push(me);
    }
    let view = runtime.view.read().unwrap();
    if view.config.is_none() {
        // A legacy, unplaced bus has no remote membership to choose from.
        return Ok(ready.contains(&me).then_some(me));
    }
    Ok(choose(&view, server.as_deref(), call, &ready))
}

// KEYS: owner, expiring participants. ARGV: operation, proposed/expected
// owner, unguessable connection id, lifetime in seconds. Redis TIME gives
// every contender the same clock. A stale refresh cannot recreate a lease
// or remove a newer participant. Joining an existing call ignores placement.
const UPDATE: &str = r#"
local now = tonumber(redis.call('TIME')[1])
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', now)
local owner = redis.call('GET', KEYS[1])
local last = redis.call('ZREVRANGE', KEYS[2], 0, 0, 'WITHSCORES')[2]
local expires = now + tonumber(ARGV[4])
-- Losing one half of an assignment must not create a second room.
if last and not owner then return false end
if not last then owner = false end
if ARGV[1] == 'join' then
    -- A wave of unanswered joins must not keep a crashed owner alive.
    -- Only the owner accepting or renewing a seat extends its deadline.
    if owner then expires = tonumber(last) else owner = ARGV[2] end
    if owner == '' then return false end
elseif not owner or owner ~= ARGV[2] or not redis.call('ZSCORE', KEYS[2], ARGV[3]) then
    return false
elseif ARGV[1] == 'leave' then
    redis.call('ZREM', KEYS[2], ARGV[3])
    if redis.call('ZCARD', KEYS[2]) == 0 then redis.call('DEL', KEYS[1], KEYS[2]) end
    return owner
end
redis.call('ZADD', KEYS[2], expires, ARGV[3])
redis.call('SET', KEYS[1], owner, 'EX', ARGV[4])
redis.call('EXPIRE', KEYS[2], ARGV[4])
return owner
"#;

pub(crate) struct Lease {
    pub(crate) owner: u32,
    pub(crate) seat: String,
    key: String,
}

impl Lease {
    fn new(prefix: &str, call: &str, owner: u32, seat: String) -> Self {
        Self {
            owner,
            seat,
            key: format!("{prefix}:sfu:call:{call}"),
        }
    }

    async fn update(
        &self,
        conn: &mut ConnectionManager,
        action: &str,
        proposed: Option<u32>,
    ) -> Option<u32> {
        let result: Option<String> = redis::cmd("EVAL")
            .arg(UPDATE)
            .arg(2)
            .arg(&self.key)
            .arg(format!("{}:seats", self.key))
            .arg(action)
            .arg(proposed.map(|id| id.to_string()).unwrap_or_default())
            .arg(&self.seat)
            .arg(LIFE)
            .query_async(conn)
            .await
            .ok()?;
        result?.parse().ok()
    }

    pub(crate) async fn claim(
        state: &AppState,
        admitted: &Admitted,
        relay: bool,
    ) -> Result<Option<Self>, Refusal> {
        let Some(bus) = &state.bus else {
            return Ok(None);
        };
        let (manager, prefix) = bus.placement_connection();
        let mut conn = manager.clone();
        let call = unit(admitted.target());
        let seat = hex::encode(rchat_crypto::random::array::<16>().map_err(|_| Refusal::Full)?);
        let mut lease = Self::new(prefix, &call, state.hub.instance(), seat);
        tokio::time::timeout(WAIT, async {
            let proposed = candidate(state, admitted, &call, &mut conn, prefix, relay).await?;
            lease.owner = lease
                .update(&mut conn, "join", proposed)
                .await
                .ok_or(Refusal::Full)?;
            Ok(Some(lease))
        })
        .await
        .unwrap_or(Err(Refusal::Full))
    }

    /// An incoming command cannot assign work. Only an existing, live seat
    /// of this very target and process may be accepted by the media worker.
    pub(crate) async fn accept(
        state: &AppState,
        admitted: &Admitted,
        seat: String,
    ) -> Option<Self> {
        let (_, prefix) = state.bus.as_ref()?.placement_connection();
        let lease = Self::new(prefix, &unit(admitted.target()), state.hub.instance(), seat);
        lease.renew(state).await.then_some(lease)
    }

    async fn existing(&self, state: &AppState, action: &str) -> bool {
        let Some(bus) = &state.bus else { return false };
        let mut conn = bus.placement_connection().0.clone();
        tokio::time::timeout(WAIT, self.update(&mut conn, action, Some(self.owner)))
            .await
            .ok()
            .flatten()
            == Some(self.owner)
    }

    pub(crate) async fn renew(&self, state: &AppState) -> bool {
        state.hub.ready() && self.existing(state, "renew").await
    }

    pub(crate) async fn release(&self, state: &AppState) {
        let _ = self.existing(state, "leave").await;
    }
}
