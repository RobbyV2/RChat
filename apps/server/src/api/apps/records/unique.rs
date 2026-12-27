//! Index the final versions of a batch. Deletions release their keys through
//! the foreign key. Remove all other superseded keys before claiming new ones.

use super::{AnyConnection, ApiError, App, AppRecord, Value, collection};
use axum::http::StatusCode;

fn fingerprint(row: &AppRecord, index: &Value) -> Result<String, ApiError> {
    let invalid = || ApiError::invalid("Invalid unique index.", "indexes");
    let keys = index["keys"]
        .as_array()
        .filter(|v| (1..=3).contains(&v.len()))
        .ok_or_else(invalid)?;
    let mut tuple = Vec::with_capacity(keys.len());
    for key in keys {
        let key = key.as_str().ok_or_else(invalid)?;
        let value = match key.strip_prefix('-').unwrap_or(key) {
            "id" => Value::from(row.id.as_str()),
            "author" => Value::from(row.author.as_str()),
            "created" => row.created_at.into(),
            "updated" => row.updated_at.into(),
            "version" => row.version.into(),
            field => match &row.values[field] {
                // Rule equality treats 1 and 1.0, and both signs of zero, as equal.
                Value::Number(n) => {
                    let n = n.as_f64().ok_or_else(invalid)?;
                    Value::from(if n == 0.0 { 0.0 } else { n })
                }
                v @ (Value::String(_) | Value::Null | Value::Bool(_)) => v.clone(),
                _ => return Err(invalid()),
            },
        };
        tuple.push(value);
    }
    // Hash the full tuple. This also bounds the PostgreSQL index entry for
    // multi-column keys containing long UTF-8 choice labels.
    let bytes = serde_json::to_vec(&tuple).map_err(ApiError::internal)?;
    Ok(hex::encode(rchat_crypto::hash::sha256(&bytes)))
}

pub(super) async fn refresh(
    conn: &mut AnyConnection,
    app: &App,
    rows: &[(usize, AppRecord)],
) -> Result<(), ApiError> {
    let mut release = Vec::new();
    let mut pending = Vec::new();
    for (_, row) in rows {
        let coll = collection(app, &row.collection)?;
        let before = pending.len();
        for index in coll["indexes"].as_array().into_iter().flatten() {
            if index["unique"] == true {
                pending.push((row, index));
            }
        }
        if row.version > 1 && pending.len() > before {
            release.push(row.id.as_str());
        }
    }
    for id in release {
        sqlx::query("DELETE FROM app_record_unique WHERE app=$1 AND rec=$2")
            .bind(app.id)
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    for (row, index) in pending {
        let name = index["name"]
            .as_str()
            .ok_or_else(|| ApiError::invalid("Missing index name.", "indexes"))?;
        let result = sqlx::query(
            "INSERT INTO app_record_unique(app,collection,index_name,key_hash,rec)
             VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(app.id)
        .bind(&row.collection)
        .bind(name)
        .bind(fingerprint(row, index)?)
        .bind(&row.id)
        .execute(&mut *conn)
        .await?;
        if result.rows_affected() != 1 {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "That already exists.",
            ));
        }
    }
    Ok(())
}
