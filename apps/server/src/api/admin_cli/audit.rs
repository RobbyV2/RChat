use crate::api::{grants::record::AuditMask, instance_audit::Entry};
use crate::config::AppConfig;
use crate::db::cli::snapshot;
use crate::stored::Fields;
use chrono::{DateTime, NaiveDate};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};
use std::io::Write;

#[derive(Debug, clap::Subcommand)]
pub enum AuditCommand {
    /// Write the instance and server audit logs as JSON lines.
    Export {
        /// Start at this UTC date, RFC 3339 time or Unix second, inclusive.
        #[arg(long, value_parser = instant)]
        since: i64,
        /// Stop before this UTC date, RFC 3339 time or Unix second.
        #[arg(long, value_parser = instant)]
        until: i64,
        /// Export only this server's entries.
        #[arg(long)]
        server: Option<String>,
    },
}

fn instant(value: &str) -> Result<i64, &'static str> {
    if let Ok(n) = value.parse::<i64>() {
        return Ok(n);
    }
    if let Ok(day) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Ok(day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp());
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(value)
        && time.timestamp_subsec_nanos() == 0
    {
        return Ok(time.timestamp());
    }
    Err("Use YYYY-MM-DD, a whole second with a time zone or Unix seconds")
}

pub async fn run(
    config: &AppConfig,
    command: AuditCommand,
    mut out: impl Write,
) -> anyhow::Result<()> {
    let AuditCommand::Export {
        since,
        until,
        server,
    } = command;
    anyhow::ensure!(since < until, "--until must come after --since");
    snapshot(config, async |conn, _| {
        export(conn, since, until, server.as_deref(), &mut out).await
    })
    .await?
    .ok_or_else(|| anyhow::anyhow!("No database to export"))?;
    out.flush()?;
    Ok(())
}

async fn export(
    conn: &mut AnyConnection,
    since: i64,
    until: i64,
    server: Option<&str>,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let mask = AuditMask::load(conn).await?;
    if let Some(name) = server {
        let found: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM servers WHERE name=$1")
            .bind(name)
            .fetch_one(&mut *conn)
            .await?;
        anyhow::ensure!(found == 1, "Server not found");
    }
    let mut rows = sqlx::query(
        "SELECT id, at, actor, action, target, detail, CAST(NULL AS TEXT) AS server,
                CAST(NULL AS TEXT) AS target_kind, CAST(NULL AS BIGINT) AS target_id
         FROM instance_audit WHERE at >= $1 AND at < $2 AND CAST($3 AS TEXT) IS NULL
         UNION ALL
         SELECT id, created_at, CASE WHEN staff <> 0 THEN NULL ELSE actor END,
                action, CASE WHEN target_staff <> 0 THEN NULL ELSE target_name END, details,
                server, target_kind, target_id
         FROM audit_log WHERE created_at >= $1 AND created_at < $2 AND (CAST($3 AS TEXT) IS NULL OR server=$3)
         ORDER BY 2, 1, 7",
    ).bind(since).bind(until).bind(server).fetch(conn);
    while let Some(row) = rows.try_next().await? {
        let server: Option<String> = row.try_get(6)?;
        let mut actor: Option<String> = row.try_get(2)?;
        let mut detail = Fields::or_empty(&row.try_get::<String, _>(5)?).into_value();
        if server.is_some() {
            detail = json!({"actor":actor.take(), "fields":detail});
        }
        let mut entry = Entry {
            id: row.try_get(0)?,
            at: row.try_get(1)?,
            actor,
            action: row.try_get(3)?,
            target: row.try_get(4)?,
            detail,
        };
        if !mask.apply("", &mut entry) {
            continue;
        }
        let mut object = serde_json::to_value(&entry)?;
        if let Some(name) = server {
            object["server"] = Value::String(name);
            object["actor"] = entry.detail["actor"].take();
            object["detail"] = entry.detail["fields"].take();
            object["target_kind"] = json!(row.try_get::<Option<String>, _>(7)?);
            object["target_id"] = json!(row.try_get::<Option<i64>, _>(8)?);
        }
        serde_json::to_writer(&mut *out, &object)?;
        writeln!(out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::each_db;

    #[test]
    fn date_bounds_are_whole_seconds() {
        assert_eq!(instant("2026-01-01"), instant("2026-01-01T02:00:00+02:00"));
        assert_eq!(instant("1970-01-02"), Ok(86400));
        assert_eq!(instant("26"), Ok(26));
        for bad in ["", "today", "2026-02-29", "2026-05-04T15:03:23.555Z"] {
            assert!(instant(bad).is_err());
        }
    }

    #[tokio::test]
    async fn export_uses_half_open_dates_and_masks_both_logs() {
        for (state, db) in each_db("audit_export").await {
            crate::db::NewUser::plain("olive")
                .admin(true)
                .add(&state.db)
                .await;
            let mut conn = state.db.acquire().await.unwrap();
            for t in [9, 10, 11, 12] {
                crate::api::instance_audit::record_in(
                    &mut conn,
                    "olive",
                    "user.reset",
                    Some("olive"),
                    json!({"nested":["by olive"]}),
                    t,
                )
                .await
                .unwrap();
            }
            for actor in ["olive", "dana"] {
                sqlx::query("INSERT INTO audit_log (server, actor, action, target_name, details, created_at) VALUES('rchat',$1,'kick','olive',$2,11)")
                    .bind(actor).bind(json!({"reason":"by olive"}).to_string()).execute(&mut *conn).await.unwrap();
            }
            for server in [None, Some("rchat")] {
                let mut out = vec![];
                export(&mut conn, 10, 12, server, &mut out).await.unwrap();
                let text = String::from_utf8(out).unwrap();
                assert!(!text.contains("olive"));
                let rows: Vec<Value> = text
                    .lines()
                    .map(|s| serde_json::from_str(s).unwrap())
                    .collect();
                assert_eq!(rows.len(), if server.is_some() { 2 } else { 4 });
                assert_eq!(rows.iter().filter(|row| row["actor"] == "dana").count(), 1);
                assert_eq!(
                    rows.iter().filter(|row| row["at"] == 10).count(),
                    usize::from(server.is_none())
                );
                assert!(
                    rows.iter()
                        .all(|row| matches!(row["at"].as_i64(), Some(10 | 11)))
                );
                assert_eq!(
                    rows.iter().filter(|row| row["server"] == "rchat").count(),
                    2
                );
            }
            drop(conn);
            db.done(state).await;
        }
    }
}
