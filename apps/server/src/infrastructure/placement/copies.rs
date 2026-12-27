//! Copy details travel beside the existing hub announcement. Presence comes
//! from main-stream activity, so an old process without details is still seen.
use super::{Config, LIVE_SECS, PlacementStreamView, Runtime, View, valid_id};
use crate::config::Roles;
use crate::db::{self, Db};
use crate::hub::{Hub, Op};
use crate::state::AppState;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

const DETAILS_TTL: i64 = 180;

/// Last known non-secret details of a running server process.
#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
pub(crate) struct PlacementCopy {
    /// Deployment id, or the bus origin in hex for an unknown copy.
    pub(super) id: String,
    /// Identifier attached to operations from this process.
    pub(super) origin: u32,
    /// Services enabled on this process.
    pub(super) roles: Vec<String>,
    /// Placement tags, each in key=value form.
    pub(super) tags: Vec<String>,
    /// Configured file store labels. Credentials and endpoints stay on the copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub(super) stores: Vec<String>,
    /// Operator labels for app data placement. Connection strings stay local.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub(super) app_labels: Vec<String>,
    /// Whether shared work normally bypasses this copy.
    pub(super) dedicated: bool,
    /// Whether this process is handing its sockets off.
    pub(super) draining: bool,
    /// Unix time when the copy started.
    pub(super) started_at: i64,
    /// Open realtime sockets.
    pub(super) sockets: usize,
    /// Maximum connections in the primary database pool.
    pub(super) pool: u32,
    /// Server build version.
    pub(super) version: String,
    /// Supported API version.
    api_version: String,
    /// Server schema version.
    schema_version: i64,
    /// Level of group-stream support, zero on old copies.
    pub(super) placement: u8,
    /// This origin has neither a current announcement nor current details.
    pub(super) older: bool,
    /// Group streams currently followed by this copy.
    pub(super) streams: Vec<String>,
    /// Unix time of the last details write.
    updated_at: i64,
    /// Gateway and version history inherited by a new copy.
    #[serde(default)]
    pub(super) views: BTreeMap<String, PlacementStreamView>,
}

impl PlacementCopy {
    pub(super) fn local(config: &Config, hub: &Hub, db: &Db, roles: Roles, now: i64) -> Self {
        let id = config
            .id()
            .or_else(|| crate::config::process_env("HOSTNAME").filter(|id| valid_id(id)))
            .unwrap_or_else(|| format!("copy-{:08x}", hub.instance()));
        Self {
            id,
            origin: hub.instance(),
            roles: roles.names().into_iter().map(str::to_owned).collect(),
            tags: config.tags(),
            stores: config.stores.clone(),
            app_labels: config.engines.labels(),
            dedicated: config.dedicated(),
            started_at: now,
            updated_at: now,
            sockets: hub.sockets(),
            draining: hub.draining(),
            pool: db.options().get_max_connections(),
            version: env!("CARGO_PKG_VERSION").into(),
            api_version: crate::instance::API_VERSION.into(),
            schema_version: db::SCHEMA_VERSION,
            placement: 1,
            ..Default::default()
        }
    }

    fn unknown(origin: u32, level: u8) -> Self {
        Self {
            origin,
            id: format!("origin-{origin:08x}"),
            older: level == 0,
            placement: level,
            ..Default::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Origin {
    last_seen: i64,
    pub(super) level: u8,
}

impl Runtime {
    /// During a rolling upgrade an unreported destination is unavailable.
    /// The role group includes worker and media copies as well as gateways.
    pub(super) fn shared_destinations(&self) -> (Vec<String>, Vec<String>) {
        let view = self.view.read().unwrap();
        let Some(config) = &view.config else {
            return Default::default();
        };
        // A hub origin may be present before its out-of-band details arrive.
        // Include these pending copies in the same gate as the admin list.
        if view.origins.keys().any(|id| !view.copies.contains_key(id)) {
            return Default::default();
        }
        let mut stores = config.stores.clone();
        let mut apps = config.engines.labels();
        for copy in view.copies.values() {
            if copy.older {
                return Default::default();
            }
            stores.retain(|name| copy.stores.contains(name));
            apps.retain(|label| copy.app_labels.contains(label));
        }
        (stores, apps)
    }

    pub(crate) fn level(&self) -> u8 {
        u8::from(self.view.read().unwrap().config.is_some())
    }

    /// Update the gate immediately on rollback, before the next publisher
    /// consults it. Details are fetched off the hub's dispatch path.
    pub(crate) fn note_origin(&self, id: u32, op: &Op, now: i64) {
        let mut v = self.view.write().unwrap();
        if !v.bus || id == v.me {
            return;
        }
        if matches!(op, Op::Depart) {
            v.origins.remove(&id);
            v.copies.remove(&id);
            v.recalculate(now);
            return;
        }
        let new = !v.origins.contains_key(&id);
        let origin = v.origins.entry(id).or_default();
        origin.last_seen = origin.last_seen.max(now);
        let previous = origin.level;
        if let Op::Copy { placement, .. } = op {
            origin.level = *placement;
        }
        if new || origin.level != previous {
            v.recalculate(now);
        }
    }

    pub(super) fn list(&self, hub: &Hub) -> Vec<PlacementCopy> {
        let view = self.view.read().unwrap();
        let mut all: Vec<_> = view.copies.values().cloned().collect();
        all.extend(
            view.origins
                .iter()
                .filter(|(id, _)| !view.copies.contains_key(id))
                .map(|(&id, origin)| PlacementCopy::unknown(id, origin.level)),
        );
        if let Some(me) = all.iter_mut().find(|c| c.origin == view.me) {
            me.draining = hub.draining();
            me.sockets = hub.sockets();
        }
        all.sort_by(|a, b| (&a.id, a.origin).cmp(&(&b.id, b.origin)));
        all
    }
}

async fn write(
    mut conn: ConnectionManager,
    prefix: &str,
    details: &PlacementCopy,
) -> anyhow::Result<()> {
    let key = format!("{prefix}:copy:{}", details.origin);
    redis::pipe()
        .atomic()
        .cmd("HSET")
        .arg(&key)
        .arg("details")
        .arg(serde_json::to_string(details)?)
        .ignore()
        .cmd("EXPIRE")
        .arg(key)
        .arg(DETAILS_TTL)
        .ignore()
        .query_async::<()>(&mut conn)
        .await?;
    Ok(())
}

async fn read(
    mut conn: ConnectionManager,
    prefix: &str,
    ids: &[u32],
) -> anyhow::Result<Vec<PlacementCopy>> {
    let mut details = Vec::new();
    for batch in ids.chunks(256) {
        let mut pipe = redis::pipe();
        for id in batch {
            pipe.cmd("HGET")
                .arg(format!("{prefix}:copy:{id}"))
                .arg("details");
        }
        let rows: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
        for (id, row) in batch.iter().zip(rows) {
            if let Some(row) = row
                && let Ok(copy) = serde_json::from_str::<PlacementCopy>(&row)
                && copy.origin == *id
                && valid_id(&copy.id)
            {
                details.push(copy);
            }
        }
    }
    Ok(details)
}

pub(super) async fn seed(
    view: &mut View,
    conn: &ConnectionManager,
    prefix: &str,
    local: &mut PlacementCopy,
    now: i64,
) -> anyhow::Result<()> {
    let mut scan = conn.clone();
    let mut cursor = 0u64;
    let mut ids = Vec::new();
    let base = format!("{prefix}:copy:");
    loop {
        let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(format!("{base}*"))
            .arg("COUNT")
            .arg(256)
            .query_async(&mut scan)
            .await?;
        ids.extend(
            keys.iter()
                .filter_map(|s| s.strip_prefix(&base)?.parse::<u32>().ok()),
        );
        cursor = next;
        if cursor == 0 {
            break;
        }
    }
    for copy in read(conn.clone(), prefix, &ids).await? {
        if copy.updated_at < now - LIVE_SECS {
            continue;
        }
        if copy.id == local.id {
            if copy.draining {
                continue;
            }
            anyhow::ensure!(
                view.config
                    .as_ref()
                    .is_some_and(|cfg| cfg.copy_id.is_none()),
                "RCHAT_COPY_ID {} is already in use",
                local.id
            );
            // Several backend roles can run as processes on the same host.
            local.id = format!("copy-{:08x}", local.origin);
        }
        view.origins.insert(
            copy.origin,
            Origin {
                last_seen: copy.updated_at,
                level: 0,
            },
        );
        view.copies.insert(copy.origin, copy);
    }
    write(conn.clone(), prefix, local).await
}

pub(super) async fn refresh(state: &AppState, announce: bool) -> anyhow::Result<()> {
    let runtime = state.hub.placement();
    let now = state.clock.unix();
    let peers = if let Some(bus) = &state.bus {
        let ids: Vec<_> = runtime
            .view
            .read()
            .unwrap()
            .origins
            .keys()
            .copied()
            .collect();
        let (conn, prefix) = bus.placement_connection();
        read(conn.clone(), prefix, &ids).await?
    } else {
        Vec::new()
    };
    let details = {
        let mut v = runtime.view.write().unwrap();
        let me = v.me;
        v.origins.retain(|_, o| o.last_seen >= now - LIVE_SECS);
        let View {
            copies, origins, ..
        } = &mut *v;
        copies.retain(|id, _| *id == me || origins.contains_key(id));
        for c in peers {
            if origins.contains_key(&c.origin) {
                copies.insert(c.origin, c);
            }
        }
        let changed = copies
            .get(&me)
            .is_some_and(|c| c.draining != state.hub.draining());
        if let Some(local) = copies.get_mut(&me) {
            local.draining = state.hub.draining();
            local.sockets = state.hub.sockets();
            local.updated_at = now;
        }
        v.recalculate(now);
        let views = v
            .pools
            .iter()
            .filter(|(k, _)| {
                v.catalog
                    .groups
                    .get(*k)
                    .is_some_and(super::PlacementGroup::own)
            })
            .map(|(key, pool)| (key.clone(), pool.view.clone()))
            .collect();
        let Some(local) = v.copies.get_mut(&me) else {
            return Ok(());
        };
        local.streams = runtime.streams.followed();
        local.views = views;
        (announce || changed).then(|| local.clone())
    };
    if let (Some(bus), Some(details)) = (&state.bus, details) {
        let (conn, prefix) = bus.placement_connection();
        write(conn.clone(), prefix, &details).await?;
    }
    Ok(())
}

pub(super) async fn budget(state: &AppState) -> sqlx::Result<()> {
    let limit = db::connection_budget(&state.db).await?.map(|b| b.allowed);
    let mut v = state.hub.placement().view.write().unwrap();
    let sum: i64 = v.copies.values().map(|c| i64::from(c.pool)).sum();
    let over = limit.filter(|&cap| sum > cap).map(|cap| (sum, cap));
    if over != v.warned
        && let Some((total, cap)) = over
    {
        tracing::warn!(
            "The copies' database pools add up to {total} connections, but Postgres allows {cap}"
        );
    }
    v.warned = over;
    v.pool_limit = limit;
    Ok(())
}
