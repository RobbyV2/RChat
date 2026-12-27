//! Only the site file may configure a pair. Store both the keys and the
//! exact addresses: the primary row may not exist until after config apply.
use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Context, ensure};
use serde::Deserialize;
use sqlx::{AnyConnection, Row};

use super::super::{Address, MAX};
use crate::api::instance_audit;

/// An explicit, ordered pair of keys in the site file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilePair {
    from: String,
    to: String,
    mode: String,
}

type Pairs = BTreeMap<(String, String), (Address, Address)>;

fn address(host: String, port: i64) -> anyhow::Result<Address> {
    let addr = Address {
        host,
        port: port.try_into()?,
    };
    ensure!(
        Address::parse(&addr.authority()).as_ref() == Some(&addr),
        "Invalid handoff address"
    );
    Ok(addr)
}

async fn stored(conn: &mut AnyConnection) -> anyhow::Result<Pairs> {
    let mut old = Pairs::new();
    for row in sqlx::query(
        "SELECT from_key,to_key,from_host,from_port,to_host,to_port FROM domain_handoff",
    )
    .fetch_all(conn)
    .await?
    {
        old.insert(
            (row.try_get("from_key")?, row.try_get("to_key")?),
            (
                address(row.try_get("from_host")?, row.try_get("from_port")?)?,
                address(row.try_get("to_host")?, row.try_get("to_port")?)?,
            ),
        );
    }
    Ok(old)
}

pub(crate) async fn apply_file(
    conn: &mut AnyConnection,
    pairs: &[FilePair],
    now: i64,
    primary: Option<&str>,
) -> anyhow::Result<bool> {
    ensure!(pairs.len() <= MAX * (MAX - 1), "Too many handoff pairs");
    let mut old = stored(conn).await?;
    if pairs.is_empty() && old.is_empty() {
        return Ok(false);
    }
    let mut domains = BTreeMap::new();
    if !pairs.is_empty() {
        domains.insert(
            "primary".to_owned(),
            primary
                .and_then(Address::parse)
                .context("Handoff requires PUBLIC_URL")?,
        );
        for row in sqlx::query("SELECT config_key,host,port FROM site_domains WHERE source='file' AND is_primary=0 AND state='active'")
            .fetch_all(&mut *conn).await? {
            let key: String = row.try_get("config_key")?;
            ensure!(domains.insert(key, address(row.try_get("host")?, row.try_get("port")?)?).is_none(),
                "Handoff domain keys must be unique. The name primary is reserved.");
        }
    }
    let mut wanted = Pairs::new();
    for pair in pairs {
        ensure!(pair.mode == "ask", "Only ask handoff pairs are supported");
        let get = |key: &str| {
            domains
                .get(key)
                .cloned()
                .context("Unknown or inactive handoff domain")
        };
        let addresses = (get(&pair.from)?, get(&pair.to)?);
        ensure!(
            addresses.0 != addresses.1,
            "A handoff needs two different domains"
        );
        ensure!(
            wanted
                .insert((pair.from.clone(), pair.to.clone()), addresses)
                .is_none(),
            "Duplicate handoff pair"
        );
    }
    // Never revive codes after a pair is withdrawn, even if the same two
    // addresses are added again within the lifetime of a code.
    wanted.retain(|keys, endpoints| {
        if old.get(keys) == Some(&*endpoints) {
            old.remove(keys);
            false
        } else {
            true
        }
    });
    if wanted.is_empty() && old.is_empty() {
        return Ok(false);
    }
    for (from, to) in old.keys() {
        sqlx::query("DELETE FROM domain_handoff WHERE from_key=$1 AND to_key=$2")
            .bind(from)
            .bind(to)
            .execute(&mut *conn)
            .await?;
    }
    for ((from, to), (a, b)) in &wanted {
        sqlx::query("INSERT INTO domain_handoff(from_key,to_key,from_host,from_port,to_host,to_port,mode,generation,created_at)
            VALUES($1,$2,$3,$4,$5,$6,'ask',$7,$8)")
            .bind(from).bind(to).bind(&a.host).bind(i64::from(a.port)).bind(&b.host).bind(i64::from(b.port))
            .bind(crate::identity::random_id()).bind(now).execute(&mut *conn).await?;
    }
    instance_audit::record_config(
        conn,
        "domain.handoff",
        None,
        serde_json::json!({"removed":old.len(),"added":wanted.len()}),
        now,
    )
    .await?;
    Ok(true)
}

pub(crate) async fn export_file(conn: &mut AnyConnection, out: &mut String) -> anyhow::Result<()> {
    for (from, to) in stored(conn).await?.into_keys() {
        writeln!(out, "\n[[handoff]]")?;
        writeln!(out, "from = {}", toml::Value::String(from))?;
        writeln!(out, "to = {}", toml::Value::String(to))?;
        writeln!(out, "mode = \"ask\"")?;
    }
    Ok(())
}
