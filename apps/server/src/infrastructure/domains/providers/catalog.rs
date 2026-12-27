//! Domain overrides name IDs only. Client credentials and endpoints remain
//! in the operator's existing OIDC configuration.
use std::collections::BTreeSet;

use anyhow::{Context, ensure};
use sqlx::{AnyConnection, Row};
use toml::Value;

use super::super::{Address, verify};
use crate::sso::config::{ProviderConfig, SsoConfig};

const KEY: &str = "sso_providers";

fn parse(raw: &str) -> anyhow::Result<BTreeSet<&str>> {
    let mut ids = BTreeSet::new();
    if !raw.is_empty() {
        for id in raw.split(',') {
            ensure!(
                (1..=32).contains(&id.len())
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "sso_providers needs lowercase OIDC provider IDs"
            );
            ensure!(ids.insert(id), "Duplicate entry in sso_providers");
        }
    }
    Ok(ids)
}

pub(crate) fn setting(input: &Value) -> anyhow::Result<String> {
    let array = input
        .as_array()
        .context("sso_providers must be an array of provider IDs")?;
    let mut ids = Vec::new();
    for item in array {
        let value = item.as_str().context("Expected a provider ID")?;
        ensure!(
            !value.is_empty() && !value.contains(','),
            "Expected one provider ID"
        );
        ids.push(value);
    }
    let raw = ids.join(",");
    validate_value(&raw)?;
    Ok(raw)
}

pub(crate) fn validate_value(raw: &str) -> anyhow::Result<()> {
    parse(raw).map(|_| ())
}

pub(crate) fn export(raw: &str) -> anyhow::Result<Value> {
    validate_value(raw)?;
    Ok(Value::Array(
        raw.split(',')
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect(),
    ))
}

pub(crate) async fn validate(conn: &mut AnyConnection, sso: &SsoConfig) -> anyhow::Result<()> {
    for raw in sqlx::query_scalar::<_, String>(
        "SELECT s.value FROM domain_settings s JOIN site_domains d ON d.id=s.domain_id
         WHERE s.key=$1 AND d.state='active'",
    )
    .bind(KEY)
    .fetch_all(conn)
    .await?
    {
        for id in parse(&raw)? {
            ensure!(
                sso.providers.iter().any(|p| p.id == id),
                "sso_providers names an unconfigured OIDC provider"
            );
        }
    }
    Ok(())
}

pub(super) struct Entry {
    pub id: i64,
    pub addr: Address,
    pub primary: bool,
    pub trusted: bool,
    named: Option<BTreeSet<String>>,
}

#[derive(Default)]
pub(super) struct Catalog {
    pub rows: Vec<Entry>,
    reserved: BTreeSet<String>,
}

impl Catalog {
    pub async fn read(conn: &mut AnyConnection, now: i64) -> anyhow::Result<Self> {
        let mut catalog = Self::default();
        for row in sqlx::query(
            "SELECT d.id,d.host,d.port,d.is_primary,d.listed,d.source,d.verified_at,d.addresses_at,
                    d.check_error,d.address_error,s.value
             FROM site_domains d LEFT JOIN domain_settings s ON s.domain_id=d.id AND s.key=$1
             WHERE d.state='active' ORDER BY d.id",
        )
        .bind(KEY)
        .fetch_all(conn)
        .await?
        {
            let addr = Address {
                host: row.try_get("host")?,
                port: row.try_get::<i64, _>("port")?.try_into()?,
            };
            ensure!(
                Address::parse(&addr.authority()).as_ref() == Some(&addr),
                "Invalid stored domain"
            );
            let named = row
                .try_get::<Option<String>, _>("value")?
                .map(|raw| {
                    parse(&raw)
                        .map(|ids| ids.into_iter().map(str::to_owned).collect::<BTreeSet<_>>())
                })
                .transpose()?;
            // Reserve names even when the alias is unlisted or verification
            // has lapsed. Neither case can move a provider to another address.
            if let Some(ids) = &named {
                catalog.reserved.extend(ids.iter().cloned());
            }
            let primary = row.try_get::<i64, _>("is_primary")? == 1;
            let trusted = primary
                || (row.try_get::<i64, _>("listed")? == 1
                    && matches!(row.try_get::<String, _>("source")?.as_str(), "file" | "env")
                    && row.try_get::<Option<String>, _>("check_error")?.is_none()
                    && row.try_get::<Option<String>, _>("address_error")?.is_none()
                    && verify::fresh(
                        row.try_get("verified_at")?,
                        row.try_get("addresses_at")?,
                        now,
                    ));
            catalog.rows.push(Entry {
                id: row.try_get("id")?,
                addr,
                primary,
                trusted,
                named,
            });
        }
        Ok(catalog)
    }

    pub fn offered(&self, entry: &Entry, provider: &ProviderConfig) -> bool {
        if !entry.trusted || !entry.primary && !provider.issuer.starts_with("https://") {
            return false;
        }
        match &entry.named {
            Some(names) => names.contains(&provider.id),
            // An operator must opt each alias in. Only the primary inherits
            // unassigned providers when there is no explicit override.
            None => entry.primary && !self.reserved.contains(&provider.id),
        }
    }

    pub fn primary(&self) -> Option<&Entry> {
        self.rows.iter().find(|item| item.primary)
    }
}
