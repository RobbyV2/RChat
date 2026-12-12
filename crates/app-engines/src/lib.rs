//! Immutable engine packages. Startup checks the complete contents. A public
//! request only looks up bytes already held by the server.
#![forbid(unsafe_code)]

mod catalog;
mod manifest;

pub use catalog::{
    ANNOUNCEMENT_MAX_AGE, Announcement, Catalog, Engine, Listing, Problem, READY_AFTER,
};
pub use manifest::{Description, Manifest, Needs, Origin, Provides, Role, engine_id};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const INDEX_LIMIT: usize = 256 * 1024;
pub const FILE_LIMIT: usize = 48 * 1024 * 1024;
pub const TOTAL_LIMIT: usize = 128 * 1024 * 1024;
pub const FILE_COUNT: usize = 400;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Manifest,
    Index,
    Limit,
    File,
    Duplicate,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Manifest => "The engine manifest is invalid.",
            Self::Index => "The editor package index is invalid.",
            Self::Limit => "The editor package is too large.",
            Self::File => "Its files don't match their index. Build the image again.",
            Self::Duplicate => "An editor is listed twice.",
        }
    }
}

fn safe(key: &str) -> bool {
    !matches!(key, "constructor" | "prototype" | "__proto__")
}

fn path(value: &str, components: usize) -> bool {
    value.len() < 65 * components
        && value.split('/').count() <= components
        && value.split('/').all(|s| {
            safe(s)
                && !matches!(s, "" | "." | "..")
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// Match the bounded client reader. Restrict keys to ASCII so Rust and
// JavaScript agree on sort order even with preserve_order enabled.
fn document(bytes: &[u8], limit: usize) -> Option<Value> {
    if bytes.len() > limit {
        return None;
    }
    let mut value: Value = serde_json::from_slice(bytes).ok()?;
    let mut quoted = false;
    let mut escaped = false;
    let mut properties = 0usize;
    for &b in bytes {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b':' if !quoted => properties += 1,
            _ => {}
        }
    }
    let mut remaining = 16_384usize;
    let mut stack = vec![(&value, 0)];
    while let Some((value, depth)) = stack.pop() {
        if depth > 32 {
            return None;
        }
        remaining = remaining.checked_sub(1)?;
        match value {
            Value::Object(fields) => {
                // Deserializing a duplicate key reduces the property count.
                properties = properties.checked_sub(fields.len())?;
                remaining = remaining.checked_sub(fields.len())?;
                for (key, child) in fields {
                    if !safe(key) || !key.is_ascii() {
                        return None;
                    }
                    stack.push((child, depth + 1));
                }
            }
            Value::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
            Value::Number(n) if !n.as_i64().is_some_and(|v| v.unsigned_abs() < 1 << 53) => {
                return None;
            }
            _ => {}
        }
    }
    value.sort_all_objects();
    (properties == 0).then_some(value)
}

#[derive(Deserialize)]
struct File {
    #[serde(rename = "type")]
    mime: String,
    bytes: usize,
    sha256: String,
}

#[derive(Deserialize)]
struct Index {
    format: u32,
    id: String,
    version: String,
    entry: String,
    workers: Vec<String>,
    polyfills: Vec<String>,
    files: BTreeMap<String, File>,
    manifest: Value,
}

const JS: &str = "text/javascript";
const MIME: &[&str] = &[
    JS,
    "application/wasm",
    "text/css",
    "font/woff2",
    "font/woff",
    "font/ttf",
    "font/otf",
    "image/png",
    "image/svg+xml",
    "application/json",
];

#[derive(Debug, Clone)]
pub struct PublicFile {
    mime: &'static str,
    body: Arc<[u8]>,
}

impl PublicFile {
    pub fn bytes(&self) -> Arc<[u8]> {
        self.body.clone()
    }

    pub fn headers(&self) -> [(&'static str, &'static str); 6] {
        [
            ("content-type", self.mime),
            ("cache-control", "public, max-age=31536000, immutable"),
            ("access-control-allow-origin", "*"),
            ("x-content-type-options", "nosniff"),
            ("cross-origin-resource-policy", "cross-origin"),
            // Direct navigation to an SVG must not run scripts on the site.
            ("content-security-policy", "sandbox; default-src 'none'"),
        ]
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub hash: String,
    pub bytes: usize,
    pub files: usize,
}

#[derive(Debug)]
pub struct Package {
    manifest: Manifest,
    summary: Summary,
    files: BTreeMap<String, PublicFile>,
}

impl Package {
    /// The image reader supplies only regular files from the package root,
    /// bounded by the given length. It is called once per declared file, after
    /// the complete index, script entry points and aggregate budget are valid.
    pub fn verify(
        id: &str,
        expected: &str,
        origin: Origin,
        bytes: Arc<[u8]>,
        mut read: impl FnMut(&str, usize) -> Option<Arc<[u8]>>,
    ) -> Result<Self, Error> {
        if !engine_id(id)
            || !hex(expected, 64)
            || bytes.len() > INDEX_LIMIT
            || hash(&bytes) != expected
        {
            return Err(Error::Index);
        }
        let value = document(&bytes, INDEX_LIMIT).ok_or(Error::Index)?;
        if serde_json::to_vec(&value).map_err(|_| Error::Index)? != bytes.as_ref() {
            return Err(Error::Index);
        }
        let index: Index = serde_json::from_value(value).map_err(|_| Error::Index)?;
        let manifest = Manifest::parse(id, index.manifest, origin)?;
        if index.format != 1
            || index.id != id
            || index.version != manifest.description.version
            || index.files.is_empty()
            || index.files.len() > FILE_COUNT
            || index.workers.len() >= index.files.len()
            || index.polyfills.len() > 1
            || index.polyfills.iter().any(|p| p != "secure-context")
        {
            return Err(Error::Index);
        }
        let mut entries = BTreeSet::new();
        for name in std::iter::once(&index.entry).chain(&index.workers) {
            if !entries.insert(name) || !index.files.get(name).is_some_and(|f| f.mime == JS) {
                return Err(Error::Index);
            }
        }
        let mut total = 0;
        for (name, file) in &index.files {
            if file.bytes > FILE_LIMIT || file.bytes > TOTAL_LIMIT - total {
                return Err(Error::Limit);
            }
            if name == "package.json"
                || !path(name, 6)
                || !hex(&file.sha256, 64)
                || !MIME.contains(&file.mime.as_str())
            {
                return Err(Error::Index);
            }
            total += file.bytes;
        }
        if total == 0 {
            return Err(Error::File);
        }
        let summary = Summary {
            hash: expected.into(),
            bytes: total,
            files: index.files.len(),
        };
        let mut files = BTreeMap::new();
        for (name, file) in index.files {
            let body = read(&name, file.bytes).ok_or(Error::File)?;
            if body.len() != file.bytes || hash(&body) != file.sha256 {
                return Err(Error::File);
            }
            let mime = MIME
                .iter()
                .copied()
                .find(|mime| *mime == file.mime)
                .ok_or(Error::Index)?;
            files.insert(name, PublicFile { mime, body });
        }
        files.insert(
            "package.json".into(),
            PublicFile {
                mime: "application/json",
                body: bytes,
            },
        );
        Ok(Self {
            manifest,
            summary,
            files,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn summary(&self) -> &Summary {
        &self.summary
    }
}

#[cfg(test)]
mod tests;
