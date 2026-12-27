//! Mutations lock one version row. This serializes counts, moves and deletion
//! even with several API processes. Foreign keys carry server renames and purges.
use std::collections::{BTreeMap, HashMap};

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Any, AnyConnection, Row, Transaction};
use utoipa::ToSchema;

use super::{DEFAULT, GROUPS_MAX, OWN_STREAMS_MAX, PlacementWorkers, engines, valid_tags};
use crate::api::access::{self, Proof, not_found};
use crate::api::admin::SiteAdmin;
use crate::api::error::Cap;
use crate::api::{ApiError, allowed, instance_audit};
use crate::db::{self, Db};
use crate::state::AppState;

/// Publish server message events to the main stream or a separate group stream.
#[derive(Clone, Copy, Default, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlacementRealtime {
    #[default]
    Shared,
    Own,
}

/// Placement rules for a named group of servers.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlacementGroup {
    /// Stable path component, visible to members when using a separate stream.
    pub(super) key: String,
    /// Display name for site administrators.
    pub(super) name: String,
    /// Requested stream mode. A standalone copy always delivers on the main stream.
    #[serde(default)]
    pub(super) realtime: PlacementRealtime,
    /// All required key=value pairs, up to eight.
    #[serde(default)]
    pub(super) require: Vec<String>,
    /// Preferred key=value pairs. A larger number of matches wins.
    #[serde(default)]
    pub(super) prefer: Vec<String>,
    /// Named file store. Null uses the site's current file store.
    pub(super) store: Option<String>,
    /// SQL engine label for new apps. Null allows any configured engine.
    pub(super) apps_db: Option<String>,
    /// Internal operator note.
    #[serde(default)]
    pub(super) note: String,
    #[serde(skip)]
    #[schema(ignore)]
    pub(super) stream_start: String,
}

/// One group with current worker assignments and server count.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub(crate) struct PlacementEntry {
    #[serde(flatten)]
    pub(super) group: PlacementGroup,
    /// Number of assigned servers.
    pub(super) servers: i64,
    /// Current publishing mode on this copy.
    pub(super) effective_realtime: PlacementRealtime,
    /// Eligible workers for each supported role.
    pub(super) workers: Vec<PlacementWorkers>,
    /// True when the configuration file owns this group's settings and deletion.
    #[serde(skip_serializing_if = "unlocked")]
    #[schema(required = false)]
    pub(super) locked: bool,
    /// True when the file also lists the exact servers assigned to this group.
    #[serde(skip_serializing_if = "unlocked")]
    #[schema(required = false)]
    pub(super) servers_locked: bool,
}

fn unlocked(value: &bool) -> bool {
    !value
}

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) revision: i64,
    pub(super) groups: BTreeMap<String, PlacementGroup>,
    pub(super) servers: HashMap<String, String>,
}

async fn revision(conn: &mut AnyConnection) -> sqlx::Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT revision FROM placement_revision WHERE singleton=1")
            .fetch_optional(conn)
            .await?
            .unwrap_or(0),
    )
}

impl Catalog {
    pub(super) async fn load(
        db: &Db,
        engines: &engines::Engines,
        stores: &[String],
    ) -> anyhow::Result<Self> {
        let mut tx = db.begin().await?;
        let mut catalog = Self {
            revision: revision(&mut tx).await?,
            ..Default::default()
        };
        for row in read_groups(&mut tx).await? {
            row.group
                .validate()
                .and_then(|()| engines.validate(row.group.apps_db.as_deref()))
                .and_then(|()| super::buckets::ensure_available(stores, row.group.store.as_deref()))
                .map_err(|e| anyhow::anyhow!("Placement group {}: {}", row.group.key, e.error()))?;
            catalog.groups.insert(row.group.key.clone(), row.group);
        }
        catalog.servers = sqlx::query_as::<_, (String, String)>(
            "SELECT server, group_key FROM placement_servers",
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        tx.commit().await?;
        Ok(catalog)
    }
}

/// Always read the primary, including after a main-stream gap. A delayed
/// notification cannot replay stale assignments over newer ones.
pub(super) async fn reload(state: &AppState, force: bool) -> anyhow::Result<()> {
    let runtime = state.hub.placement();
    if !force {
        let revision = revision(&mut *state.db.acquire().await?).await?;
        if runtime.view.read().unwrap().catalog.revision == revision {
            return Ok(());
        }
    }
    let stores: Vec<_> = state.named_stores.keys().cloned().collect();
    let catalog = Catalog::load(&state.db, &runtime.app_engines(), &stores).await?;
    let mut v = runtime.view.write().unwrap();
    if catalog.revision >= v.catalog.revision {
        let now = state.clock.unix();
        for key in std::mem::take(&mut v.catalog.groups).into_keys() {
            if !catalog.groups.contains_key(&key) {
                v.retiring.insert(key, now + 300);
            }
        }
        let old = std::mem::take(&mut v.catalog.servers);
        for (server, key) in old {
            if catalog.servers.get(&server) != Some(&key) {
                v.previous.insert((server, key), now + 60);
            }
        }
        v.catalog = catalog;
        v.recalculate(now);
    }
    Ok(())
}

impl PlacementGroup {
    pub(super) fn own(&self) -> bool {
        self.realtime == PlacementRealtime::Own
    }

    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if self.key == DEFAULT
            || !(1..=32).contains(&self.key.len())
            || !self
                .key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(ApiError::invalid(
                "Group keys use a to z, 0 to 9 and dashes. Choose 1 to 32 characters other than default.",
                "key",
            ));
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(ApiError::invalid(
                "Use a group name of 1 to 64 characters.",
                "name",
            ));
        }
        for (field, tags) in [("require", &self.require), ("prefer", &self.prefer)] {
            if !valid_tags(tags, 8) {
                return Err(ApiError::invalid(
                    "Use up to eight distinct key=value tags with 1 to 63 lowercase letters, digits, dots, dashes or underscores per part.",
                    field,
                ));
            }
        }
        // Do not accept a policy that would silently write to a different destination.
        if self
            .store
            .as_deref()
            .is_some_and(|name| !super::buckets::valid(name))
        {
            return Err(ApiError::invalid(
                "Choose a valid named file store.",
                "store",
            ));
        }
        engines::validate_label(self.apps_db.as_deref())
    }
}

pub(super) async fn read_groups(conn: &mut AnyConnection) -> sqlx::Result<Vec<PlacementEntry>> {
    let rows = sqlx::query("SELECT g.key,g.name,g.realtime,g.required_tags,g.preferred_tags,g.store,g.apps_db,g.note,g.stream_start,
            (SELECT COUNT(*) FROM placement_servers s WHERE s.group_key=g.key),f.group_key,f.servers_locked
            FROM placement_groups g LEFT JOIN placement_file_groups f ON f.group_key=g.key ORDER BY g.key")
        .fetch_all(conn).await?;
    rows.iter()
        .map(|r| {
            let tags = |idx: usize| -> sqlx::Result<Vec<String>> {
                let text: String = r.try_get(idx)?;
                if text.is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(text.split(',').map(str::to_owned).collect())
                }
            };
            Ok(PlacementEntry {
                group: PlacementGroup {
                    key: r.try_get(0)?,
                    name: r.try_get(1)?,
                    realtime: if r.try_get::<String, _>(2)? == "own" {
                        PlacementRealtime::Own
                    } else {
                        PlacementRealtime::Shared
                    },
                    require: tags(3)?,
                    prefer: tags(4)?,
                    store: r.try_get(5)?,
                    apps_db: r.try_get(6)?,
                    note: r.try_get(7)?,
                    stream_start: r.try_get(8)?,
                },
                servers: r.try_get(9)?,
                locked: r.try_get::<Option<String>, _>(10)?.is_some(),
                servers_locked: r.try_get::<Option<i64>, _>(11)? == Some(1),
                effective_realtime: PlacementRealtime::Shared,
                workers: Vec::new(),
            })
        })
        .collect()
}

pub(super) fn describe(state: &AppState, entry: &mut PlacementEntry) {
    let v = state.hub.placement().view.read().unwrap();
    if let Some(pool) = v.pools.get(&entry.group.key) {
        entry.workers = pool.workers.clone();
        if pool.own && entry.group.own() {
            entry.effective_realtime = PlacementRealtime::Own;
        }
    } else {
        // The newly committed group may precede this copy's own announcement.
        entry.workers = ["gateway", "jobs", "embeds"]
            .into_iter()
            .map(|role| v.candidates(Some(&entry.group), role))
            .collect();
    }
}

pub(super) async fn begin(
    db: &Db,
    session: &crate::api::reauth::Session,
) -> Result<Transaction<'static, Any>, ApiError> {
    let mut tx = db::begin_write(db).await?;
    crate::api::two_factor::requirements::hold_site_admins(&mut tx).await?;
    crate::api::admin_users::protections::check_admin(&mut tx, session).await?;
    sqlx::query("INSERT INTO placement_revision(singleton,revision) VALUES(1,1) ON CONFLICT(singleton) DO UPDATE SET revision=placement_revision.revision+1")
        .execute(&mut *tx).await?;
    Ok(tx)
}

pub(super) async fn save(
    state: &AppState,
    tx: &mut AnyConnection,
    mut group: PlacementGroup,
    existing: &[PlacementEntry],
    create: bool,
) -> Result<PlacementEntry, ApiError> {
    group.validate()?;
    let (stores, app_labels) = state.hub.placement().shared_destinations();
    super::buckets::ensure_available(&stores, group.store.as_deref())?;
    if group
        .apps_db
        .as_ref()
        .is_some_and(|label| !app_labels.contains(label))
    {
        return Err(ApiError::invalid(
            "Choose an app engine label configured on every copy.",
            "apps_db",
        ));
    }
    let prior = existing.iter().find(|e| e.group.key == group.key);
    if create && prior.is_some() {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "That group key is taken.",
        ));
    }
    if !create && prior.is_none() {
        return Err(not_found());
    }
    if create && existing.len() >= GROUPS_MAX {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!("This site can have at most {GROUPS_MAX} groups."),
            Cap::PlacementGroups,
        ));
    }
    if group.own() && !prior.is_some_and(|e| e.group.own()) {
        if existing.iter().filter(|e| e.group.own()).count() >= OWN_STREAMS_MAX {
            return Err(ApiError::limit(
                StatusCode::BAD_REQUEST,
                format!(
                    "This site can have at most {OWN_STREAMS_MAX} groups with their own realtime."
                ),
                Cap::PlacementOwnStreams,
            ));
        }
        group.stream_start = super::streams::position(state, &group.key).await?;
    } else {
        group.stream_start =
            prior.map_or_else(|| "0-0".to_owned(), |e| e.group.stream_start.clone());
    }
    sqlx::query("INSERT INTO placement_groups(key,name,realtime,required_tags,preferred_tags,store,apps_db,note,stream_start) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(key) DO UPDATE SET name=excluded.name,realtime=excluded.realtime,required_tags=excluded.required_tags,preferred_tags=excluded.preferred_tags,store=excluded.store,apps_db=excluded.apps_db,note=excluded.note,stream_start=excluded.stream_start")
        .bind(&group.key).bind(&group.name).bind(if group.own() { "own" } else { "shared" })
        .bind(group.require.join(",")).bind(group.prefer.join(",")).bind(&group.store).bind(&group.apps_db)
        .bind(&group.note).bind(&group.stream_start).execute(tx).await?;
    Ok(PlacementEntry {
        group,
        servers: prior.map_or(0, |p| p.servers),
        locked: false,
        servers_locked: false,
        workers: Vec::new(),
        effective_realtime: PlacementRealtime::Shared,
    })
}

pub(super) enum Mutation<'a> {
    Create(&'a PlacementGroup),
    Update(&'a PlacementGroup, &'a PlacementGroup),
    Delete {
        key: &'a str,
        own: bool,
    },
    Move {
        server: &'a str,
        from: Option<String>,
        to: Option<String>,
    },
}

pub(super) async fn commit(
    state: &AppState,
    mut tx: Transaction<'static, Any>,
    admin: &SiteAdmin,
    mutation: Mutation<'_>,
) -> Result<(), ApiError> {
    let mut pos = BTreeMap::new();
    let (action, target, detail, server, group, realtime) = match mutation {
        Mutation::Create(g) | Mutation::Update(_, g) => {
            let (action, was_own) = match mutation {
                Mutation::Update(old, _) => ("placement.update", old.own()),
                _ => ("placement.create", false),
            };
            if !was_own && g.own() {
                pos.insert(g.key.clone(), g.stream_start.clone());
            } else if was_own && !g.own() {
                pos.insert(
                    g.key.clone(),
                    super::streams::position(state, &g.key).await?,
                );
            }
            let mode = if g.own() { "own" } else { "shared" };
            (
                action,
                g.key.as_str(),
                json!({"realtime":mode}),
                None,
                Some(g.key.clone()),
                Some(mode.to_owned()),
            )
        }
        Mutation::Delete { key, own } => {
            if own {
                pos.insert(key.to_owned(), super::streams::position(state, key).await?);
            }
            (
                "placement.delete",
                key,
                json!({}),
                None,
                Some(key.to_owned()),
                Some("shared".to_owned()),
            )
        }
        Mutation::Move { server, from, to } => {
            if state.bus.is_some() {
                let keys: Vec<String> = sqlx::query_scalar(
                    "SELECT key FROM placement_groups WHERE realtime='own' AND (key=$1 OR key=$2)",
                )
                .bind(from.as_deref())
                .bind(to.as_deref())
                .fetch_all(&mut *tx)
                .await?;
                for key in keys {
                    let id = super::streams::position(state, &key).await?;
                    pos.insert(key, id);
                }
            }
            (
                "placement.move",
                server,
                json!({"from":from,"group":to}),
                Some(server.to_owned()),
                to,
                None,
            )
        }
    };
    let at = state.clock.unix();
    instance_audit::record_in(
        &mut tx,
        &admin.user().username,
        action,
        Some(target),
        detail,
        at,
    )
    .await?;
    let revision = revision(&mut tx).await?;
    tx.commit().await?;
    if state.hub.is_replicated() {
        state.hub.placement_changed(crate::hub::PlacementChange {
            revision,
            at,
            server,
            group,
            realtime,
            pos,
        });
    } else {
        reload(state, true).await.map_err(ApiError::internal)?;
    }
    Ok(())
}

pub(super) async fn move_server(
    state: &AppState,
    operator: &super::admin::Operator,
    name: &str,
    group: Option<String>,
) -> Result<(), ApiError> {
    let admin = &operator.admin;
    let access =
        allowed(access::resolve_server(&state.db, name, Some(admin.user()), &Proof::none()).await)?
            .ok_or_else(not_found)?;
    let name = allowed(access.entered())?.ok_or_else(not_found)?.name();
    let mut tx = begin(&state.db, &operator.session).await?;
    let lock = if db::is_sqlite(&state.db) {
        "SELECT name FROM servers WHERE name=$1 AND COALESCE(password_hash, '') <> '!purging'"
    } else {
        "SELECT name FROM servers WHERE name=$1 AND COALESCE(password_hash, '') <> '!purging' FOR UPDATE"
    };
    sqlx::query(sqlx::AssertSqlSafe(lock))
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    let previous: Option<String> =
        sqlx::query_scalar("SELECT group_key FROM placement_servers WHERE server=$1")
            .bind(name)
            .fetch_optional(&mut *tx)
            .await?;
    super::live::check_move(&mut tx, previous.as_deref(), group.as_deref()).await?;
    if let Some(key) = &group {
        let exists = sqlx::query("SELECT key FROM placement_groups WHERE key=$1")
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(not_found());
        }
        sqlx::query("INSERT INTO placement_servers(server,group_key) VALUES($1,$2) ON CONFLICT(server) DO UPDATE SET group_key=excluded.group_key")
            .bind(name).bind(key).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM placement_servers WHERE server=$1")
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    commit(
        state,
        tx,
        admin,
        Mutation::Move {
            server: name,
            from: previous,
            to: group,
        },
    )
    .await
}
