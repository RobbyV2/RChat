//! RChat repository v1. Only stable releases with a single, unrevoked
//! author key are eligible. Source archives and update feeds are ignored.
use super::{Exit, Package, Result, package, problem, transport};
use crate::plugin::{archive::PACKED, permissions};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use rchat_crypto::{Suite, sig::VerifyingKey};
use rchat_plugin_manifest::Permissions;
use serde::{Deserialize, de::IgnoredAny};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Index {
    rchat_repo: u32,
    serial: u64,
    generated: String,
    expires: String,
    keys: Vec<Key>,
    authors: Vec<Author>,
    plugins: Vec<Plugin>,
}

#[derive(Deserialize)]
struct Key {
    alg: String,
    #[serde(rename = "pub")]
    public: String,
    role: Option<String>,
}

#[derive(Deserialize)]
struct Author {
    id: String,
    keys: Vec<Key>,
    #[serde(default)]
    rotations: Vec<IgnoredAny>,
    #[serde(default)]
    revoked: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct Plugin {
    id: String,
    author: String,
    versions: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    min_app: String,
    api: u32,
    hooks: Vec<String>,
    permissions: Permissions,
    key: Option<String>,
    yanked: bool,
    package: Option<Archive>,
}

#[derive(Deserialize)]
struct Archive {
    url: String,
    size: usize,
    sha256: String,
}

pub(super) struct Choice {
    pub signer: String,
    pub version: String,
    pub url: Url,
    pub size: usize,
    hash: String,
    min_app: String,
    permissions: Permissions,
}

impl Choice {
    pub fn inspect(&self, id: &str, bytes: Zeroizing<Vec<u8>>) -> Result<Package> {
        if bytes.len() != self.size || package::digest(&bytes) != self.hash {
            return Err(problem(
                Exit::Refused,
                "The package size or SHA-256 differs from the signed index.",
            ));
        }
        let package = Package::inspect(bytes)?;
        package.verify(Some(&self.signer))?;
        let manifest = &package.manifest;
        if manifest.id != id
            || manifest.version != self.version
            || manifest.min_app != self.min_app
            || manifest.permissions != self.permissions
        {
            return Err(problem(
                Exit::Refused,
                "The verified manifest differs from the signed release.",
            ));
        }
        Ok(package)
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    (2..=40).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(id, "constructor" | "prototype")
}

pub(super) fn fingerprint(key: &str) -> Option<String> {
    if key.len() != 43 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(key).ok()?;
    VerifyingKey::from_raw(Suite::C1, &bytes).ok()?;
    Some(package::digest(&bytes)[..16].to_string())
}

impl Author {
    fn signer(&self) -> Option<(&str, String)> {
        let [key] = self.keys.as_slice() else {
            return None;
        };
        if key.alg != "ed25519" || !self.rotations.is_empty() || !self.revoked.is_empty() {
            return None;
        }
        Some((&key.public, fingerprint(&key.public)?))
    }
}

pub(super) struct Catalog {
    pub serial: u64,
    pub choices: BTreeMap<String, Choice>,
}

pub(super) fn verify(
    url: &Url,
    bytes: &[u8],
    signature: &[u8],
    pin: &str,
    now: Timestamp,
) -> Result<Catalog> {
    if !package::verify_index(bytes, signature, pin) {
        return Err(problem(
            Exit::Refused,
            "Could not verify the repository signature with --repo-key.",
        ));
    }
    let invalid = || {
        problem(
            Exit::Refused,
            "Invalid or unsupported RChat repository index.",
        )
    };
    let index: Index = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if index.rchat_repo != 1
        || index.serial >= 1 << 53
        || index.plugins.len() > 5_000
        || index.authors.len() > 5_000
        || !index
            .keys
            .iter()
            .any(|k| k.alg == "ed25519" && k.role.as_deref() == Some("repo") && k.public == pin)
    {
        return Err(invalid());
    }
    let generated: Timestamp = index.generated.parse().map_err(|_| invalid())?;
    let expires: Timestamp = index.expires.parse().map_err(|_| invalid())?;
    if generated > now
        || expires <= now
        || expires.as_nanosecond() - generated.as_nanosecond() > 90 * 86_400 * 1_000_000_000
    {
        return Err(problem(
            Exit::Refused,
            "The repository index is expired or has invalid dates.",
        ));
    }
    let mut authors = BTreeMap::new();
    for author in &index.authors {
        if author.id.is_empty()
            || authors
                .insert(author.id.as_str(), author.signer())
                .is_some()
        {
            return Err(invalid());
        }
    }
    let app = package::version(env!("CARGO_PKG_VERSION"))?;
    let mut ids = BTreeSet::new();
    let mut choices = BTreeMap::new();
    for plugin in index.plugins {
        if !valid_id(&plugin.id) || !ids.insert(plugin.id.clone()) || plugin.versions.len() > 50 {
            return Err(invalid());
        }
        let Some(Some((signer, fingerprint))) = authors.get(plugin.author.as_str()) else {
            continue;
        };
        let mut seen = BTreeSet::new();
        let mut best = None;
        for release in plugin.versions {
            let version = package::parse_version(&release.version).ok_or_else(invalid)?;
            if !seen.insert(version.clone()) {
                return Err(invalid());
            }
            let Some(file) = release.package else {
                continue;
            };
            let Some(key) = release.key else { continue };
            if release.yanked
                || !version.pre.is_empty()
                || release.api != 1
                || !release.hooks.is_empty()
                || permissions::refusal(&release.permissions).is_some()
                || (key != *signer && &key != fingerprint)
                || package::parse_version(&release.min_app).is_none_or(|min| min > app)
                || !(1..=PACKED).contains(&file.size)
                || file.sha256.len() != 64
                || !file
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || best.as_ref().is_some_and(|v| v >= &version)
            {
                continue;
            }
            let Some(url) = transport::package_url(url, &file.url) else {
                continue;
            };
            best = Some(version);
            choices.insert(
                plugin.id.clone(),
                Choice {
                    signer: (*signer).to_owned(),
                    version: release.version,
                    url,
                    size: file.size,
                    hash: file.sha256,
                    min_app: release.min_app,
                    permissions: release.permissions,
                },
            );
        }
    }
    Ok(Catalog {
        serial: index.serial,
        choices,
    })
}
