//! First-start import from IndexedDBShim. Only the identity, contacts, rooms,
//! invitation codes, published-room list and signing watermarks move. A room's
//! history is fetched anew from its members. The old files are never opened for write.
use super::member::{invalid, write};
use crate::{IdentityStorage, blocking, local};
use futures_util::TryStreamExt;
use rchat_p2p::{
    host::Local,
    proto::bytes::{b64u, from_b64u},
    store::{Store, Table},
};
use serde_json::{Value, json};
use sqlx::{Connection, Row, SqliteConnection, sqlite::SqliteConnectOptions};
use std::{fs, path::Path};

#[cfg(test)]
mod tests;

pub(super) const FILENAME: &str = "D_rchat-p2p^13abridge.sqlite";
const MAX_ROW: usize = 32 * 1024 * 1024;

// A key path in Typeson's structured clone. Empty keys, periods and tildes
// are escaped before joining components with a period.
fn components(path: &str) -> impl Iterator<Item = String> + '_ {
    path.split('.')
        .filter(|_| !path.is_empty())
        .map(|part| match part {
            "''" => String::new(),
            _ => part
                .replace("~1", ".")
                .replace("~0", "~")
                .replace("''''", "''"),
        })
}

fn field<'a>(value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    components(path).try_fold(value, |current, key| match current {
        Value::Array(items) => items.get_mut(key.parse::<usize>().ok()?),
        Value::Object(map) => map.get_mut(&key),
        _ => None,
    })
}

fn binary(v: &Value) -> Option<Value> {
    let encoded = v["encoded"]
        .as_str()?
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_");
    let bytes = from_b64u(&encoded)?;
    let start = usize::try_from(v["byteOffset"].as_u64()?).ok()?;
    let len = usize::try_from(v["length"].as_u64()?).ok()?;
    Some(json!({"$b":b64u(bytes.get(start..start.checked_add(len)?)?)}))
}

fn revive(text: &str) -> Option<Value> {
    if text.len() > MAX_ROW {
        return None;
    }
    let mut row: Value = serde_json::from_str(&text.replace("^^", "^")).ok()?;
    let Some(mut tags) = row.as_object_mut().and_then(|map| map.remove("$types")) else {
        return Some(row);
    };
    if let Some(wrapped) = tags.get_mut("$") {
        row = row.get_mut("$")?.take();
        tags = wrapped.take();
    }
    let mut refs = vec![];
    for (path, tag) in tags.as_object()? {
        let target = field(&mut row, path)?;
        match tag.as_str()? {
            "arrayNonindexKeys" if target.is_array() => (),
            "uint8array" => *target = binary(target)?,
            "undef" | "sparseUndefined" => *target = Value::Null,
            "#" => refs.push((path, target.as_str()?.strip_prefix('#')?.to_owned())),
            _ => return None,
        }
    }
    // IDB preserves shared objects (e.g. certs[0] is the same object as cert).
    // The native record is a tree. Reject cycles and cap expansion.
    let mut left = MAX_ROW;
    for (path, other) in refs {
        if other.is_empty() || path == &other || path.starts_with(&format!("{other}.")) {
            return None;
        }
        let value = field(&mut row, &other)?;
        left = left.checked_sub(serde_json::to_vec(value).ok()?.len())?;
        let value = value.clone();
        *field(&mut row, path)? = value;
    }
    Some(row)
}

async fn snapshot(source: &Path) -> Result<(tempfile::TempDir, SqliteConnection), Local> {
    // Opening a WAL-mode database can create or update -shm even on a read-only
    // connection. Let SQLite do that beside a private copy, including any WAL
    // left by a stopped process. Never use immutable=1 to ignore that WAL.
    let source = source.to_owned();
    let (temp, path) = blocking(move || {
        let temp = tempfile::tempdir().map_err(local)?;
        let path = temp.path().join(FILENAME);
        fs::copy(&source, &path).map_err(local)?;
        let wal = source.with_file_name(format!("{FILENAME}-wal"));
        if wal.try_exists().map_err(local)? {
            fs::copy(&wal, temp.path().join(format!("{FILENAME}-wal"))).map_err(local)?;
        }
        Ok((temp, path))
    })
    .await?;
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let db = SqliteConnection::connect_with(&options)
        .await
        .map_err(local)?;
    Ok((temp, db))
}

pub(super) async fn import(target: &IdentityStorage, source: &Path) -> Result<(), Local> {
    let (_temp, mut db) = snapshot(source).await?;
    let mut batch = vec![];
    for (table, sql) in [
        (Table::Identity, "SELECT key,value FROM S_self"),
        (Table::Idents, "SELECT key,value FROM S_idents"),
        (Table::Contacts, "SELECT key,value FROM S_contacts"),
        (Table::Rooms, "SELECT key,value FROM S_rooms"),
        (Table::Codes, "SELECT key,value FROM S_codes"),
        (
            Table::Meta,
            "SELECT key,value FROM S_meta WHERE key='Ɛ-bridge_rooms' OR key LIKE 'Ɛ-chain2%' OR key LIKE 'Ɛ-summ%'",
        ),
    ] {
        let mut rows = sqlx::query(sql).fetch(&mut db);
        while let Some(record) = rows.try_next().await.map_err(local)? {
            let raw = record.try_get::<&str, _>(0).map_err(local)?;
            let key = raw
                .strip_prefix("Ɛ-")
                .ok_or_else(invalid)?
                .replace("^^", "^");
            let value = revive(record.try_get::<&str, _>(1).map_err(local)?).ok_or_else(invalid)?;
            // Only reconnect hints are needed from split legacy summaries.
            // Permissions and membership are reconstructed from verified events.
            let value = if table == Table::Meta && key.starts_with("summ\n") {
                if value["m"] != "join" {
                    continue;
                }
                json!({"devs":value["devs"]})
            } else {
                value
            };
            batch.push(write(target, table, &key, &value).await?);
            if batch.len() >= 32 {
                target.store.write(std::mem::take(&mut batch)).await?;
            }
        }
    }
    db.close().await.map_err(local)?;
    target.store.write(batch).await
}
