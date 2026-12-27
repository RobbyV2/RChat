//! One private, non-secret control per compiled plugin. Each row has a key
//! and a text value. A domain may override it. A domain and a plugin-local
//! account key together may override that domain. No names are resolved from
//! user input and no general settings map is available to handlers.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::ensure;
use rchat_server_api::{AccountRef, DomainId, Host, Seal, SettingScope};
use rchat_settings::{Kind, Preset, Scope, Setting};
use serde::Deserialize;

use super::{Entry, MessageHost};

const LIMIT: usize = 8192;
const ROWS: usize = 64;

pub(super) fn control(id: &str) -> Setting {
    Setting {
        env: format!("PLUGIN_{}_SETTINGS", id.to_ascii_uppercase()).leak(),
        key: Some(format!("plugin.{id}.settings").leak()),
        kind: Kind::Text {
            min: 2,
            max: LIMIT,
            lines: false,
        },
        default: Preset::Text("[]"),
        scope: Scope::Live,
        public: false,
        security: true,
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Row {
    key: String,
    value: String,
    domain: Option<i64>,
    account: Option<String>,
}

fn key_ok(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && key.as_bytes()[0].is_ascii_lowercase()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !matches!(key, "on" | "settings" | "secret")
        && !key.starts_with("secret_")
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Options(BTreeMap<&'static str, Vec<Row>>);

impl Options {
    pub(super) fn parse(
        entries: &[Entry],
        values: &HashMap<String, String>,
    ) -> anyhow::Result<Self> {
        let mut options = Self::default();
        for entry in entries {
            let Some(raw) = values.get(entry.options_key()) else {
                continue;
            };
            let env = entry.options.env;
            ensure!(raw.len() <= LIMIT, "{env} exceeds {LIMIT} bytes");
            let mut rows: Vec<Row> = serde_json::from_str(raw)
                .map_err(|_| anyhow::anyhow!("Expected an array of settings in {env}"))?;
            ensure!(rows.len() <= ROWS, "Use at most {ROWS} settings in {env}");
            for (index, row) in rows.iter().enumerate() {
                ensure!(
                    key_ok(&row.key)
                        && row.value.len() <= 256
                        && !row.value.chars().any(char::is_control)
                        && row.domain.is_none_or(|domain| domain >= 0)
                        && row.account.as_ref().is_none_or(|key| row.domain.is_some()
                            && key.len() == 32
                            && key
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
                        && !rows[..index].iter().any(|r| r.key == row.key
                            && r.domain == row.domain
                            && r.account == row.account),
                    "Invalid or duplicate setting at position {} in {env}",
                    index + 1
                );
            }
            if !rows.is_empty() {
                rows.sort_by(|a, b| {
                    (&a.key, a.domain, &a.account).cmp(&(&b.key, b.domain, &b.account))
                });
                options.0.insert(entry.build.id, rows);
            }
        }
        Ok(options)
    }

    /// Include removals and additions. Coalesce all account changes to the
    /// same key on a domain so their number and account keys stay private.
    pub(super) fn changes(
        &self,
        next: &Self,
        seal: &'static Seal,
    ) -> Vec<(&'static str, String, SettingScope)> {
        let mut changed = BTreeSet::new();
        for (left, right) in [(self, next), (next, self)] {
            for (&plugin, rows) in &left.0 {
                let other = right.0.get(plugin);
                for row in rows {
                    if !other.is_some_and(|v| v.contains(row)) {
                        changed.insert((plugin, &row.key, row.domain, row.account.is_some()));
                    }
                }
            }
        }
        changed
            .into_iter()
            .map(|(plugin, key, domain, account)| {
                let scope = match domain {
                    None => SettingScope::Site,
                    Some(id) if account => SettingScope::Account(DomainId::issue(seal, id)),
                    Some(id) => SettingScope::Domain(DomainId::issue(seal, id)),
                };
                (plugin, key.clone(), scope)
            })
            .collect()
    }
}

impl MessageHost {
    pub(super) fn option(
        &self,
        plugin: &str,
        key: &str,
        domain: Option<i64>,
        viewer: Option<&AccountRef>,
    ) -> Option<String> {
        let live = self.live()?;
        if !live.is_on(plugin) {
            return None;
        }
        if key == "on" {
            return Some("1".to_owned());
        }
        if !key_ok(key) {
            return None;
        }
        let options = self.options.read().ok()?;
        let rows = options.0.get(plugin)?;
        let mut fallback = None;
        let mut domain_value = None;
        let mut account = None;
        for row in rows.iter().filter(|r| r.key == key) {
            match (row.domain, row.account.as_deref()) {
                (None, None) => fallback = Some(&row.value),
                (Some(d), None) if Some(d) == domain => domain_value = Some(&row.value),
                (Some(d), Some(expected)) if Some(d) == domain => {
                    let Some(viewer) = viewer else { continue };
                    let actual = account.get_or_insert_with(|| self.account_key(plugin, viewer));
                    if actual.as_str() == expected {
                        return Some(row.value.clone());
                    }
                }
                _ => {}
            }
        }
        domain_value.or(fallback).cloned()
    }
}
