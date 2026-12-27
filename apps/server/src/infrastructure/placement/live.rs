//! Placement in the site's configuration file. The enclosing access-file
//! transaction holds the site-admin lock, just like placement admin mutations.
//! No worker sees proposed changes until that transaction commits.

mod reconcile;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use anyhow::{Context, ensure};
use serde::Deserialize;
use sqlx::AnyConnection;
use toml::Value as Toml;

use super::groups::{self, PlacementGroup, PlacementRealtime};
use super::{GROUPS_MAX, OWN_STREAMS_MAX};
use crate::api::ApiError;
use crate::state::AppState;

pub(crate) use reconcile::apply_file;

/// Configuration ownership is independent of runtime availability. An
/// administrator may request an own stream on a standalone server.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct File {
    #[serde(skip)]
    pub(crate) stores: Vec<String>,
    #[serde(skip)]
    pub(crate) engines: super::engines::Engines,
    groups: BTreeMap<String, Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    name: String,
    #[serde(default)]
    realtime: PlacementRealtime,
    #[serde(default)]
    require: BTreeMap<String, String>,
    #[serde(default)]
    prefer: BTreeMap<String, String>,
    store: Option<String>,
    apps_db: Option<String>,
    #[serde(default)]
    note: String,
    // Omitted leaves membership to the site. An explicitly empty list both
    // empties a group and prevents adding a server from the admin page.
    servers: Option<Vec<String>>,
}

impl Rule {
    fn placement(&self, key: &str) -> PlacementGroup {
        let tags = |pairs: &BTreeMap<String, String>| {
            pairs.iter().map(|(k, v)| format!("{k}={v}")).collect()
        };
        PlacementGroup {
            key: key.to_owned(),
            name: self.name.clone(),
            realtime: self.realtime,
            require: tags(&self.require),
            prefer: tags(&self.prefer),
            store: self.store.clone(),
            apps_db: self.apps_db.clone(),
            note: self.note.clone(),
            stream_start: "0-0".into(),
        }
    }
}

fn limits(total: usize, own: usize) -> anyhow::Result<()> {
    ensure!(
        total <= GROUPS_MAX,
        "This site can have at most {GROUPS_MAX} groups."
    );
    ensure!(
        own <= OWN_STREAMS_MAX,
        "This site can have at most {OWN_STREAMS_MAX} groups with their own realtime."
    );
    Ok(())
}

impl File {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        limits(
            self.groups.len(),
            self.groups
                .values()
                .filter(|g| g.realtime == PlacementRealtime::Own)
                .count(),
        )?;
        for (key, rule) in &self.groups {
            // Reuse the API's exact key, name, tag and destination checks.
            rule.placement(key)
                .validate()
                .and_then(|()| self.engines.validate(rule.apps_db.as_deref()))
                .and_then(|()| {
                    super::buckets::ensure_available(&self.stores, rule.store.as_deref())
                })
                .map_err(|e| anyhow::anyhow!("[placement.groups] {}", e.error()))?;
            if let Some(list) = &rule.servers {
                ensure!(
                    list.iter()
                        .all(|s| !s.trim().is_empty() && !s.chars().any(char::is_control)),
                    "[placement.groups.{key}] servers must contain server keys"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn server_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.groups
            .values()
            .filter_map(|rule| rule.servers.as_ref())
            .flatten()
            .cloned()
    }

    /// Share the access file's batched server lookup, skipped-key warnings and
    /// duplicate handling. Never fall back to a display-name match.
    pub(crate) fn check_servers(&mut self, check: &mut impl FnMut(&str, &str, &mut Vec<String>)) {
        for (key, rule) in &mut self.groups {
            if let Some(names) = &mut rule.servers {
                check(&format!("placement.groups.{key}"), "servers", names);
            }
        }
    }
}

/// Called inside the administration write transaction, after checking the
/// operator's session under the same lock used when applying a file.
pub(super) async fn check_group(conn: &mut AnyConnection, key: &str) -> Result<(), ApiError> {
    if sqlx::query("SELECT group_key FROM placement_file_groups WHERE group_key=$1")
        .bind(key)
        .fetch_optional(conn)
        .await?
        .is_some()
    {
        return Err(ApiError::invalid("Set in the config file", "group"));
    }
    Ok(())
}

pub(super) async fn check_move(
    conn: &mut AnyConnection,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(), ApiError> {
    if sqlx::query("SELECT group_key FROM placement_file_groups WHERE servers_locked=1 AND (group_key=$1 OR group_key=$2)")
        .bind(from).bind(to).fetch_optional(conn).await?.is_some() {
        return Err(ApiError::invalid("Set in the config file","group"));
    }
    Ok(())
}

/// Reload from the primary only after a web or SIGHUP apply commits. Send a
/// single invalidation for the entire file. The revision poll also covers
/// offline CLI changes, startup and missed notifications.
pub(crate) async fn refresh(state: &AppState) -> anyhow::Result<()> {
    let current = || state.hub.placement().view.read().unwrap().catalog.revision;
    let before = current();
    groups::reload(state, false).await?;
    let revision = current();
    if revision > before && state.hub.is_replicated() {
        state.hub.placement_changed(crate::hub::PlacementChange {
            revision,
            at: state.clock.unix(),
            server: None,
            group: None,
            realtime: None,
            pos: BTreeMap::new(),
        });
    }
    Ok(())
}

fn tag_table(tags: &[String]) -> anyhow::Result<Toml> {
    let mut out = toml::Table::new();
    for tag in tags {
        let (key, value) = tag
            .split_once('=')
            .context("Invalid stored placement tag")?;
        out.insert(key.to_owned(), Toml::String(value.to_owned()));
    }
    Ok(Toml::Table(out))
}

/// Export every group's effective settings. Keep editable site values as
/// commented examples so applying an export never silently takes ownership.
pub(crate) async fn export_file(
    conn: &mut AnyConnection,
    out: &mut String,
    servers: &mut BTreeSet<String>,
) -> anyhow::Result<()> {
    let groups = groups::read_groups(conn).await?;
    if groups.is_empty() {
        return Ok(());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.group_key,p.server FROM placement_servers p JOIN servers s ON s.name=p.server
         WHERE COALESCE(s.password_hash,'') <> '!purging' ORDER BY p.group_key,p.server",
    )
    .fetch_all(conn)
    .await?;
    let mut placed = BTreeMap::<String, Vec<String>>::new();
    for (group, server) in rows {
        servers.insert(server.clone());
        placed.entry(group).or_default().push(server);
    }
    for entry in groups {
        let g = entry.group;
        g.validate()
            .map_err(|e| anyhow::anyhow!("Cannot export placement: {}", e.error()))?;
        let mut body = format!("[placement.groups.{}]\n", g.key);
        writeln!(body, "name = {}", Toml::String(g.name.clone()))?;
        writeln!(body, "realtime = {}", Toml::try_from(g.realtime)?)?;
        for (field, tags) in [("require", &g.require), ("prefer", &g.prefer)] {
            if !tags.is_empty() {
                writeln!(body, "{field} = {}", tag_table(tags)?)?;
            }
        }
        for (field, value) in [("store", g.store), ("apps_db", g.apps_db)] {
            if let Some(value) = value {
                writeln!(body, "{field} = {}", Toml::String(value))?;
            }
        }
        if !g.note.is_empty() {
            writeln!(body, "note = {}", Toml::String(g.note))?;
        }
        let members = placed.remove(&g.key).unwrap_or_default();
        if entry.servers_locked || !members.is_empty() {
            let prefix = if entry.locked && !entry.servers_locked {
                "# Managed on the site: "
            } else {
                ""
            };
            writeln!(body, "{prefix}servers = {}", Toml::try_from(members)?)?;
        }
        if entry.locked {
            writeln!(out, "\n{}", body.trim_end())?;
        } else {
            writeln!(out, "\n# Managed on the site")?;
            for line in body.lines() {
                writeln!(out, "# {line}")?;
            }
        }
    }
    Ok(())
}
