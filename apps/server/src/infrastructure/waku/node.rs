//! Each dedicated node has one draining Filter queue. Serialize requests
//! and bind that queue to a single session, scope lifetime and server copy.

use super::{
    ApiError, AppState, Session, WakuFrame, WakuMeshRequest, WakuNodeInfo, invalid, push_limit,
    refused, rest, unavailable,
};
use anyhow::ensure;
use rchat_mesh::seal::FrameHash;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, sleep, timeout};

#[derive(Clone, Default)]
pub(crate) struct Config(Arc<[Arc<Node>]>);

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakuNodes")
            .field("count", &self.0.len())
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    uid: i64,
    port: u16,
    cluster: u16,
    shard: u16,
}

impl Config {
    pub(crate) fn load(env: &rchat_settings::Env<'_>) -> anyhow::Result<Self> {
        let Some(raw) = env.required_secret(&rchat_settings::items::WAKU_NODES)? else {
            return Ok(Self::default());
        };
        Self::parse(&raw)
    }

    pub(super) fn parse(raw: &str) -> anyhow::Result<Self> {
        ensure!(raw.len() <= 8192, "WAKU_NODES exceeds 8 KiB");
        let entries: Vec<Entry> = serde_json::from_str(raw)
            .map_err(|_| anyhow::anyhow!("WAKU_NODES must be a list of private node settings"))?;
        ensure!(
            entries.len() <= 16,
            "WAKU_NODES supports up to 16 dedicated nodes"
        );
        let mut nodes = Vec::<Arc<Node>>::new();
        let mut ports = std::collections::HashSet::new();
        for item in entries {
            ensure!(
                (1..=32).contains(&item.name.len())
                    && item
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    && item.uid > 0
                    && item.port > 0
                    && ports.insert(item.port)
                    && item.cluster != 1
                    && item.shard < 1024
                    && !nodes
                        .iter()
                        .any(|n| n.uid == item.uid && n.info.name == item.name),
                "WAKU_NODES needs unique names and ports, positive user IDs and private static shards"
            );
            let budget = nodes
                .iter()
                .find(|n| n.uid == item.uid)
                .map(|n| n.budget.clone())
                .unwrap_or_else(|| {
                    Arc::new(Budget {
                        filters: Arc::new(Semaphore::new(8)),
                        pushes: Mutex::default(),
                    })
                });
            nodes.push(Arc::new(Node {
                uid: item.uid,
                budget,
                info: WakuNodeInfo {
                    name: item.name,
                    cluster: item.cluster,
                    shard: item.shard,
                    selection: hex::encode(rand::random::<[u8; 16]>()),
                },
                client: rest::Client::new(item.port, item.cluster, item.shard)?,
                state: Mutex::default(),
            }));
        }
        Ok(Self(nodes.into()))
    }

    pub(super) fn choices(&self, uid: i64) -> Vec<WakuNodeInfo> {
        self.0
            .iter()
            .filter(|n| n.uid == uid)
            .map(|n| n.info.clone())
            .collect()
    }

    pub(super) fn chosen(&self, uid: i64, info: &WakuNodeInfo) -> Result<&Arc<Node>, ApiError> {
        self.0
            .iter()
            .find(|n| n.uid == uid && n.info == *info)
            .ok_or_else(refused)
    }
}

pub(super) struct Node {
    uid: i64,
    budget: Arc<Budget>,
    info: WakuNodeInfo,
    client: rest::Client,
    state: Mutex<Runtime>,
}

// Separate node choices for the same UID share the account allowances.
struct Budget {
    filters: Arc<Semaphore>,
    pushes: Mutex<Vec<Instant>>,
}

#[derive(Default)]
struct Runtime {
    lease: Option<Lease>,
    starts: Vec<Instant>,
}

struct Lease {
    _slot: OwnedSemaphorePermit,
    domain: i64,
    session: String,
    handle: String,
    topics: Vec<String>,
    ready: bool,
    start: Instant,
    refreshed: Instant,
    polled: Option<Instant>,
    seen: std::collections::HashSet<FrameHash>,
}

impl Lease {
    fn expired(&self) -> bool {
        self.start.elapsed() >= Duration::from_secs(3600)
            || self.polled.unwrap_or(self.start).elapsed() >= Duration::from_secs(45)
    }
}

fn charge(times: &mut Vec<Instant>, max: usize) -> Result<(), ApiError> {
    times.retain(|t| t.elapsed() < Duration::from_secs(60));
    if times.len() >= max {
        return Err(ApiError::rate("Private mesh relay limit reached", Some(60)));
    }
    times.push(Instant::now());
    Ok(())
}

impl Node {
    fn expire(self: &Arc<Self>, start: Instant) {
        let node = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(10)).await;
                let Some(node) = node.upgrade() else { return };
                let mut runtime = node.state.lock().await;
                let Some(lease) = runtime.lease.as_ref().filter(|l| l.start == start) else {
                    return;
                };
                if lease.expired() {
                    let _ = node.client.filter(&lease.topics, false).await;
                    runtime.lease = None;
                    return;
                }
            }
        });
    }

    pub(super) async fn execute(
        self: &Arc<Self>,
        state: &AppState,
        session: &Session,
        req: WakuMeshRequest,
    ) -> Result<Vec<WakuFrame>, ApiError> {
        if req.handle.len() != 32
            || !req
                .handle
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || (req.action == "push") != req.frame.is_some()
            || (req.action == "subscribe") == req.topics.is_empty()
        {
            return Err(invalid());
        }
        let mut guard = timeout(Duration::from_secs(8), self.state.lock())
            .await
            .map_err(|_| unavailable())?;
        let runtime = &mut *guard;
        let key = crate::db::secret_key(&session.token);
        let domain = crate::infrastructure::domains::request_id();
        let limit = if req.action != "close" {
            if !req.consent {
                return Err(refused());
            }
            // This operation may have waited behind a previous poll. Don't
            // act on the request's old session if it was revoked meanwhile.
            let (user, created) = crate::api::session_for_token(state, &session.token)
                .await?
                .ok_or_else(refused)?;
            if user.uid != self.uid
                || user.username != session.user.username
                || created != session.created_at
                || user.suspended_at.is_some()
                || crate::api::restricted(&state.db, &user, state.clock.unix()).await
            {
                return Err(refused());
            }
            push_limit(state, session).await?
        } else {
            0
        };
        let now = rest::current(state.clock.unix())?;
        if req.action == "subscribe" {
            if req.topics.len() > 2
                || !req.topics.iter().all(|t| rest::topic_ok(t, now))
                || (req.topics.len() == 2 && req.topics[0] == req.topics[1])
            {
                return Err(invalid());
            }
            if runtime.lease.is_some() {
                return Err(unavailable());
            }
            charge(&mut runtime.starts, 6)?;
            let start = Instant::now();
            let lease = runtime.lease.insert(Lease {
                _slot: self
                    .budget
                    .filters
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| unavailable())?,
                domain,
                session: key,
                handle: req.handle,
                topics: req.topics,
                ready: false,
                start,
                refreshed: start,
                polled: None,
                seen: Default::default(),
            });
            self.expire(start);
            self.client.filter(&lease.topics, true).await?;
            lease.ready = true;
            return Ok(vec![]);
        }
        let lease = runtime
            .lease
            .as_mut()
            .filter(|l| l.session == key && l.domain == domain && l.handle == req.handle)
            .ok_or_else(refused)?;
        if req.action == "close" {
            self.client.filter(&lease.topics, false).await?;
            runtime.lease = None;
            return Ok(vec![]);
        }
        if !lease.ready || lease.expired() || !lease.topics.iter().all(|t| rest::topic_ok(t, now)) {
            return Err(refused());
        }
        match req.action.as_str() {
            "poll" => {
                if lease
                    .polled
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
                {
                    return Err(ApiError::rate("Poll the private node less often", Some(2)));
                }
                lease.polled = Some(Instant::now());
                if lease.refreshed.elapsed() >= Duration::from_secs(120) {
                    self.client.filter(&lease.topics, true).await?;
                    lease.refreshed = Instant::now();
                }
                let mut frames = Vec::new();
                for topic in &lease.topics {
                    frames.extend(self.client.poll(topic, now).await?);
                }
                Ok(frames)
            }
            "push" => {
                let frame = req.frame.ok_or_else(invalid)?;
                if !lease.topics.contains(&frame.topic) {
                    return Err(refused());
                }
                let id = frame.check(now)?;
                if !lease.seen.contains(&id) {
                    charge(&mut *self.budget.pushes.lock().await, limit)?;
                    self.client.push(&frame, state.clock.unix_ms()).await?;
                    lease.seen.insert(id);
                }
                Ok(vec![])
            }
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
impl Config {
    pub(super) fn isolated(uid: i64, emulator: super::tests::Emulator) -> Self {
        let mut config = Self::parse(
            &serde_json::json!([{
                "name":"studio","uid":uid,"port":8645,"cluster":99,"shard":7
            }])
            .to_string(),
        )
        .unwrap();
        let nodes = Arc::get_mut(&mut config.0).unwrap();
        Arc::get_mut(&mut nodes[0]).unwrap().client.emulator = Some(emulator);
        config
    }
}
