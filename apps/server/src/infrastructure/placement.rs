//! A placement is a work-routing decision, never an access grant. Every copy keeps
//! the same server database. Missing assignments retain the existing default queues.
pub(crate) mod admin;
pub(crate) mod buckets;
mod copies;
pub(crate) mod engines;
mod groups;
pub(crate) mod live;
pub(crate) mod sockets;
pub(crate) mod streams;
#[cfg(test)]
mod tests;
pub(crate) mod voice;

use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;
use std::time::Duration;

use anyhow::ensure;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use utoipa::ToSchema;

use crate::config::Roles;
use crate::db::Db;
use crate::hub::Hub;
use crate::state::AppState;
use crate::ws::WsEvent;
pub(crate) use admin::routes;
use copies::{Origin, PlacementCopy};
use groups::{Catalog, PlacementGroup};

const GROUPS_MAX: usize = 256;
const OWN_STREAMS_MAX: usize = 16;
const LIVE_SECS: i64 = 120;
const POOL_GRACE: i64 = 30;
const DEFAULT: &str = "default";

#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) engines: engines::Engines,
    pub(crate) stores: Vec<String>,
    tags: Vec<String>,
    dedicated: bool,
    copy_id: Option<String>,
    group_maxlen: u64,
    coalesce_ms: u64,
}

impl Config {
    pub(crate) fn parse(
        tags: &str,
        dedicated: bool,
        copy_id: Option<String>,
    ) -> anyhow::Result<Self> {
        let tags = if tags.is_empty() {
            Vec::new()
        } else {
            tags.split(',').map(|s| s.trim().to_owned()).collect()
        };
        ensure!(
            valid_tags(&tags, 16),
            "RCHAT_TAGS needs at most 16 distinct k=v pairs, using a-z, 0-9, dot, dash and underscore (1 to 63 characters per key or value)"
        );
        if let Some(id) = &copy_id {
            ensure!(
                valid_id(id),
                "RCHAT_COPY_ID needs 1 to 253 letters, digits, dots, dashes or underscores"
            );
        }
        Ok(Self {
            engines: Default::default(),
            stores: Vec::new(),
            tags,
            dedicated,
            copy_id,
            group_maxlen: 20_000,
            coalesce_ms: 5,
        })
    }

    pub(crate) fn with_streams(mut self, maxlen: u64, coalesce_ms: u64) -> Self {
        self.group_maxlen = maxlen;
        self.coalesce_ms = coalesce_ms;
        self
    }

    pub(crate) fn tags(&self) -> Vec<String> {
        self.tags.clone()
    }
    pub(crate) fn dedicated(&self) -> bool {
        self.dedicated
    }
    pub(crate) fn id(&self) -> Option<String> {
        self.copy_id.clone()
    }
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "." | "..")
        && (1..=253).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_tags(tags: &[String], max: usize) -> bool {
    let part = |s: &str| {
        (1..=63).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    };
    let mut seen = std::collections::HashSet::new();
    tags.len() <= max
        && tags.iter().all(|tag| {
            let Some((key, value)) = tag.split_once('=') else {
                return false;
            };
            part(key) && part(value) && seen.insert(key)
        })
}

/// A copy's candidates for one role, after tags and preferences. The job's
/// persistent row claim, or Redis consumer group, remains the concurrency guard.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub(crate) struct PlacementWorkers {
    /// Service that takes this group's work.
    role: String,
    /// Copy ids with the highest preference score, in stable order.
    eligible: Vec<String>,
    /// True when no running copy with this role matches the required tags.
    fallback: bool,
}

impl PlacementWorkers {
    fn choose(&self, group: &str, unit: &str) -> Option<&str> {
        self.eligible
            .iter()
            .max_by_key(|id| {
                let mut hash = Sha256::new();
                for value in [group, unit, id.as_str()] {
                    hash.update(value.as_bytes());
                    hash.update([0]);
                }
                hash.finalize()
            })
            .map(String::as_str)
    }
}

#[derive(Default)]
struct View {
    config: Option<Config>,
    me: u32,
    bus: bool,
    copies: BTreeMap<u32, PlacementCopy>,
    origins: HashMap<u32, Origin>,
    catalog: Catalog,
    /// A stale publisher can still use the previous stream for 60 seconds.
    previous: HashMap<(String, String), i64>,
    /// Keep deleted groups' queues reachable for pending deliveries and
    /// retries while publishers learn the new assignment.
    retiring: BTreeMap<String, i64>,
    pools: BTreeMap<String, Pool>,
    pool_limit: Option<i64>,
    warned: Option<(i64, i64)>,
}

/// Times used to decide when a group can resume its own stream.
#[derive(Clone, Default, Debug, Serialize, Deserialize, ToSchema)]
struct PlacementStreamView {
    /// Start of uninterrupted support for group streams, in Unix seconds.
    gate_good_since: Option<i64>,
    /// Most recent matching live gateway, in Unix seconds.
    pool_last_live: Option<i64>,
    /// Start of matching gateway availability, in Unix seconds.
    pool_live_since: Option<i64>,
}

#[derive(Default)]
struct Pool {
    workers: Vec<PlacementWorkers>,
    view: PlacementStreamView,
    jobs_missing: Option<i64>,
    embeds_missing: Option<i64>,
    own: bool,
}

impl View {
    fn candidates(&self, group: Option<&PlacementGroup>, role: &str) -> PlacementWorkers {
        let running: Vec<_> = self
            .copies
            .values()
            .filter(|c| !c.draining && !c.older && c.roles.iter().any(|r| r == role))
            .collect();
        let mut pool: Vec<_> = running
            .iter()
            .copied()
            .filter(|c| {
                !self.bus
                    || match group {
                        Some(g) if !g.require.is_empty() => {
                            g.require.iter().all(|t| c.tags.contains(t))
                        }
                        _ => !c.dedicated,
                    }
            })
            .collect();
        let fallback = pool.is_empty();
        if fallback {
            pool.extend(running.iter().copied().filter(|c| !c.dedicated));
            if pool.is_empty() {
                pool = running;
            }
        }
        let score = |c: &PlacementCopy| {
            group.map_or(0, |g| {
                g.prefer.iter().filter(|t| c.tags.contains(t)).count()
            })
        };
        let top = pool.iter().map(|c| score(c)).max().unwrap_or(0);
        let mut eligible: Vec<_> = pool
            .into_iter()
            .filter(|c| score(c) == top)
            .map(|c| c.id.clone())
            .collect();
        eligible.sort();
        PlacementWorkers {
            role: role.into(),
            eligible,
            fallback,
        }
    }

    fn recalculate(&mut self, now: i64) {
        self.previous.retain(|_, until| *until > now);
        self.retiring
            .retain(|key, until| *until > now && !self.catalog.groups.contains_key(key));
        let gate = self.bus
            && self.origins.iter().all(|(id, origin)| {
                origin.level > 0 || self.copies.get(id).is_some_and(|c| c.placement > 0)
            });
        let mut previous = std::mem::take(&mut self.pools);
        for key in std::iter::once(DEFAULT).chain(self.catalog.groups.keys().map(String::as_str)) {
            let group = self.catalog.groups.get(key);
            let mut pool = previous.remove(key).unwrap_or_else(|| {
                let view = self
                    .copies
                    .values()
                    .filter(|c| c.views.contains_key(key))
                    .min_by_key(|c| (c.started_at, c.origin))
                    .and_then(|c| c.views.get(key))
                    .cloned()
                    .unwrap_or_default();
                Pool {
                    view,
                    ..Default::default()
                }
            });
            let mut workers = Vec::new();
            for role in ["gateway", "jobs", "embeds"] {
                let mut choices = self.candidates(group, role);
                if role == "gateway" {
                    let seed = self
                        .copies
                        .values()
                        .filter(|c| choices.eligible.binary_search(&c.id).is_ok())
                        .map(|c| c.started_at)
                        .min();
                    pool.own = group.is_some_and(|g| g.own())
                        && pool.view.advance(now, gate, !choices.fallback, seed);
                } else {
                    let missing = if role == "jobs" {
                        &mut pool.jobs_missing
                    } else {
                        &mut pool.embeds_missing
                    };
                    if choices.fallback && self.bus && key != DEFAULT {
                        if now - *missing.get_or_insert(now) < POOL_GRACE {
                            choices.eligible.clear();
                        }
                    } else {
                        *missing = None;
                    }
                }
                workers.push(choices);
            }
            pool.workers = workers;
            self.pools.insert(key.to_owned(), pool);
        }
    }

    fn group(&self, server: Option<&str>) -> &str {
        server
            .and_then(|s| self.catalog.servers.get(s))
            .map_or(DEFAULT, String::as_str)
    }

    fn works(&self, key: &str, role: &str, unit: Option<&str>) -> bool {
        let Some(local) = self.copies.get(&self.me) else {
            return self.config.is_none();
        };
        let Some(workers) = self
            .pools
            .get(key)
            .and_then(|p| p.workers.iter().find(|w| w.role == role))
        else {
            return false;
        };
        match unit {
            Some(unit) => workers.choose(key, unit) == Some(local.id.as_str()),
            None => workers.eligible.contains(&local.id),
        }
    }
}

impl PlacementStreamView {
    fn advance(&mut self, now: i64, supported: bool, live: bool, seed: Option<i64>) -> bool {
        if supported {
            self.gate_good_since.get_or_insert(now);
        } else {
            self.gate_good_since = None;
        }
        if live {
            if self.pool_last_live.is_some() && self.pool_live_since.is_none() {
                self.pool_live_since = Some(now);
            }
            self.pool_last_live = Some(now);
            self.pool_live_since
                .get_or_insert(seed.unwrap_or(now).min(now));
        } else if self
            .pool_last_live
            .is_none_or(|last| now - last >= POOL_GRACE)
        {
            self.pool_live_since = None;
        }
        self.gate_good_since.is_some_and(|t| now - t >= 60)
            && self.pool_live_since.is_some_and(|t| now - t >= 300)
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    view: RwLock<View>,
    changed: Notify,
    pub(crate) streams: streams::Streams,
    pub(crate) voice: crate::sfu::signal::placement::Routes,
}

impl Runtime {
    pub(crate) fn job(&self, server: Option<&str>, unit: &str) -> bool {
        let v = self.view.read().unwrap();
        v.works(v.group(server), "jobs", Some(unit))
    }

    pub(crate) fn embeds(&self, server: Option<&str>) -> (String, bool) {
        let v = self.view.read().unwrap();
        let key = v.group(server);
        (queue("embeds", key), v.works(key, "embeds", None))
    }

    pub(crate) fn embed_queues(&self) -> Vec<String> {
        let v = self.view.read().unwrap();
        if v.config.is_none() {
            return vec!["embeds".into()];
        }
        v.pools
            .keys()
            .filter(|k| v.works(k, "embeds", None))
            .map(|k| queue("embeds", k))
            .chain(
                v.retiring
                    .keys()
                    .filter(|_| v.works(DEFAULT, "embeds", None))
                    .map(|key| queue("embeds", key)),
            )
            .collect()
    }

    pub(crate) fn changed(&self) {
        self.changed.notify_one();
    }

    pub(crate) fn notice(&self, change: &crate::hub::PlacementChange, now: i64) {
        let mut v = self.view.write().unwrap();
        if change.revision <= v.catalog.revision {
            return;
        }
        if now.saturating_sub(change.at) < 60 {
            for (key, pos) in &change.pos {
                self.streams.follow_from(key, pos);
                if let Some(server) = &change.server {
                    v.previous
                        .insert((server.clone(), key.clone()), change.at.saturating_add(60));
                }
            }
        }
        self.changed();
    }

    pub(crate) fn affected_servers(&self, key: &str) -> Vec<String> {
        let v = self.view.read().unwrap();
        v.catalog
            .servers
            .iter()
            .filter(|(_, group)| *group == key)
            .map(|(server, _)| server.clone())
            .chain(
                v.previous
                    .keys()
                    .filter(|(_, group)| group == key)
                    .map(|(server, _)| server.clone()),
            )
            .collect()
    }

    pub(crate) fn observe(&self, event: &WsEvent) {
        match event {
            WsEvent::ServerRenamed { old_name, server } => {
                let mut view = self.view.write().unwrap();
                if let Some(group) = view.catalog.servers.remove(old_name) {
                    view.catalog.servers.insert(server.name.clone(), group);
                }
                self.changed();
            }
            WsEvent::ServerDeleted { name } => {
                self.view.write().unwrap().catalog.servers.remove(name);
                self.changed();
            }
            _ => {}
        }
    }
}

fn queue(base: &str, key: &str) -> String {
    if key == DEFAULT {
        base.to_owned()
    } else {
        format!("{base}:{key}")
    }
}

/// Load and advertise before the first bus op. Standalone servers do this at
/// initialize instead and never activate an independent realtime stream.
pub(crate) async fn prepare(
    hub: &Hub,
    db: &Db,
    config: &Config,
    roles: Roles,
    bus: Option<(&redis::aio::ConnectionManager, &str)>,
) -> anyhow::Result<()> {
    let now = crate::db::now();
    let mut view = View {
        config: Some(config.clone()),
        me: hub.instance(),
        bus: bus.is_some(),
        catalog: Catalog::load(db, &config.engines, &config.stores).await?,
        ..View::default()
    };
    let mut local = PlacementCopy::local(config, hub, db, roles, now);
    if let Some((conn, prefix)) = bus {
        hub.placement().streams.prime(&view, conn, prefix).await?;
        copies::seed(&mut view, conn, prefix, &mut local, now).await?;
    }
    view.copies.insert(view.me, local);
    view.recalculate(now);
    *hub.placement().view.write().unwrap() = view;
    Ok(())
}

pub(crate) async fn initialize(
    state: &AppState,
    config: &Config,
    roles: Roles,
) -> anyhow::Result<()> {
    let runtime = state.hub.placement();
    if runtime.view.read().unwrap().config.is_none() {
        let bus = state
            .bus
            .as_ref()
            .map(crate::bus::Bus::placement_connection);
        prepare(&state.hub, &state.db, config, roles, bus).await?;
    }
    if let Err(e) = copies::budget(state).await {
        tracing::warn!("could not check database pool totals: {e}");
    }
    Ok(())
}

pub(crate) async fn run(state: AppState) {
    let runtime = state.hub.placement();
    let mut drain = state.hub.drain_deadline();
    let mut refresh = tokio::time::interval(Duration::from_secs(5));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut beat = 0;
    loop {
        tokio::select! {
            Ok(()) = drain.changed() => {
                if let Err(e) = copies::refresh(&state, true).await {
                    tracing::warn!("could not announce draining copy: {e}");
                }
                return;
            }
            () = runtime.changed.notified() => {
                if let Err(e) = groups::reload(&state, true).await {
                    tracing::warn!("could not reload placement groups: {e}");
                }
                continue;
            }
            _ = refresh.tick() => {}
        }
        if let Err(e) = groups::reload(&state, false).await {
            tracing::warn!("could not refresh placement revision: {e}");
        }
        if let Err(e) = copies::refresh(&state, beat % 6 == 0).await {
            tracing::warn!("could not refresh copy details: {e}");
        }
        beat = (beat + 1) % 12;
        if beat == 0
            && let Err(e) = copies::budget(&state).await
        {
            tracing::warn!("could not check database pool totals: {e}");
        }
    }
}
