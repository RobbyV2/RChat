//! Connection settings are parsed once. Tools and the server open the same database URL,
//! and every consumer of the bus gets a clone of the same configured Redis client.
use std::io::Read;

use anyhow::{Context, Result, bail};
use rchat_settings::{Env, items as st};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use sqlx::postgres::PgSslMode;
use url::Url;

use super::Secret;

#[derive(Clone, Debug)]
pub(super) enum Database {
    Local(Option<Secret>),
    Postgres {
        primary: Secret<Url>,
        replicas: Secret<Vec<Url>>,
    },
}

impl Database {
    pub(super) fn load(env: &Env<'_>, remote: bool) -> Result<Self> {
        let raw = address(env, &st::DATABASE_URL)?;
        let ca = env.raw(&st::DATABASE_CA_FILE.setting);
        let readers = address(env, &st::DATABASE_REPLICA_URLS)?;
        let Some(primary) = raw
            .as_deref()
            .filter(|s| s.starts_with("postgres://") || s.starts_with("postgresql://"))
        else {
            if remote {
                bail!(
                    "RCHAT_REMOTE needs a Postgres DATABASE_URL with sslmode=require or stronger"
                );
            }
            if readers.is_some() {
                bail!("DATABASE_REPLICA_URLS needs DATABASE_URL=postgres://...");
            }
            if ca.is_some() {
                bail!("DATABASE_CA_FILE needs a Postgres DATABASE_URL");
            }
            return Ok(Self::Local(raw.map(Secret::new)));
        };
        if let Some(file) = &ca {
            ca_file("DATABASE_CA_FILE", file)?;
        }
        let parse = |raw: &str, name| postgres(raw, name, ca.as_deref(), remote);
        let primary = Secret::new(parse(primary, "DATABASE_URL")?);
        let mut replicas = Vec::new();
        if let Some(list) = readers {
            for raw in list.split(',') {
                if replicas.len() == 16 {
                    bail!("DATABASE_REPLICA_URLS accepts at most 16 addresses");
                }
                let url = parse(raw.trim(), "DATABASE_REPLICA_URLS")?;
                if url.host().is_none() {
                    bail!("DATABASE_REPLICA_URLS expects comma-separated postgres:// addresses");
                }
                replicas.push(url);
            }
        }
        Ok(Self::Postgres {
            primary,
            replicas: Secret::new(replicas),
        })
    }

    pub(super) fn url(&self) -> Option<&str> {
        match self {
            Self::Local(path) => path.as_ref().map(|v| v.expose().as_str()),
            Self::Postgres { primary, .. } => Some(primary.expose().as_str()),
        }
    }

    pub(super) fn replicas(&self) -> &[Url] {
        match self {
            Self::Local(_) => &[],
            Self::Postgres { replicas, .. } => replicas.expose(),
        }
    }
}

fn address(env: &Env<'_>, item: &rchat_settings::Secret) -> Result<Option<String>> {
    let raw = env.required_secret(item)?;
    if raw.is_none() && env.given(&item.setting).is_some() {
        bail!(
            "{} is set but empty: give it a value or unset it",
            item.setting.env
        );
    }
    Ok(raw)
}

pub(crate) fn postgres(raw: &str, name: &str, ca: Option<&str>, remote: bool) -> Result<Url> {
    let mut url = Url::parse(raw)
        .ok()
        .filter(|u| matches!(u.scheme(), "postgres" | "postgresql") && !u.cannot_be_a_base())
        .with_context(|| format!("{name} expects a postgres:// address"))?;
    let mut mode = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "sslmode" | "ssl-mode" => {
                if mode.is_some() {
                    bail!("{name} contains more than one sslmode");
                }
                mode = Some(
                    value
                        .parse::<PgSslMode>()
                        .map_err(|_| anyhow::anyhow!("{name} has an invalid sslmode"))?,
                );
            }
            "sslrootcert" | "ssl-root-cert" | "ssl-ca" if ca.is_some() => {
                bail!("Set the CA in {name} or DATABASE_CA_FILE only once");
            }
            _ => {}
        }
    }
    if let Some(file) = ca {
        match mode {
            None => {
                url.query_pairs_mut().append_pair("sslmode", "verify-full");
                mode = Some(PgSslMode::VerifyFull);
            }
            Some(PgSslMode::VerifyFull | PgSslMode::VerifyCa) => {}
            _ => bail!("{name} needs sslmode=verify-full or verify-ca with DATABASE_CA_FILE"),
        }
        url.query_pairs_mut().append_pair("sslrootcert", file);
    }
    if remote
        && !matches!(
            mode,
            Some(PgSslMode::Require | PgSslMode::VerifyFull | PgSslMode::VerifyCa)
        )
    {
        bail!("RCHAT_REMOTE needs sslmode=require or stronger in {name}");
    }
    Ok(url)
}

pub(super) fn bus(env: &Env<'_>, remote: bool) -> Result<Option<Secret<redis::Client>>> {
    let raw = address(env, &st::REDIS_URL)?;
    let ca = env.raw(&st::REDIS_CA_FILE.setting);
    let tls = raw.as_deref().is_some_and(|s| s.starts_with("rediss://"));
    if remote && !tls {
        bail!("RCHAT_REMOTE needs a rediss:// REDIS_URL");
    }
    if ca.is_some() && !tls {
        bail!("REDIS_CA_FILE needs a rediss:// REDIS_URL");
    }
    let Some(url) = raw.as_deref() else {
        return Ok(None);
    };
    if tls && url.contains('#') {
        bail!("REDIS_URL must use verified TLS without a URL fragment");
    }
    let client = match ca {
        Some(path) => redis::Client::build_with_tls(
            url,
            redis::TlsCertificates {
                client_tls: None,
                root_cert: Some(ca_file("REDIS_CA_FILE", &path)?),
            },
        ),
        None => redis::Client::open(url),
    }
    .map_err(|_| anyhow::anyhow!("REDIS_URL is invalid"))?;
    Ok(Some(Secret::new(client)))
}

pub(crate) fn pem_file(name: &str, path: &str) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    const MAX: u64 = 4 * 1024 * 1024;
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX + 1).read_to_end(&mut bytes))
        .with_context(|| format!("Could not read {name}"))?;
    if bytes.len() as u64 > MAX {
        bail!("{name} is larger than 4 MiB");
    }
    Ok(bytes)
}

fn ca_file(name: &str, path: &str) -> Result<Vec<u8>> {
    let bytes = pem_file(name, path)?;
    let mut store = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(&bytes) {
        let cert = cert.with_context(|| format!("Invalid certificate in {name}"))?;
        store
            .add(cert)
            .with_context(|| format!("Invalid CA in {name}"))?;
    }
    if store.is_empty() {
        bail!("{name} contains no CA certificates");
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn file_backed_connection_settings_share_the_url_policy() {
        let db = crate::db::temp_db_path("secret_connection");
        let bus = crate::db::temp_db_path("secret_bus");
        std::fs::write(&db, "postgres://db/site?sslmode=require\n").unwrap();
        std::fs::write(&bus, "rediss://cache:6379\n").unwrap();
        let load = || {
            AppConfig::from_map(&[
                ("DATABASE_URL_FILE", db.to_str().unwrap()),
                ("DATABASE_REPLICA_URLS_FILE", db.to_str().unwrap()),
                ("REDIS_URL_FILE", bus.to_str().unwrap()),
                ("RCHAT_REMOTE", "true"),
            ])
        };
        let config = load().unwrap();
        assert_eq!(
            config.database_url(),
            Some("postgres://db/site?sslmode=require")
        );
        assert_eq!(config.replica_urls().len(), 1);
        std::fs::write(&bus, "redis://cache").unwrap();
        assert!(load().is_err());
        std::fs::write(&bus, " ").unwrap();
        assert!(load().is_err());
    }

    #[test]
    fn remote_requires_secure_connections_including_readers() {
        let config = |db: &str, redis: &str, replica: &str| {
            AppConfig::from_map(&[
                ("DATABASE_URL", db),
                ("REDIS_URL", redis),
                ("DATABASE_REPLICA_URLS", replica),
                ("RCHAT_REMOTE", "true"),
            ])
        };
        let db = "postgres://user:secret@db/app?sslmode=verify-full";
        let bus = "rediss://:secret@bus:6379";
        let reader = "postgres://reader/db?ssl-mode=verify-ca";
        let loaded = config(db, bus, reader).unwrap();
        assert_eq!(loaded.replica_urls()[0].as_str(), reader);
        assert!(!format!("{:?}", loaded.database).contains("secret"));
        for value in [
            "sqlite:///db",
            "postgres://db/app",
            "postgres://db/app?sslmode=prefer",
            "postgres://db/app?sslmode=require&ssl-mode=disable",
        ] {
            assert!(config(value, bus, reader).is_err());
        }
        for value in ["redis://bus", "rediss://bus/#insecure"] {
            assert!(config(db, value, reader).is_err());
        }
        let mixed = format!("{reader},postgres://user:secret@reader/app?sslmode=disable");
        let message = config(db, bus, &mixed).unwrap_err().to_string();
        assert!(message.contains("DATABASE_REPLICA_URLS") && !message.contains("secret"));
    }

    #[test]
    fn private_ca_enables_verification_without_overriding_an_explicit_mode() {
        let parse = |url| postgres(url, "DATABASE_URL", Some("/data/a+b & c.pem"), true);
        let db = parse("postgresql://db/site?application_name=jobs").unwrap();
        let pairs: std::collections::HashMap<_, _> = db.query_pairs().collect();
        assert_eq!(pairs["sslmode"], "verify-full");
        assert_eq!(pairs["sslrootcert"], "/data/a+b & c.pem");
        assert_eq!(pairs["application_name"], "jobs");
        assert!(parse("postgres://db/app?sslmode=verify-ca").is_ok());
        assert!(parse("postgres://db/app?sslmode=require").is_err());
        assert!(parse("postgres://db/app?ssl-ca=/tmp/other").is_err());
    }

    #[tokio::test]
    #[ignore = "needs RCHAT_TEST_POSTGRES_TLS and DATABASE_CA_FILE"]
    async fn postgres_tls_checks_the_server_and_uses_the_supplied_root() {
        use sqlx::Connection;
        let db = crate::config::test_env("RCHAT_TEST_POSTGRES_TLS").unwrap();
        let ca = crate::config::test_env("DATABASE_CA_FILE").unwrap();
        let url = postgres(&db, "DATABASE_URL", Some(&ca), true).unwrap();
        let mut conn = sqlx::PgConnection::connect(url.as_str()).await.unwrap();
        let tls: bool =
            sqlx::query_scalar("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert!(tls);
    }

    #[tokio::test]
    #[ignore = "needs a TLS Valkey at REDIS_URL and REDIS_CA_FILE"]
    async fn valkey_tls_connects_with_a_private_root() {
        crate::install_tls_provider();
        let client = bus(&Env::new(&crate::config::test_env), true)
            .unwrap()
            .unwrap();
        let mut conn = client
            .expose()
            .get_multiplexed_async_connection()
            .await
            .unwrap();
        let answer = redis::cmd("PING")
            .query_async::<String>(&mut conn)
            .await
            .unwrap();
        assert_eq!(answer, "PONG");
    }
}
