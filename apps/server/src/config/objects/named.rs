//! Named stores reuse the default store's validation and signer renewal.
//! Prefixes are derived only from the configured, validated store names.
use super::StoreConfig;
use crate::clock::Clock;
use crate::infrastructure::placement::buckets::Stores;
use anyhow::{Context, ensure};
use rchat_settings::Env;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::config) fn load(
    names: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
    default: Option<&StoreConfig>,
) -> anyhow::Result<BTreeMap<String, StoreConfig>> {
    let mut configs = BTreeMap::new();
    let mut used = BTreeSet::new();
    if let Some(s) = default
        && let Ok(url) = url::Url::parse(&s.endpoint)
    {
        used.insert((url, s.bucket.clone()));
    }
    for label in names {
        let prefix = format!("S3_{}_", label.to_ascii_uppercase());
        let map = |key: &str| {
            if let Some(name) = key.strip_prefix("S3_") {
                return lookup(&format!("{prefix}{name}"));
            }
            if let Some(name) = key.strip_prefix("AWS_") {
                return lookup(&format!("{prefix}{name}"))
                    .or_else(|| (name != "ROLE_ARN").then(|| lookup(key)).flatten());
            }
            None
        };
        let store = StoreConfig::load(&Env::new(&map))
            .with_context(|| format!("Invalid {prefix} configuration"))?
            .with_context(|| {
                format!("Set {prefix}ENDPOINT and {prefix}BUCKET for the named file store")
            })?;
        let url = url::Url::parse(&store.endpoint).ok().filter(|u| {
            u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
                && u.host().is_some()
                && (u.scheme() == "https"
                    || (u.scheme() == "http"
                        && u.host_str()
                            .is_some_and(|v| matches!(v, "127.0.0.1" | "[::1]"))))
        });
        let url = url.with_context(|| {
            format!("Use an HTTPS endpoint without credentials for {prefix}ENDPOINT")
        })?;
        ensure!(
            used.insert((url, store.bucket.clone())),
            "Each named file store needs its own endpoint and bucket combination"
        );
        configs.insert(label.clone(), store);
    }
    Ok(configs)
}

pub(in crate::config) async fn open(
    configs: &BTreeMap<String, StoreConfig>,
) -> anyhow::Result<Stores> {
    let mut stores = Stores::new();
    for (label, config) in configs {
        stores.insert(
            label.clone(),
            config
                .open(Clock::system())
                .await
                .with_context(|| format!("Cannot open file store {label}"))?,
        );
    }
    Ok(stores)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::placement::buckets::labels;

    fn read(key: &str) -> Option<String> {
        Some(
            match key {
                "S3_EU_ENDPOINT" | "S3_COLD_ENDPOINT" => "https://store.example.org",
                "S3_EU_BUCKET" | "S3_COLD_BUCKET" => "uploads",
                "S3_EU_ACCESS_KEY" | "S3_COLD_ACCESS_KEY" => "local-test-id",
                "S3_EU_SECRET_KEY" | "S3_COLD_SECRET_KEY" => "local-test-key",
                "S3_EU_REGION" => "eu-1",
                _ => return None,
            }
            .to_owned(),
        )
    }
    #[test]
    fn destinations_are_distinct_and_credentials_are_scoped() {
        let eu = labels(Some("eu")).unwrap();
        let configured = load(&eu, &read, None).unwrap();
        assert_eq!(configured["eu"].region, "eu-1");
        assert_eq!(configured["eu"].bucket, "uploads");
        assert!(load(&eu, &read, Some(&configured["eu"])).is_err());
        assert!(load(&labels(Some("cold, eu")).unwrap(), &read, None).is_err());
        let alias = |key: &str| match key {
            "S3_EU_ENDPOINT" => Some("https://STORE.example.org:443/".to_owned()),
            _ => read(key),
        };
        assert!(load(&eu, &alias, Some(&configured["eu"])).is_err());
        let incomplete = |key: &str| match key {
            "S3_EU_SECRET_KEY" => None,
            "S3_SECRET_KEY" => Some("unrelated".to_owned()),
            _ => read(key),
        };
        assert!(load(&eu, &incomplete, None).is_err());
        for bad in [
            "http://store.example.org",
            "https://name:secret@store.example.org",
            "https://store.example.org#fragment",
        ] {
            let invalid = |key: &str| match key {
                "S3_EU_ENDPOINT" => Some(bad.to_owned()),
                _ => read(key),
            };
            assert!(load(&eu, &invalid, None).is_err());
        }
    }

    #[test]
    fn no_ambient_store_and_no_ambiguous_names() {
        for bad in [
            "default", "eu,", "eu,eu", "eu,EU", "a.b", "eu-west", "_west", "123",
        ] {
            assert!(labels(Some(bad)).is_err());
        }
        assert!(labels(Some(" ")).unwrap().is_empty());
        assert!(
            load(
                &[],
                &|_| panic!("must not read an unconfigured store"),
                None
            )
            .unwrap()
            .is_empty()
        );
    }
}
