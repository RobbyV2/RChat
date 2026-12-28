//! Read the catalog once, before applying any schema changes.
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use sqlx::{AnyConnection, Row};

use super::{
    BACKFILLS, BUILTIN_STATE, CREATOR_CLEANUP, MIGRATIONS, ONLINE_INDEXES, POSTGRES_TRIGGERS,
    RESTRICT_BACKFILL, SCHEMA_VERSION, SQLITE_TRIGGERS, late_indexes, schema, schema_version,
    stored_setting, trigger_version,
};
use crate::db::indexes::created_name;

#[derive(Default)]
struct Catalog {
    version: Option<i64>,
    tables: HashSet<String>,
    columns: HashMap<String, HashSet<String>>,
    indexes: HashMap<String, bool>,
    triggers: HashSet<String>,
    trigger_version: Option<String>,
    clock: bool,
    missing: Vec<&'static str>,
    identity: Option<i64>,
}

const SEEDS: [&str; 4] = [
    RESTRICT_BACKFILL,
    CREATOR_CLEANUP,
    BUILTIN_STATE,
    "instance_id",
];

impl Catalog {
    async fn read(conn: &mut AnyConnection, sqlite: bool) -> Result<Self> {
        let mut cat = Self::default();
        let objects = if sqlite {
            "SELECT type, name, 1 FROM sqlite_master WHERE type IN ('table','index','trigger','view')"
        } else {
            "SELECT CASE c.relkind WHEN 'i' THEN 'index' WHEN 'v' THEN 'view' ELSE 'table' END, CAST(c.relname AS TEXT), CAST(CASE WHEN i.indisvalid IS FALSE THEN 0 ELSE 1 END AS BIGINT) FROM pg_class c JOIN pg_namespace n ON c.relnamespace=n.oid LEFT JOIN pg_index i ON i.indexrelid=c.oid WHERE n.nspname=current_schema() AND c.relkind IN ('i','v','r','p') UNION ALL SELECT 'trigger', CAST(t.tgname AS TEXT), 1 FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=current_schema() AND NOT t.tgisinternal"
        };
        for row in sqlx::query(objects).fetch_all(&mut *conn).await? {
            let name: String = row.try_get(1)?;
            match row.try_get::<String, _>(0)?.as_str() {
                "table" => {
                    cat.tables.insert(name);
                }
                "index" => {
                    cat.indexes.insert(name, row.try_get::<i64, _>(2)? != 0);
                }
                "trigger" => {
                    cat.triggers.insert(name);
                }
                "view" if name == "message_clock" => cat.clock = true,
                _ => {}
            }
        }
        let columns = if sqlite {
            "SELECT m.name, p.name FROM sqlite_master m JOIN pragma_table_info(m.name) p WHERE m.type='table' AND m.sql NOT LIKE 'CREATE VIRTUAL TABLE%'"
        } else {
            "SELECT CAST(table_name AS TEXT), CAST(column_name AS TEXT) FROM information_schema.columns WHERE table_schema=current_schema()"
        };
        for row in sqlx::query(columns).fetch_all(&mut *conn).await? {
            cat.columns
                .entry(row.try_get(0)?)
                .or_default()
                .insert(row.try_get(1)?);
        }
        if cat.tables.contains("settings") {
            cat.version = Some(schema_version(conn).await?);
            cat.identity = stored_setting(conn, crate::api::two_factor::READY_SETTING)
                .await?
                .and_then(|s| s.parse().ok());
            cat.trigger_version = stored_setting(conn, "trigger_version").await?;
            for name in SEEDS {
                if stored_setting(conn, name).await?.is_none() {
                    cat.missing.push(name);
                }
            }
        } else {
            cat.missing = SEEDS.to_vec();
        }
        Ok(cat)
    }
}

#[derive(Debug)]
pub(in crate::db) struct Plan {
    pub(in crate::db) version: Option<i64>,
    pub(super) tables: Vec<&'static str>,
    pub(super) columns: Vec<(&'static str, &'static str)>,
    pub(super) indexes: Vec<&'static str>,
    pub(super) replace_live_stage_index: bool,
    pub(super) clock: bool,
    pub(super) triggers: bool,
    pub(super) seeds: Vec<&'static str>,
    identity: Option<i64>,
    online: Vec<(&'static str, &'static str)>,
}

fn table_name(stmt: &'static str) -> Option<&'static str> {
    stmt.strip_prefix("CREATE TABLE IF NOT EXISTS ")?
        .split(['(', ' '])
        .next()
}

fn trigger_name(stmt: &'static str) -> Option<&'static str> {
    let name = stmt.strip_prefix("CREATE TRIGGER ")?;
    name.strip_prefix("IF NOT EXISTS ")
        .unwrap_or(name)
        .split_whitespace()
        .next()
}

impl Plan {
    pub(in crate::db) async fn read(conn: &mut AnyConnection, sqlite: bool) -> Result<Self> {
        Ok(Self::from_catalog(
            Catalog::read(conn, sqlite).await?,
            sqlite,
        ))
    }

    pub(in crate::db) fn empty_sqlite() -> Self {
        Self::from_catalog(
            Catalog {
                missing: SEEDS.to_vec(),
                ..Catalog::default()
            },
            true,
        )
    }

    fn from_catalog(mut cat: Catalog, sqlite: bool) -> Self {
        // Before event kinds, the index blocked every pair of live events.
        // Schedule its new definition even when the old name is already present.
        let replace_live_stage_index = cat.version.unwrap_or(0) < super::ROOM_EVENT_KINDS_VERSION
            && cat.indexes.remove("idx_room_events_live").is_some();
        let mut tables = Vec::new();
        let mut indexes = Vec::new();
        for stmt in schema(sqlite)
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .chain(late_indexes(sqlite))
        {
            if let Some(name) = table_name(stmt) {
                if !cat.tables.contains(name) {
                    tables.push(stmt);
                }
            } else if created_name(stmt).is_none_or(|name| !cat.indexes.contains_key(name)) {
                indexes.push(stmt);
            }
        }
        let columns = MIGRATIONS
            .iter()
            .copied()
            .filter(|(table, definition)| {
                let name = column_name(definition);
                cat.tables.contains(*table)
                    && !cat
                        .columns
                        .get(*table)
                        .is_some_and(|cols| cols.contains(name))
            })
            .collect();
        let online = ONLINE_INDEXES
            .iter()
            .filter(|entry| !sqlite || entry.extensions.is_empty())
            .filter_map(|entry| match cat.indexes.get(entry.name) {
                Some(true) => None,
                Some(false) => Some((entry.name, "invalid")),
                None => Some((entry.name, "pending")),
            })
            .collect();
        let statements = if sqlite {
            SQLITE_TRIGGERS
        } else {
            POSTGRES_TRIGGERS
        };
        let missing = statements
            .iter()
            .filter_map(|stmt| trigger_name(stmt))
            .any(|name| !cat.triggers.contains(name));
        let triggers =
            missing || (!sqlite && cat.trigger_version != Some(trigger_version(statements)));
        Self {
            version: cat.version,
            identity: cat.identity,
            tables,
            columns,
            indexes,
            replace_live_stage_index,
            online,
            clock: !cat.clock,
            triggers,
            seeds: cat.missing,
        }
    }

    pub(in crate::db) fn compatible(&self) -> Result<()> {
        if let Some(version) = self.version
            && version > SCHEMA_VERSION
        {
            anyhow::bail!(
                "the database has schema version {version}, but this build only knows version {SCHEMA_VERSION}. A newer release upgraded it. Run that release or a newer one"
            );
        }
        if self
            .identity
            .is_some_and(|level| level > crate::api::two_factor::IDENTITY_LEVEL)
        {
            anyhow::bail!(
                "this database has two-factor accounts that a newer release enforces. Run that release or a newer one"
            );
        }
        Ok(())
    }

    pub(in crate::db) fn report(&self, backend: &str, bytes: i64) -> (String, bool) {
        let stored = self
            .version
            .map_or_else(|| "uninitialized".into(), |v| v.to_string());
        let mut lines = Vec::new();
        if self.version != Some(SCHEMA_VERSION) {
            lines.push(format!("Schema {stored} -> {SCHEMA_VERSION}"));
        }
        for stmt in &self.tables {
            lines.push(format!("Create table {}", table_name(stmt).expect("table")));
        }
        for &(table, def) in &self.columns {
            let name = column_name(def);
            lines.push(format!("Add column {table}.{name}"));
            if BACKFILLS.iter().any(|&(t, c, _)| t == table && c == name) {
                lines.push(format!("Backfill {table}.{name}"));
            }
        }
        if self.clock {
            lines.push("Create view message_clock".into());
        }
        for stmt in &self.indexes {
            let name = created_name(stmt).unwrap_or(stmt);
            let action = if self.replace_live_stage_index && name == "idx_room_events_live" {
                "Rebuild"
            } else {
                "Create"
            };
            lines.push(format!("{action} index {name}"));
        }
        for (name, state) in &self.online {
            lines.push(format!("Online index {name} is {state}"));
        }
        if self.triggers {
            lines.push("Install database triggers".into());
        }
        for seed in &self.seeds {
            lines.push(format!("Seed {seed}"));
        }
        let pending = !lines.is_empty();
        if !pending {
            lines.push("No changes pending.".into());
        }
        (
            format!(
                "{backend}, {bytes} bytes\nStored schema {stored}, server schema {SCHEMA_VERSION}\n{}",
                lines.join("\n")
            ),
            pending,
        )
    }
}

fn column_name(definition: &str) -> &str {
    definition
        .split_whitespace()
        .next()
        .expect("column")
        .trim_matches('"')
}
