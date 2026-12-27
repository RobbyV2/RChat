//! Charge the net change per collection once per batch under the installation
//! lock. Checking a cap must not require reading a million existing records.

use super::{AnyConnection, ApiError, App, AppRecord, BTreeMap, Value, collection};
use axum::http::StatusCode;

const MIB: i64 = 1024 * 1024;

#[derive(Default)]
struct Delta {
    records: i64,
    bytes: i64,
}

#[derive(Default)]
pub(super) struct Usage(BTreeMap<String, Delta>);

// UTF-8 bytes of the text kept in field values. Schema keys and JSON framing
// do not count against the text limit.
fn text_bytes(value: &Value) -> i64 {
    match value {
        Value::String(text) => text.len() as i64,
        Value::Array(items) => items.iter().map(text_bytes).sum(),
        Value::Object(fields) => fields.values().map(text_bytes).sum(),
        _ => 0,
    }
}

impl Usage {
    pub(super) fn include(&mut self, row: &AppRecord, sign: i64) {
        let delta = self.0.entry(row.collection.clone()).or_default();
        delta.records += sign;
        delta.bytes += sign * text_bytes(&row.values);
    }

    pub(super) async fn apply(self, conn: &mut AnyConnection, app: &App) -> Result<(), ApiError> {
        let mut growth = 0;
        for (name, delta) in self.0 {
            if delta.records == 0 && delta.bytes == 0 {
                continue;
            }
            let coll = collection(app, &name)?;
            let records = limit(&app.definition, coll, "records", 1_000_000);
            let mib = limit(&app.definition, coll, "text_mib", 1_024);
            let (count, bytes): (i64, i64) = sqlx::query_as(
                "INSERT INTO app_record_usage(app,collection,records,text_bytes) VALUES($1,$2,$3,$4)
                 ON CONFLICT(app,collection) DO UPDATE SET
                   records=app_record_usage.records+excluded.records,
                   text_bytes=app_record_usage.text_bytes+excluded.text_bytes
                 RETURNING records,text_bytes",
            )
            .bind(app.id)
            .bind(&name)
            .bind(delta.records)
            .bind(delta.bytes)
            .fetch_one(&mut *conn)
            .await?;
            if delta.records > 0 && count > records {
                return Err(ApiError::account_limit(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "This collection has reached its record limit.",
                    "app_records_max",
                    records as u32,
                ));
            }
            if delta.bytes > 0 && bytes > mib * MIB {
                return Err(ApiError::account_limit(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "This collection has reached its text limit.",
                    "app_text_mib",
                    mib as u32,
                ));
            }
            growth += delta.bytes;
        }
        if growth > 0 {
            // SUM(bigint) is numeric on PostgreSQL. At most 64 collections.
            let total: i64 = sqlx::query_scalar(
                "SELECT CAST(SUM(text_bytes) AS BIGINT) FROM app_record_usage WHERE app=$1",
            )
            .bind(app.id)
            .fetch_one(conn)
            .await?;
            if total > 4096 * MIB {
                return Err(ApiError::account_limit(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "This app has reached its text limit.",
                    "app_text_total_mib",
                    4096,
                ));
            }
        }
        Ok(())
    }
}

fn limit(def: &Value, coll: &Value, key: &str, default: u64) -> i64 {
    [def, coll]
        .into_iter()
        .filter_map(|v| v["limits"][key].as_u64())
        .fold(default, u64::min) as i64
}
