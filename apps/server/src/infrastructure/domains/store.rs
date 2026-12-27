use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Context, ensure};
use sqlx::{AnyConnection, Row};

use crate::db;
use crate::instance::Instance;
use crate::state::AppState;

use super::{
    Catalog, Domain, Domains, MAX,
    address::{self, Address},
    config,
};

pub(super) const NEED_PRIMARY: &str = "Set PUBLIC_URL to add domains.";
pub(super) const PINNED: &str = "Remove PUBLIC_API_URL, PUBLIC_WS_URL and PUBLIC_PEERJS_URL to add domains. Each domain serves its own API.";

pub(super) async fn check_count(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM site_domains WHERE state<>'disabled' AND is_primary=0",
    )
    .fetch_one(conn)
    .await?;
    ensure!(count < MAX as i64, "Too many site domains");
    Ok(())
}

/// A successful challenge belongs to a single uninterrupted activation and
/// the primary whose DNS answers were compared. Invalidate any in-flight
/// completion too, by clearing its checked_at and check_error markers.
pub(super) async fn reset_checks(conn: &mut AnyConnection, all: bool) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE site_domains SET verified_at=NULL,checked_at=NULL,check_error=NULL,
         addresses_at=NULL,address_error=NULL,address_answers='[]'
         WHERE ($1=1 OR state<>'active') AND
         (verified_at IS NOT NULL OR checked_at IS NOT NULL OR check_error IS NOT NULL OR
          addresses_at IS NOT NULL OR address_error IS NOT NULL OR address_answers<>'[]')",
    )
    .bind(i64::from(all))
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn end_disabled_sessions(conn: &mut AnyConnection) -> sqlx::Result<()> {
    reset_checks(conn, false).await?;
    sqlx::query("DELETE FROM tokens WHERE token IN (
        SELECT s.token FROM domain_sessions s JOIN site_domains d ON d.id=s.domain_id WHERE d.state='disabled')")
        .execute(conn).await?;
    Ok(())
}

pub(super) fn compatible(instance: &Instance) -> anyhow::Result<()> {
    ensure!(
        instance.api_url.is_none() && instance.ws_url.is_none() && instance.peerjs_url.is_none(),
        PINNED
    );
    ensure!(
        instance
            .public_url
            .as_ref()
            .is_some_and(|url| url.scheme() == "https" && Address::from_url(url).is_some()),
        "Site aliases require an HTTPS PUBLIC_URL with a DNS name"
    );
    Ok(())
}

/// Serialize changes of address and publication with config-file applies.
/// SQLite's BEGIN IMMEDIATE already owns the writer.
pub(crate) async fn lock_config(conn: &mut AnyConnection) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query(
            "SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended('config-apply', 0))",
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

fn address_of(row: &sqlx::any::AnyRow) -> anyhow::Result<Address> {
    let addr = Address {
        host: row.try_get("host")?,
        port: row.try_get::<i64, _>("port")?.try_into()?,
    };
    ensure!(
        Address::parse(&addr.authority()).as_ref() == Some(&addr),
        "Invalid stored site address"
    );
    Ok(addr)
}

/// A copy may have missed a notification or still be serving its old
/// in-memory catalog. Never sign or report a withdrawn address from it.
pub(crate) async fn listed(
    conn: &mut AnyConnection,
    instance: &Instance,
) -> anyhow::Result<Vec<String>> {
    let Some(primary) = instance.public_url.as_ref().and_then(Address::from_url) else {
        return Ok(Vec::new());
    };
    let mut hosts = Vec::new();
    for row in sqlx::query(
        "SELECT host,port,is_primary FROM site_domains
         WHERE state='active' AND (listed<>0 OR is_primary=1) ORDER BY is_primary DESC,id",
    )
    .fetch_all(conn)
    .await?
    {
        let addr = address_of(&row)?;
        if hosts.is_empty() {
            ensure!(
                row.try_get::<i64, _>("is_primary")? == 1 && addr == primary,
                "PUBLIC_URL changed. Restart this copy."
            );
        }
        hosts.push(addr.authority());
    }
    Ok(hosts)
}

async fn seed(
    conn: &mut AnyConnection,
    state: &AppState,
    input: Option<&str>,
) -> anyhow::Result<()> {
    let names = address::seeds(input)?;
    lock_config(conn).await?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM site_domains WHERE is_primary=0 AND state<>'disabled'",
    )
    .fetch_one(&mut *conn)
    .await?;
    let Some(url) = state.instance.public_url.as_ref() else {
        ensure!(names.is_empty() && stored == 0, NEED_PRIMARY);
        reset_checks(conn, true).await?;
        return Ok(());
    };
    if !names.is_empty() || stored > 0 {
        compatible(&state.instance)?;
    }
    // A standalone instance may still use HTTP or a literal address.
    let Some(primary) = Address::from_url(url) else {
        reset_checks(conn, true).await?;
        return Ok(());
    };
    ensure!(
        !names.contains(&primary),
        "SITE_DOMAINS cannot name the primary domain"
    );
    let now = state.clock.unix();
    let same = sqlx::query(
        "SELECT id FROM site_domains WHERE is_primary=1 AND state='active' AND host=$1 AND port=$2",
    )
    .bind(&primary.host)
    .bind(i64::from(primary.port))
    .fetch_optional(&mut *conn)
    .await?
    .is_some();
    // Clear old tombstones before re-promoting any env seeds. The temporary
    // disable/re-enable below must leave an unchanged active seed alone.
    reset_checks(conn, !same || url.scheme() != "https").await?;
    sqlx::query(
        "UPDATE site_domains SET is_primary=0,source='site'
        WHERE is_primary=1 AND (host<>$1 OR port<>$2)",
    )
    .bind(&primary.host)
    .bind(i64::from(primary.port))
    .execute(&mut *conn)
    .await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO site_domains(host,port,is_primary,state,source,created_at) VALUES($1,$2,1,'active','primary',$3)
         ON CONFLICT(host,port) DO UPDATE SET is_primary=1,state='active',source='primary',config_key=NULL
         WHERE site_domains.source<>'file' OR site_domains.state='disabled' RETURNING id")
        .bind(&primary.host).bind(i64::from(primary.port)).bind(now)
        .fetch_optional(&mut *conn).await?.context("The file cannot name the primary domain")?;
    // An account that predates multiple addresses keeps its original home
    // across a later primary change. Session keys are already one-way digests.
    sqlx::query("INSERT INTO domain_accounts(username,domain_id)
        SELECT u.username,$1 FROM users u WHERE NOT EXISTS(SELECT 1 FROM domain_accounts a WHERE a.username=u.username)
        ON CONFLICT(username) DO NOTHING")
        .bind(id).execute(&mut *conn).await?;
    sqlx::query("INSERT INTO domain_sessions(token,domain_id)
        SELECT t.token,$1 FROM tokens t WHERE NOT EXISTS(SELECT 1 FROM domain_sessions s WHERE s.token=t.token)
        ON CONFLICT(token) DO NOTHING")
        .bind(id).execute(&mut *conn).await?;
    // Only the file may release a file-owned address. An env seed never
    // revives a domain deliberately disabled by another source.
    // A copy without SITE_DOMAINS is not an instruction to retire another
    // copy's seeds. An explicitly empty list releases all env addresses.
    if input.is_some() {
        sqlx::query("UPDATE site_domains SET state='disabled' WHERE source='env' AND is_primary=0")
            .execute(&mut *conn)
            .await?;
    }
    for name in names {
        sqlx::query("INSERT INTO site_domains(host,port,state,source,created_at) VALUES($1,$2,'active','env',$3)
            ON CONFLICT(host,port) DO UPDATE SET state='active' WHERE site_domains.source='env'")
            .bind(&name.host).bind(i64::from(name.port)).bind(now).execute(&mut *conn).await?;
    }
    check_count(conn).await?;
    end_disabled_sessions(conn).await?;
    Ok(())
}

async fn read(conn: &mut AnyConnection, instance: &Instance) -> anyhow::Result<Catalog> {
    let mut catalog = Catalog::default();
    let primary = instance.public_url.as_ref().and_then(Address::from_url);
    let mut active = BTreeMap::new();
    for row in sqlx::query(
        "SELECT id,host,port,is_primary,state,listed,cap_profile_id FROM site_domains ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let id = row.try_get::<i64, _>("id")?;
        let addr = address_of(&row)?;
        match row.try_get::<String, _>("state")?.as_str() {
            "disabled" => {
                catalog.gone.insert(addr);
                continue;
            }
            "pending" => {
                compatible(instance)?;
                continue;
            }
            "active" => {}
            _ => anyhow::bail!("Invalid stored domain state"),
        }
        let is_primary = row.try_get::<i64, _>("is_primary")? == 1;
        let origin = if is_primary {
            if primary.is_none() {
                continue;
            }
            ensure!(
                primary.as_ref() == Some(&addr),
                "PUBLIC_URL changed. Restart this copy."
            );
            instance
                .public_url
                .as_ref()
                .context(NEED_PRIMARY)?
                .origin()
                .ascii_serialization()
        } else {
            compatible(instance)?;
            addr.origin()
        };
        if let Some(profile) = row.try_get::<Option<i64>, _>("cap_profile_id")? {
            super::caps::validate_profile(conn, profile).await?;
        }
        active.insert(
            id,
            Domain {
                id,
                addr,
                origin,
                primary: is_primary,
                listed: row.try_get::<i64, _>("listed")? != 0,
                settings: HashMap::new(),
                assets: BTreeMap::new(),
            },
        );
    }
    ensure!(active.len() <= MAX, "Too many site domains");
    for (id, key, value) in sqlx::query_as::<_, (i64, String, String)>(
        "SELECT domain_id,key,value FROM domain_settings",
    )
    .fetch_all(&mut *conn)
    .await?
    {
        if let Some(domain) = active.get_mut(&id) {
            if key == "sso_providers" {
                super::providers::validate_value(&value)?;
                domain.settings.insert(key, value);
                continue;
            }
            let control = config::control(&key)?;
            let valid = control
                .parse(&value)
                .map_err(|e| anyhow::anyhow!("{key}: {e}"))?;
            domain.settings.insert(key, valid);
        }
    }
    for (id, kind, etag) in sqlx::query_as::<_, (i64, String, String)>(
        "SELECT domain_id,kind,etag FROM domain_brand_assets",
    )
    .fetch_all(conn)
    .await?
    {
        if let Some(domain) = active.get_mut(&id) {
            domain.assets.insert(kind, etag);
        }
    }
    for (id, domain) in active {
        let domain = Arc::new(domain);
        if domain.primary {
            catalog.primary = Some(domain.clone());
        }
        catalog.by_name.insert(domain.addr.clone(), domain.clone());
        catalog.by_id.insert(id, domain);
    }
    ensure!(primary.is_none() || catalog.primary.is_some(), NEED_PRIMARY);
    Ok(catalog)
}

impl Domains {
    pub(crate) async fn load(state: &AppState, raw: Option<&str>) -> anyhow::Result<Self> {
        let mut tx = db::begin_write(&state.db).await?;
        seed(&mut tx, state, raw).await?;
        let catalog = read(&mut tx, &state.instance).await?;
        tx.commit().await?;
        let domains = state.instance.domains.clone();
        domains.publish(catalog);
        Ok(domains)
    }

    pub(crate) async fn reload(&self, state: &AppState) -> anyhow::Result<()> {
        let mut refreshed = self.refreshed.lock().await;
        let generation = *state.hub.settings_changes().borrow();
        self.load_current(state).await?;
        *refreshed = generation;
        Ok(())
    }

    /// The existing settings and brand notifications carry site values only.
    /// Share one reload across this copy and every socket receiving the hint.
    pub(crate) async fn refresh(&self, state: &AppState) -> anyhow::Result<()> {
        if !state.instance.pinned() || self.snapshot().primary.is_none() {
            return Ok(());
        }
        let mut refreshed = self.refreshed.lock().await;
        let generation = *state.hub.settings_changes().borrow();
        if *refreshed != generation {
            self.load_current(state).await?;
            *refreshed = generation;
        }
        Ok(())
    }

    async fn load_current(&self, state: &AppState) -> anyhow::Result<()> {
        let mut tx = state.db.begin().await?;
        if tx.backend_name() == "PostgreSQL" {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await?;
        }
        let catalog = read(&mut tx, &state.instance).await?;
        tx.commit().await?;
        if let Some(primary) = &catalog.primary {
            crate::api::webhooks::protect_domains(&primary.addr.host, catalog.names());
        }
        self.publish(catalog);
        Ok(())
    }
}
