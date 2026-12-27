//! The exporter uses the same typed controls and keys as the importer. Only
//! explicitly selected rows are read. In particular, a database settings dump
//! would contain unrelated instance secrets.
use super::*;
use crate::api::controls::{ConfigRecords, Kind};
use std::fmt::Write;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use toml::Value as Toml;

fn quoted(value: &str) -> String {
    Toml::String(value.to_owned()).to_string()
}

pub(crate) fn setting(control: &Control, value: &str) -> anyhow::Result<Toml> {
    Ok(match control.kind {
        Kind::Switch => Toml::Boolean(value == "1"),
        Kind::Number { .. } => Toml::Integer(value.parse()?),
        Kind::Names | Kind::Servers => Toml::Array(
            value
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| Toml::String(s.into()))
                .collect(),
        ),
        _ => Toml::String(value.to_owned()),
    })
}

/// Account moves and profile retirement can run concurrently with an export.
/// Resolve profile keys and their references from one consistent snapshot.
pub(super) async fn snapshot(db: &Db) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Any>> {
    let mut tx = db.begin().await?;
    if tx.backend_name() == "PostgreSQL" {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
    }
    Ok(tx)
}

fn profile_key(keys: &BTreeMap<i64, String>, id: i64) -> anyhow::Result<String> {
    keys.get(&id)
        .map(|k| quoted(k))
        .ok_or_else(|| anyhow::anyhow!("Missing access profile {id}"))
}

pub(super) async fn write(conn: &mut AnyConnection, users: bool) -> anyhow::Result<String> {
    let mut out = String::from("version = 1\n\n[settings]\n");
    let mut stored = HashMap::new();
    let mut servers = BTreeSet::new();
    let records = ConfigRecords::load_on(conn).await?;
    for r in sqlx::query(sqlx::AssertSqlSafe(ROWS_SQL.as_str()))
        .fetch_all(&mut *conn)
        .await?
    {
        stored.insert(r.try_get::<String, _>(0)?, r.try_get::<String, _>(1)?);
    }
    for c in Control::all() {
        if c.key == sso_rules::GROUPS {
            continue; // Export the structured list once, under [sso].
        }
        let Some(value) = c.read(&stored) else {
            continue;
        };
        if c.kind == Kind::Servers {
            servers.extend(
                value
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
        // An uncommented pinned key would fail validation on this same site.
        let line = format!("{} = {}", c.key, setting(c, &value)?);
        if records.pins(c) {
            for part in line.lines() {
                writeln!(out, "# pinned: {part}")?;
            }
        } else {
            writeln!(out, "{line}")?;
        }
    }
    let admins=sqlx::query("SELECT key,value FROM settings WHERE key IN ('site_admins_min','site_admins_exclusive') AND source='file' ORDER BY key")
        .fetch_all(&mut *conn).await?;
    if !admins.is_empty() {
        writeln!(out, "\n[site_admins]")?;
        for r in admins {
            let value: String = r.try_get(1)?;
            if r.try_get::<String, _>(0)? == "site_admins_min" {
                writeln!(out, "min = {}", value.parse::<i64>()?)?;
            } else {
                // Never replay exclusive without its list, even on a site with min=0.
                let exclusive = matches!(value.as_str(), "true" | "1");
                let prefix = if !users && exclusive {
                    "# include --users to restore: "
                } else if exclusive && sqlx::query("SELECT 1 FROM users WHERE is_site_admin<>0 AND password_hash<>'!purging' LIMIT 1 OFFSET 10000")
                    .fetch_optional(&mut *conn).await?.is_some() {
                    "# incomplete administrator list: "
                } else {
                    ""
                };
                writeln!(out, "{prefix}exclusive = {exclusive}")?;
            }
        }
    }
    let profiles = profiles::stored(conn).await?;
    let mut keys = BTreeMap::new();
    for (key, p) in profiles {
        anyhow::ensure!(parse::key_ok(&key), "invalid stored profile key");
        let mut text = format!("[profiles.{key}]\n");
        if key != "default" {
            writeln!(text, "name = {}", quoted(&p.name))?;
        }
        if let Some(label) = p.label {
            writeln!(text, "label = {}", quoted(&label))?;
        }
        if let Some(message) = p.message {
            writeln!(text, "message = {}", quoted(&message))?;
        }
        for (k, v) in p.values {
            // A hand edit may have added real rows beside an explicit-empty
            // override. Export the rows once, without a duplicate TOML key.
            if (k == "servers_listed" && !p.listed.is_empty())
                || (k == "servers_auto_join" && !p.auto.is_empty())
            {
                continue;
            }
            anyhow::ensure!(parse::key_ok(&k), "invalid stored profile option");
            writeln!(text, "{k} = {}", Toml::try_from(&v)?)?;
        }
        for (field, list) in [("servers_listed", p.listed), ("servers_auto_join", p.auto)] {
            if !list.is_empty() {
                writeln!(text, "{field} = {}", Toml::try_from(&list)?)?;
                servers.extend(list);
            }
        }
        if p.archived {
            writeln!(out, "\n# Archived")?;
            for line in text.lines() {
                writeln!(out, "# {line}")?;
            }
        } else {
            writeln!(out, "\n{}", text.trim_end())?;
        }
        keys.insert(p.id, key);
    }
    codes(conn, &mut out, &keys, &mut servers).await?;
    crate::infrastructure::domains::export_file(conn, &keys, &mut out).await?;
    crate::infrastructure::domains::handoff::export_file(conn, &mut out).await?;
    crate::infrastructure::placement::live::export_file(conn, &mut out, &mut servers).await?;
    if users {
        accounts(conn, &mut out, &keys, &mut servers).await?;
    }
    if let Some(raw) = stored.get(sso_rules::GROUPS) {
        let rules: Vec<sso_rules::SsoGroupProfile> = serde_json::from_str(raw)?;
        let control = Control::find(sso_rules::GROUPS).expect("registered sign-on control");
        let prefix = if records.pins(control) {
            "# pinned: "
        } else {
            ""
        };
        writeln!(
            out,
            "\n[sso]\n{prefix}group_profiles = {}",
            Toml::try_from(rules)?
        )?;
    }
    if !servers.is_empty() {
        writeln!(out, "\n# Server keys and display names")?;
        for (key, name) in profiles::server_names(conn, servers).await? {
            writeln!(out, "# {} = {}", key.escape_debug(), name.escape_debug())?;
        }
    }
    Ok(out)
}

async fn codes(
    conn: &mut AnyConnection,
    out: &mut String,
    keys: &BTreeMap<i64, String>,
    servers: &mut BTreeSet<String>,
) -> anyhow::Result<()> {
    let rows=sqlx::query("SELECT id,config_key,lookup,label,profile_id,max_uses,expires_at FROM registration_codes WHERE source<>'console' AND grants_site_admin=0 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$1) AND (max_uses IS NULL OR uses<max_uses) ORDER BY id")
        .bind(db::now()).fetch_all(&mut *conn).await?;
    let mut taken = BTreeSet::new();
    for row in &rows {
        if let Some(key) = row.try_get::<Option<String>, _>(1)? {
            taken.insert(key);
        }
    }
    for batch in rows.chunks(500) {
        let mut additions: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let sql = format!(
            "SELECT code_id,server FROM registration_code_servers WHERE code_id IN ({}) ORDER BY code_id,server",
            crate::api::placeholders(1, batch.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for row in batch {
            query = query.bind(row.try_get::<i64, _>(0)?);
        }
        for row in query.fetch_all(&mut *conn).await? {
            additions
                .entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
        for row in batch {
            let id: i64 = row.try_get(0)?;
            let key = row
                .try_get::<Option<String>, _>(1)?
                .unwrap_or_else(|| export_key("code", id, &mut taken));
            anyhow::ensure!(parse::key_ok(&key), "invalid stored registration code key");
            let lookup: String = row.try_get(2)?;
            anyhow::ensure!(
                lookup.len() == 64 && lookup.bytes().all(|c| c.is_ascii_hexdigit()),
                "invalid stored registration lookup"
            );
            writeln!(out, "\n[registration_codes.{key}]")?;
            writeln!(
                out,
                "lookup = {} # The original code isn't stored.",
                quoted(&lookup)
            )?;
            if let Some(label) = row.try_get::<Option<String>, _>(3)? {
                writeln!(out, "label = {}", quoted(&label))?;
            }
            if let Some(id) = row.try_get::<Option<i64>, _>(4)? {
                writeln!(out, "profile = {}", profile_key(keys, id)?)?;
            }
            match row.try_get::<Option<i64>, _>(5)? {
                Some(n) => writeln!(out, "uses = {n}")?,
                None => writeln!(out, "uses = \"unlimited\"")?,
            }
            match row.try_get::<Option<i64>, _>(6)? {
                Some(t) => writeln!(
                    out,
                    "expires = {}",
                    OffsetDateTime::from_unix_timestamp(t)?.format(&Rfc3339)?
                )?,
                None => writeln!(out, "expires = \"never\"")?,
            }
            if let Some(extra) = additions.remove(&id) {
                writeln!(out, "servers = {}", Toml::try_from(&extra)?)?;
                servers.extend(extra);
            }
        }
    }
    Ok(())
}

async fn accounts(
    conn: &mut AnyConnection,
    out: &mut String,
    keys: &BTreeMap<i64, String>,
    servers: &mut BTreeSet<String>,
) -> anyhow::Result<()> {
    let rows=sqlx::query("SELECT username,uid,is_site_admin,profile_id,profile_source FROM users WHERE password_hash<>'!purging' AND (profile_id IS NOT NULL OR profile_source IS NOT NULL OR policy_locked=1 OR is_site_admin=1 OR EXISTS(SELECT 1 FROM user_policy p WHERE p.uid=users.uid)) ORDER BY is_site_admin DESC,username LIMIT 10001")
        .fetch_all(&mut *conn).await?;
    for chunk in rows[..rows.len().min(10000)].chunks(500) {
        let mut policies: BTreeMap<i64, Rows> = BTreeMap::new();
        let sql = format!(
            "SELECT uid,key,value FROM user_policy WHERE uid IN ({})",
            crate::api::placeholders(1, chunk.len())
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for r in chunk {
            q = q.bind(r.try_get::<i64, _>(1)?);
        }
        for r in q.fetch_all(&mut *conn).await? {
            let key: String = r.try_get(1)?;
            let value: Value = serde_json::from_str(&r.try_get::<String, _>(2)?)?;
            if matches!(key.as_str(), "servers_listed" | "servers_auto_join")
                && let Some(list) = value.as_array()
            {
                servers.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            policies
                .entry(r.try_get(0)?)
                .or_default()
                .insert(key, value);
        }
        for row in chunk {
            let uid: i64 = row.try_get(1)?;
            let name: String = row.try_get(0)?;
            writeln!(out, "\n[users.{}]\nuid = {uid}", quoted(&name))?;
            writeln!(out, "site_admin = {}", row.try_get::<i64, _>(2)? != 0)?;
            if let Some(id) = row.try_get::<Option<i64>, _>(3)? {
                writeln!(out, "profile = {}", profile_key(keys, id)?)?;
            } else if row.try_get::<Option<String>, _>(4)?.is_some() {
                writeln!(out, "profile = \"default\"")?;
            }
            if let Some(values) = policies.remove(&uid) {
                writeln!(out, "exceptions = {}", Toml::try_from(values)?)?;
            }
        }
    }
    if rows.len() > 10000 {
        writeln!(out, "\n# Only the first 10,000 accounts are included.")?;
    }
    Ok(())
}
