//! Command history stores operation identifiers and outcomes only. Paths,
//! arguments, request and response values never enter a history record.
use super::{
    LocalBook,
    local::{directory, read_private},
};
use crate::Exit;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_client::{Operation, api::OPS};
use rchat_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::Path,
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const LIMIT: usize = 4096;
const BYTES: usize = 2 * 1024 * 1024;

static OPERATIONS: LazyLock<HashMap<&str, bool>> = LazyLock::new(|| {
    OPS.iter()
        .map(|op| (op.id, op.path.starts_with("/admin/")))
        .collect()
});

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    v: u8,
    pub at: u64,
    pub operation: String,
    pub elapsed_ms: u64,
    pub exit: u8,
    pub admin: bool,
}

impl Record {
    pub fn completed(operation: &Operation, elapsed: Duration, exit: Exit) -> Self {
        Self {
            v: 1,
            at: now(),
            operation: operation.id.into(),
            elapsed_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
            exit: exit as u8,
            admin: operation.path.starts_with("/admin/"),
        }
    }

    fn valid(&self) -> bool {
        self.v == 1
            && self.exit <= Exit::Limit as u8
            && OPERATIONS.get(self.operation.as_str()) == Some(&self.admin)
            && self
                .operation
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read(path: &Path) -> Result<Vec<Record>, Exit> {
    let bytes = match read_private(path, BYTES) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Exit::Refused),
    };
    let mut rows = Vec::new();
    for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let record: Record = serde_json::from_slice(line).map_err(|_| Exit::Refused)?;
        if record.valid() {
            rows.push(record);
        }
    }
    Ok(rows)
}

fn write(path: &Path, rows: &[Record]) -> Result<(), Exit> {
    let parent = path.parent().ok_or(Exit::Error)?;
    if rows.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(Exit::Error),
        }
    } else {
        let mut tmp = NamedTempFile::new_in(parent).map_err(|_| Exit::Error)?;
        for row in rows {
            serde_json::to_writer(&mut tmp, row).map_err(|_| Exit::Error)?;
            tmp.write_all(b"\n").map_err(|_| Exit::Error)?;
        }
        if tmp.as_file().metadata().map_err(|_| Exit::Error)?.len() > BYTES as u64 {
            return Err(Exit::Limit);
        }
        tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
        tmp.persist(path).map_err(|_| Exit::Error)?;
    }
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|file| file.sync_all())
        .map_err(|_| Exit::Error)?;
    Ok(())
}

impl LocalBook {
    /// Hold the book lock for the read-modify-write. Never recreate history
    /// when an in-flight request finishes after this account signed out.
    fn history_path(&self, id: &str) -> Result<std::path::PathBuf, Exit> {
        if !self.list().iter().any(|(known, _)| known == id) {
            return Err(Exit::Missing);
        }
        let dir = self.root.join("history");
        directory(&dir)?;
        let hash = URL_SAFE_NO_PAD.encode(sha256(id.as_bytes()));
        Ok(dir.join(format!("{hash}.ndjson")))
    }

    fn update_history(
        &self,
        id: &str,
        append: Option<Record>,
        clear: Option<bool>,
    ) -> Result<Vec<Record>, Exit> {
        let path = self.history_path(id)?;
        if clear == Some(true) {
            write(&path, &[])?;
            return Ok(Vec::new());
        }
        let days: u64 = self
            .preferences()?
            .get("history.days")?
            .parse()
            .map_err(|_| Exit::Usage)?;
        if days == 0 {
            write(&path, &[])?;
            return Ok(Vec::new());
        }
        let mut rows = read(&path)?;
        let original = rows.len();
        let floor = now().saturating_sub(days * 86400);
        rows.retain(|row| row.at >= floor && (clear.is_none() || row.admin));
        let changed = original != rows.len() || append.is_some();
        if let Some(row) = append {
            if !row.valid() {
                return Err(Exit::Refused);
            }
            rows.push(row);
        }
        if changed {
            rows.drain(..rows.len().saturating_sub(LIMIT));
            write(&path, &rows)?;
        }
        Ok(rows)
    }

    pub fn record_api(&self, id: &str, row: Record) -> Result<(), Exit> {
        self.update_history(id, Some(row), None).map(|_| ())
    }

    pub fn history(&self, id: &str, include_admin: bool) -> Result<Vec<Record>, Exit> {
        let mut rows = self.update_history(id, None, None)?;
        rows.retain(|row| include_admin || !row.admin);
        Ok(rows)
    }

    pub fn clear_history(&self, id: &str, include_admin: bool) -> Result<(), Exit> {
        self.update_history(id, None, Some(include_admin))
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> (tempfile::TempDir, LocalBook) {
        let dir = tempfile::tempdir().unwrap();
        let mut book = LocalBook::open(dir.path()).unwrap();
        for username in ["alice", "bob"] {
            let local = book.login("example.test", username).unwrap();
            book.remember(&local, "site-a").unwrap();
        }
        (dir, book)
    }

    fn row(admin: bool) -> Record {
        let op = OPS
            .iter()
            .find(|op| op.path.starts_with("/admin/") == admin)
            .unwrap();
        Record::completed(op, Duration::from_millis(15), Exit::Ok)
    }

    #[test]
    fn history_is_account_bound_and_admin_is_opt_in_for_reads_and_clear() {
        let (_dir, book) = book();
        let (alice, bob) = ("alice@example.test", "bob@example.test");
        book.record_api(alice, row(false)).unwrap();
        book.record_api(alice, row(true)).unwrap();
        assert_eq!(book.history(alice, true).unwrap().len(), 2);
        assert_eq!(book.history(alice, false).unwrap().len(), 1);
        assert!(book.history(bob, true).unwrap().is_empty());
        book.clear_history(alice, false).unwrap();
        assert!(book.history(alice, false).unwrap().is_empty());
        assert!(book.history(alice, true).unwrap()[0].admin);
        book.clear_history(alice, true).unwrap();
        assert!(!book.history_path(alice).unwrap().exists());
    }

    #[test]
    fn retention_removal_and_disabled_history_drop_old_records() {
        let (_dir, mut book) = book();
        let id = "alice@example.test";
        let path = book.history_path(id).unwrap();
        let mut old = row(false);
        old.at = 1;
        book.record_api(id, old).unwrap();
        assert!(book.history(id, true).unwrap().is_empty());
        book.set_preference("history.days", Some("0")).unwrap();
        book.record_api(id, row(false)).unwrap();
        assert!(!path.exists());
        book.set_preference("history.days", Some("2")).unwrap();
        book.record_api(id, row(false)).unwrap();
        assert!(path.is_file());
        book.remove(id).unwrap();
        assert!(!path.exists());
        assert_eq!(book.record_api(id, row(false)), Err(Exit::Missing));
    }

    #[test]
    fn records_cannot_export_unrecognized_text_or_mislabel_admin_commands() {
        let (_dir, book) = book();
        let id = "alice@example.test";
        let mut entry = row(true);
        entry.admin = false;
        assert_eq!(book.record_api(id, entry.clone()), Err(Exit::Refused));
        entry.operation = "untrusted\nvalue".into();
        assert_eq!(book.record_api(id, entry), Err(Exit::Refused));
        assert!(book.history(id, true).unwrap().is_empty());
    }
}
