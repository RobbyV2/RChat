use super::{AppConfig, CliOverrides, process_env};
use crate::api::controls::{Control, ROWS_SQL};
use crate::env_file::Sources;
use rchat_settings::{Env, Kind, Preset, Scope, Setting, items as st};
use serde::Serialize;
use sqlx::Row;
use std::collections::HashMap;

#[derive(Debug, clap::Subcommand)]
pub enum ConfigCommand {
    /// Describe a setting, its default and allowed values without loading the configuration.
    Explain { name: String },
}

pub fn explain(name: &str) -> anyhow::Result<String> {
    let setting = rchat_settings::by_env(&name.to_ascii_uppercase())
        .ok_or_else(|| anyhow::anyhow!("Unknown setting"))?;
    let registry: serde_json::Value = serde_json::from_str(&rchat_settings::json())?;
    let entry = registry["settings"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["env"] == setting.env))
        .ok_or_else(|| anyhow::anyhow!("Missing registry entry"))?;
    let mut output = entry.clone();
    output["description"] = rchat_settings::doc(setting).join(" ").into();
    Ok(serde_json::to_string_pretty(&output)?)
}

#[derive(Serialize, Debug)]
struct RowValue {
    name: String,
    value: Option<String>,
    source: &'static str,
}

type Values = HashMap<String, String>;

async fn stored(conn: &mut sqlx::AnyConnection, sqlite: bool) -> anyhow::Result<Values> {
    let exists = if sqlite {
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'"
    } else {
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema=current_schema() AND table_name='settings'"
    };
    let mut values = Values::new();
    let count: i64 = sqlx::query_scalar(exists).fetch_one(&mut *conn).await?;
    if count > 0 {
        for row in sqlx::query(sqlx::AssertSqlSafe(ROWS_SQL.as_str()))
            .fetch_all(conn)
            .await?
        {
            values.insert(row.try_get(0)?, row.try_get(1)?);
        }
    }
    Ok(values)
}

fn preset(setting: &Setting) -> Option<String> {
    match setting.default {
        Preset::On => Some("on".into()),
        Preset::Off => Some("off".into()),
        Preset::Number(n) => Some(n.to_string()),
        Preset::Picked(rule) | Preset::Text(rule) => Some(rule.into()),
        Preset::Unset => None,
    }
}

fn rows(
    config: &AppConfig,
    cli: &CliOverrides,
    sources: &Sources,
    env: &Env<'_>,
    stored: &Values,
) -> Vec<RowValue> {
    let flags = [
        (st::HOST.env(), cli.host.clone()),
        (st::SERVER_PORT.env(), cli.port.map(|n| n.to_string())),
        (st::APP_MODE.env(), cli.mode.clone()),
        (st::RCHAT_ROLES.env(), cli.roles.clone()),
    ];
    let limits: HashMap<_, _> = config
        .limits
        .rows()
        .into_iter()
        .filter_map(|(s, value)| value.map(|n| (s.env, n)))
        .collect();
    let mut rows = Vec::new();
    let mut add = |setting: &Setting, provider: Option<&str>| {
        let name = match provider {
            Some(id) => rchat_settings::provider_env(setting, id),
            None => setting.env.to_owned(),
        };
        let reported = env.reported(setting, provider);
        let mut row = RowValue {
            name,
            value: None,
            source: "default",
        };
        if let Some((key, value)) = reported {
            row.source = sources.of(&key);
            row.value = Some(value);
        } else if setting.kind != Kind::Secret {
            row.value = preset(setting);
        }
        if setting.kind != Kind::Secret {
            if let Some(control) = Control::by_env(setting.env) {
                if let Some(value) = control.read(stored) {
                    row.source = "stored";
                    row.value = Some(control.shown(&value));
                } else if let Some(value) = config.controls.value(control.key) {
                    row.value = Some(control.shown(value));
                }
            } else if let Some(value) = limits.get(setting.env) {
                row.value = Some(value.to_string());
            }
            if let Some((_, Some(value))) = flags.iter().find(|(key, _)| *key == setting.env) {
                row.source = "flag";
                row.value = Some(value.clone());
            }
        }
        rows.push(row);
    };
    for setting in rchat_settings::ALL {
        if setting.scope == Scope::Provider && !config.sso.providers.is_empty() {
            for provider in &config.sso.providers {
                add(setting, Some(&provider.id));
            }
        } else {
            add(setting, None);
        }
    }
    rows
}

fn format_rows(values: &[RowValue], json: bool) -> anyhow::Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(values)?);
    }
    Ok(values
        .iter()
        .map(|row| {
            let value = row
                .value
                .as_deref()
                .map(|s| s.escape_debug().to_string())
                .unwrap_or_else(|| "(unset)".into());
            format!("{}={} ({})", row.name, value, row.source)
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

pub async fn show(cli: &CliOverrides, json: bool) -> anyhow::Result<String> {
    let sources = Sources::load()?;
    let config =
        AppConfig::load(cli).map_err(|_| anyhow::anyhow!("The server configuration is invalid"))?;
    let values = crate::db::cli::snapshot(&config, async |conn, sqlite| stored(conn, sqlite).await)
        .await
        .map_err(|_| anyhow::anyhow!("Could not read stored settings"))?
        .unwrap_or_default();
    format_rows(
        &rows(&config, cli, &sources, &Env::new(&process_env), &values),
        json,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_reported_by_source_and_secrets_never_reach_either_output() {
        let config = AppConfig::from_map(&[("AUTH_REGISTRATION", "closed")]).unwrap();
        let cli = CliOverrides {
            host: None,
            port: Some(4242),
            roles: None,
            mode: None,
        };
        let env = Env::new(&|name| match name {
            "AUTH_REGISTRATION" => Some("closed".into()),
            "HOST" => Some("127.0.0.2".into()),
            "DATABASE_URL" => Some("never-print-this".into()),
            "S3_SECRET_KEY_FILE" => Some("no-such-file".into()),
            _ => None,
        });
        let sources = Sources::default();
        let stored = Values::from([("registration".into(), "sso".into())]);
        let values = rows(&config, &cli, &sources, &env, &stored);
        assert_eq!(values.len(), rchat_settings::ALL.len());
        let result = |name: &str| {
            let r = values.iter().find(|r| r.name == name).unwrap();
            (r.value.as_deref(), r.source)
        };
        assert_eq!(result("SERVER_PORT"), (Some("4242"), "flag"));
        assert_eq!(result("HOST"), (Some("127.0.0.2"), "env"));
        assert_eq!(result("AUTH_REGISTRATION"), (Some("sso"), "stored"));
        assert_eq!(result("APP_MODE").1, "default");
        assert_eq!(result("DATABASE_URL"), (Some("[redacted]"), "env"));
        assert_eq!(result("S3_SECRET_KEY"), (Some("[redacted]"), "env"));
        for json in [false, true] {
            assert!(
                !format_rows(&values, json)
                    .unwrap()
                    .contains("never-print-this")
            );
        }
        let info: serde_json::Value =
            serde_json::from_str(&explain("server_port").unwrap()).unwrap();
        assert_eq!(info["max"], 65535);
        assert!(explain("not_registered").is_err());
    }

    #[tokio::test]
    async fn reads_live_values_from_the_database() {
        for (state, db) in crate::api::test_util::each_db("reported_config").await {
            crate::api::test_util::site_sets(&state, serde_json::json!({"registration":"closed"}))
                .await;
            let mut conn = state.db.acquire().await.unwrap();
            let sqlite = conn.backend_name() == "SQLite";
            let values = stored(&mut conn, sqlite).await.unwrap();
            assert_eq!(values["registration"], "closed");
            drop(conn);
            db.done(state).await;
        }
    }
}
