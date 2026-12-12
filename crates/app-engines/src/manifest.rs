use std::collections::{BTreeMap, BTreeSet};

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, INDEX_LIMIT, document, hex, path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Upstream,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Needs {
    pub wasm: bool,
    pub workers: bool,
    pub offscreen_canvas: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Editor,
    Format,
    Viewer,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Provides {
    pub kind: String,
    pub role: Role,
    pub shape: String,
    pub label: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub text_roots: Vec<String>,
}

fn label(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && value.bytes().all(|ch| matches!(ch, 32..=126))
}

fn word(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
}

pub fn engine_id(s: &str) -> bool {
    (2..=24).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(
            s,
            "core"
                | "rchat"
                | "admin"
                | "apps"
                | "engine"
                | "engines"
                | "constructor"
                | "prototype"
        )
}

fn version(text: &str) -> Option<Version> {
    let parsed = Version::parse(text).ok()?;
    (text.len() <= 96 && parsed.build.is_empty()).then_some(parsed)
}

impl Provides {
    fn valid(&self, id: &str) -> bool {
        if !label(&self.label, 40)
            || self.files.len() > 64
            || self.text_roots.len() > 64
            || !self.files.iter().all(|ext| word(ext, 8))
            || !self.text_roots.iter().all(|root| {
                root.split('/').count() <= 4
                    && root.split('/').all(|part| {
                        !part.is_empty()
                            && part.len() <= 40
                            && part.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-')
                            })
                    })
            })
        {
            return false;
        }
        let Some((kind, major)) = self.shape.split_once('@') else {
            return false;
        };
        if kind != self.kind
            || major.starts_with('0')
            || major.len() > 3
            || major.is_empty()
            || !major.bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        match self.role {
            Role::Editor => {
                self.text_roots.is_empty()
                    && major == "1"
                    && matches!(kind, "text" | "rich" | "sheet" | "slides")
            }
            Role::Format | Role::Viewer => kind.split_once('.').is_some_and(|(owner, name)| {
                owner == id
                    && word(name, 16)
                    && (self.role != Role::Viewer || name == "view")
                    && name.as_bytes()[0].is_ascii_lowercase()
            }),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Source {
    Registry { npm: BTreeMap<String, String> },
    Vendor { submodule: String, commit: String },
}

impl Source {
    fn valid(&self, id: &str, origin: Origin) -> bool {
        match self {
            Self::Registry { npm } => {
                (1..=256).contains(&npm.len())
                    && npm.iter().all(|(name, pin)| {
                        label(name, 214)
                            && version(pin).is_some()
                            && (origin == Origin::Operator || !name.starts_with("@univerjs-pro/"))
                    })
            }
            Self::Vendor { submodule, commit } => {
                *submodule == format!("engines/{id}/vendor") && hex(commit, 40)
            }
        }
    }
}

fn licence(expression: &str, origin: Origin) -> bool {
    const ALLOWED: &[&str] = &[
        "Apache-2.0",
        "MIT",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "ISC",
        "MPL-2.0",
        "OFL-1.1",
        "Zlib",
        "0BSD",
        "Unicode-3.0",
    ];
    if !label(expression, 512) {
        return false;
    }
    let spaced = expression.replace('(', " ( ").replace(')', " ) ");
    let mut tokens = spaced.split_ascii_whitespace();
    let mut depth = 0;
    let mut operand = true;
    let mut exception = false;
    while let Some(token) = tokens.next() {
        match token {
            "(" if operand => depth += 1,
            ")" if !operand && depth > 0 => {
                depth -= 1;
                exception = false;
            }
            "AND" | "OR" if !operand => operand = true,
            "WITH" if !operand && exception && tokens.next() == Some("LLVM-exception") => {
                exception = false;
            }
            "(" | ")" | "AND" | "OR" | "WITH" => return false,
            id if operand
                && (origin == Origin::Operator || ALLOWED.contains(&id))
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-')) =>
            {
                operand = false;
                exception = true;
            }
            _ => return false,
        }
    }
    depth == 0 && !operand
}

#[derive(Deserialize)]
struct Raw {
    format: u32,
    id: String,
    name: String,
    version: String,
    licence: String,
    homepage: String,
    source: Source,
    provides: Vec<Value>,
    #[serde(default)]
    needs: Needs,
    #[serde(default)]
    assets: Vec<String>,
    #[serde(default)]
    outbound: Vec<Value>,
    #[serde(default)]
    known_issues: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Description {
    pub id: String,
    pub version: String,
    pub name: String,
    pub licence: String,
    pub provides: Vec<Provides>,
    pub needs: Needs,
    pub known_issues: Vec<String>,
}

/// All fields, even the ones this reader doesn't interpret, participate in
/// equality. Only the public subset is serializable in the instance list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    raw: Value,
    pub(crate) description: Description,
    pub(crate) version: Version,
    origin: Origin,
}

impl Manifest {
    pub fn read(id: &str, bytes: &[u8], origin: Origin) -> Result<Self, Error> {
        let value = document(bytes, INDEX_LIMIT).ok_or(Error::Manifest)?;
        Self::parse(id, value, origin)
    }

    pub(crate) fn parse(id: &str, value: Value, origin: Origin) -> Result<Self, Error> {
        let source = value.get("source").ok_or(Error::Manifest)?;
        if source.get("npm").is_some()
            && (source.get("submodule").is_some() || source.get("commit").is_some())
        {
            return Err(Error::Manifest);
        }
        let m: Raw = serde_json::from_value(value.clone()).map_err(|_| Error::Manifest)?;
        let version = version(&m.version).ok_or(Error::Manifest)?;
        let home = url::Url::parse(&m.homepage).map_err(|_| Error::Manifest)?;
        if m.format != 1
            || m.id != id
            || !engine_id(id)
            || !label(&m.name, 40)
            || !label(&m.homepage, 208)
            || !m.homepage.starts_with("https://")
            || !home.username().is_empty()
            || home.password().is_some()
            || home.host().is_none()
            || !m.outbound.is_empty()
            || !licence(&m.licence, origin)
            || !m.source.valid(id, origin)
            || m.assets.len() > 400
            || !m.assets.iter().all(|asset| path(asset, 5))
            || m.known_issues.len() > 3
            || !m.known_issues.iter().all(|issue| label(issue, 120))
            || !(1..=8).contains(&m.provides.len())
        {
            return Err(Error::Manifest);
        }
        let mut provides = Vec::new();
        let mut kinds = BTreeSet::new();
        for item in m.provides {
            match item.get("role").and_then(Value::as_str) {
                Some("editor" | "format" | "viewer") => {}
                Some(_) => continue,
                None => return Err(Error::Manifest),
            }
            let p: Provides = serde_json::from_value(item).map_err(|_| Error::Manifest)?;
            if !p.valid(id) || !kinds.insert(p.kind.clone()) {
                return Err(Error::Manifest);
            }
            provides.push(p);
        }
        if provides.is_empty() {
            return Err(Error::Manifest);
        }
        Ok(Self {
            raw: value,
            version,
            origin,
            description: Description {
                id: m.id,
                name: m.name,
                version: m.version,
                licence: m.licence,
                provides,
                needs: m.needs,
                known_issues: m.known_issues,
            },
        })
    }

    pub fn id(&self) -> &str {
        &self.description.id
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }
}
