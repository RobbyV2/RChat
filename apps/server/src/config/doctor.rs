use super::{AppConfig, CliOverrides};
use crate::crypt::ring::Ring;
use crate::db::cli::{self, DbCommand};
use serde::Serialize;
use std::path::Path;
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};
use tokio::time::timeout;

#[derive(Debug, Serialize)]
struct Check {
    name: &'static str,
    ok: bool,
    message: String,
}

fn check(name: &'static str, result: Result<String, &'static str>) -> Check {
    Check {
        name,
        ok: result.is_ok(),
        message: result.unwrap_or_else(str::to_owned),
    }
}

fn https(address: Option<&str>) -> Result<String, &'static str> {
    let valid = address
        .and_then(|text| url::Url::parse(text).ok())
        .is_some_and(|url| {
            url.scheme() == "https"
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        });
    if valid {
        Ok("HTTPS".into())
    } else {
        Err("Set PUBLIC_URL to the public HTTPS address of this instance.")
    }
}

fn space(bytes: Option<u64>) -> Result<String, &'static str> {
    match bytes {
        Some(0) => Err("Free space on the data volume."),
        Some(n) => Ok(format!("{n} bytes available")),
        None => Err("Check that the data folder exists and its volume is accessible."),
    }
}

fn free_disk(dir: &Path) -> Option<u64> {
    let path = dir.canonicalize().ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .map(|disk| disk.available_space())
}

async fn ports(config: &AppConfig) -> Result<String, &'static str> {
    let _listener = TcpListener::bind(config.addr())
        .await
        .map_err(|_| "Stop the running server or check HOST and SERVER_PORT.")?;
    let _relay = match config.relay().map_err(|_| "Check the relay settings.")? {
        Some(relay) => Some(
            UdpSocket::bind(relay.bind)
                .await
                .map_err(|_| "Free RELAY_PORT or choose a different UDP port.")?,
        ),
        None => None,
    };
    if let Some(sfu) = config
        .sfu()
        .map_err(|_| "Check the media server settings.")?
    {
        UdpSocket::bind(sfu.bind)
            .await
            .map_err(|_| "Free SFU_PORT or choose a different UDP port.")?;
    }
    Ok("The configured listeners can bind locally.".into())
}

async fn bucket(config: &AppConfig) -> Result<String, &'static str> {
    let failure = "Check the S3 credentials and web identity settings.";
    let default = config.s3().await.map_err(|_| failure)?;
    let named = config.open_named_stores().await.map_err(|_| failure)?;
    if default.is_none() && named.is_empty() {
        return Ok("S3 is off.".into());
    }
    for store in default.iter().chain(named.values()) {
        let response = store
            .current()
            .list_page("media/".into(), None, None, None, Some(1))
            .await;
        if !matches!(response, Ok((_, 200..=299))) {
            return Err("Check the S3 endpoint, bucket and permission to list media objects.");
        }
    }
    Ok(if named.is_empty() {
        "The S3 bucket answered.".into()
    } else {
        format!(
            "All S3 buckets answered, including {} named stores.",
            named.len()
        )
    })
}

async fn database(config: &AppConfig) -> Result<String, &'static str> {
    match cli::execute(config, DbCommand::Migrate { check: true }).await {
        Ok((_, 0)) => Ok(format!("Schema {} is current.", crate::db::SCHEMA_VERSION)),
        Ok(_) => Err("Run server db migrate before starting the server."),
        Err(_) => Err("Check DATABASE_URL, database access and server db status."),
    }
}

fn keys(config: &AppConfig) -> Result<String, &'static str> {
    match Ring::load(&config.encryption, config.database_url()) {
        Ok(ring) if ring.ready() => Ok("Root keys or a key service are configured.".into()),
        Ok(_) => Err("No root keys are loaded. Check server keys status and the key file."),
        Err(_) => Err("Check ENCRYPTION_KEYS, the key file and key service configuration."),
    }
}

async fn diagnose(config: anyhow::Result<AppConfig>) -> Vec<Check> {
    let config = match config {
        Ok(config) => config,
        Err(error) => {
            let mut message =
                "Check the server settings in the environment and env files.".to_string();
            if let Some((key, _)) = error.to_string().split_once(':')
                && let Some(setting) = rchat_settings::by_env(key)
            {
                message = format!(
                    "Check {} with server config explain {}.",
                    setting.env, setting.env
                );
            }
            return vec![Check {
                name: "configuration",
                ok: false,
                message,
            }];
        }
    };
    let dir = crate::db::sqlite_file(config.database_url());
    let path = dir
        .as_deref()
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut checks = vec![
        check("configuration", Ok("Settings are valid.".into())),
        check("public_url", https(config.public_url.as_deref())),
        check("disk", space(free_disk(path))),
        check("keys", keys(&config)),
    ];
    if let Some(files) = &config.tls {
        checks.push(check(
            "tls",
            files
                .open()
                .await
                .map(|_| "Certificate and key loaded.".into())
                .map_err(|_| "Check TLS_CERT_FILE and TLS_KEY_FILE."),
        ));
    }
    let limit = Duration::from_secs(8);
    let (db, binding, storage) = tokio::join!(
        timeout(limit, database(&config)),
        timeout(limit, ports(&config)),
        timeout(limit, bucket(&config))
    );
    checks.push(check(
        "database",
        db.unwrap_or(Err(
            "The database timed out. Check DATABASE_URL and connectivity.",
        )),
    ));
    checks.push(check(
        "ports",
        binding.unwrap_or(Err("Binding timed out. Check HOST.")),
    ));
    checks.push(check(
        "storage",
        storage.unwrap_or(Err("S3 timed out. Check S3_ENDPOINT and connectivity.")),
    ));
    checks
}

pub async fn report(cli: &CliOverrides, json: bool) -> anyhow::Result<(String, u8)> {
    let config = crate::env_file::Sources::load().and_then(|_| AppConfig::load(cli));
    let checks = diagnose(config).await;
    let code = u8::from(checks.iter().any(|check| !check.ok));
    let text = if json {
        serde_json::to_string_pretty(&checks)?
    } else {
        checks
            .into_iter()
            .map(|check| {
                format!(
                    "{} {}: {}",
                    if check.ok { "OK" } else { "FAIL" },
                    check.name,
                    check.message
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok((text, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalid_settings_produce_a_fix_without_echoing_the_value() {
        let report = diagnose(AppConfig::from_map(&[("SERVER_PORT", "sensitive-value")])).await;
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("sensitive-value"));
        assert!(!report[0].ok);
        assert!(report[0].message.contains("SERVER_PORT"));
    }

    #[tokio::test]
    async fn checks_local_resources_without_contacting_the_public_address() {
        for url in [None, Some("http://example.invalid"), Some("not a URL")] {
            assert!(https(url).is_err());
        }
        assert!(https(Some("https://example.invalid")).is_ok());
        assert!(space(None).is_err());
        assert!(space(Some(0)).is_err());
        assert!(space(Some(1)).is_ok());
        let mut config = AppConfig::from_map(&[("SERVER_PORT", "0")]).unwrap();
        assert!(ports(&config).await.is_ok());
        let held = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        config.server_port = held.local_addr().unwrap().port();
        assert!(ports(&config).await.is_err());
        assert!(bucket(&config).await.is_ok());
    }
}
