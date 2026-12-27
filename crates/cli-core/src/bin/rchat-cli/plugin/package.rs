use super::{Exit, Result, archive, dependencies, permissions, problem, wasm};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_crypto::{
    Suite,
    hash::sha256,
    sig::{Signature, VerifyingKey},
};
use rchat_plugin_manifest::Manifest;
use semver::Version;
use serde::Deserialize;
use serde_json::Value;
use std::fmt::Write;
use zeroize::Zeroizing;

pub(super) fn digest(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in sha256(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn canonical(bytes: &[u8]) -> Option<Value> {
    let mut value: Value = serde_json::from_slice(bytes).ok()?;
    let mut stack = vec![(&value, 0)];
    let mut budget = 16_384usize;
    while let Some((node, depth)) = stack.pop() {
        if depth > 32 {
            return None;
        }
        budget = budget.checked_sub(1)?;
        match node {
            Value::Object(map) => {
                budget = budget.checked_sub(map.len())?;
                for (key, child) in map {
                    // Package fields and filenames are ASCII, so Rust and JS agree on ordering.
                    if !key.is_ascii()
                        || matches!(key.as_str(), "constructor" | "prototype" | "__proto__")
                    {
                        return None;
                    }
                    stack.push((child, depth + 1));
                }
            }
            Value::Array(list) => stack.extend(list.iter().map(|v| (v, depth + 1))),
            Value::Number(n) if n.as_u64().is_none_or(|n| n >= 1 << 53) => return None,
            _ => {}
        }
    }
    // Reject repeated keys and alternative encodings, including with preserve_order.
    value.sort_all_objects();
    (serde_json::to_vec(&value).ok()? == bytes).then_some(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    alg: String,
    key: String,
    sig: String,
}

fn verify_signature(domain: &[u8], manifest: &[u8], raw: &[u8]) -> Option<String> {
    let signed: Signed = serde_json::from_value(canonical(raw)?).ok()?;
    if signed.alg != "ed25519" {
        return None;
    }
    let public = URL_SAFE_NO_PAD.decode(&signed.key).ok()?;
    let sig = URL_SAFE_NO_PAD.decode(&signed.sig).ok()?;
    let key = VerifyingKey::from_raw(Suite::C1, &public).ok()?;
    let signature = Signature::from_raw(Suite::C1, &sig).ok()?;
    let mut message = domain.to_vec();
    message.extend_from_slice(&sha256(manifest));
    key.verify(&message, &signature).ok()?;
    Some(signed.key)
}

pub(super) fn verify_index(bytes: &[u8], signature: &[u8], pinned: &str) -> bool {
    verify_signature(b"rchat-repo-sig-v1\n", bytes, signature).as_deref() == Some(pinned)
}

pub(super) fn parse_version(value: &str) -> Option<Version> {
    Version::parse(value)
        .ok()
        .filter(|v| value.len() <= 128 && [v.major, v.minor, v.patch].iter().all(|&n| n < 1 << 53))
}

pub(super) fn version(value: &str) -> Result<Version> {
    parse_version(value).ok_or_else(|| {
        problem(
            Exit::Refused,
            "Invalid plugin version or minimum app version.",
        )
    })
}

fn plain(value: &str) -> bool {
    value.trim() == value && super::name(value) == value
}

fn service_name(value: &str) -> bool {
    !matches!(value, "constructor" | "prototype") && !value.bytes().any(|b| b.is_ascii_uppercase())
}

fn metadata(raw: &[u8]) -> Option<Manifest> {
    let manifest = Manifest::parse(raw).ok()?;
    let doc = canonical(raw)?;
    let wasm = manifest.files.contains_key("plugin.wasm");
    if !plain(&manifest.name)
        || !plain(&manifest.license)
        || matches!(manifest.id.as_str(), "constructor" | "prototype")
        || doc["parts"]
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "worker" | "wasm"))
        || doc["permissions"]
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "required" | "optional"))
        || !matches!(
            (doc["parts"].get("wasm"), doc.get("abi"), wasm),
            (None, None, false) | (Some(_), Some(_), true)
        )
        || (wasm && (doc["parts"]["wasm"] != "plugin.wasm" || doc["abi"] != "rchat-1"))
        || manifest.settings.len() > 50
        || manifest.exports.services.len() > 64
        || manifest.settings.iter().any(|s| !service_name(&s.key))
        || manifest.exports.services.iter().any(|s| !service_name(s))
        || manifest.depends.len() > 24
        || manifest
            .depends
            .values()
            .any(|range| range.is_empty() || range.len() > 256)
        || (doc.get("hooks").is_some() && !doc["hooks"]["use"].is_array())
        || (doc.get("exports").is_some() && !doc["exports"]["services"].is_array())
    {
        return None;
    }
    Some(manifest)
}

pub(super) struct Package {
    pub bytes: Zeroizing<Vec<u8>>,
    pub manifest: Manifest,
    pub hash: String,
    pub signer: Option<String>,
    pub worker: Zeroizing<Vec<u8>>,
    pub wasm: Option<(wasm::Dispatch, Zeroizing<Vec<u8>>)>,
}

impl Package {
    pub fn inspect(bytes: Zeroizing<Vec<u8>>) -> Result<Self> {
        let entries = archive::read(&bytes).ok_or_else(|| {
            problem(
                Exit::Refused,
                "Choose a complete, bounded RChat plugin ZIP with matching entries and checksums.",
            )
        })?;
        let manifest = metadata(&entries.manifest).ok_or_else(|| {
            problem(
                Exit::Refused,
                "Invalid or unsupported isolated worker manifest.",
            )
        })?;
        if !entries.hashes.contains_key("worker.js") || manifest.files != entries.hashes {
            return Err(problem(
                Exit::Refused,
                "The package files differ from the manifest's SHA-256 list.",
            ));
        }
        let signer = entries
            .signature
            .map(|raw| {
                verify_signature(b"rchat-plugin-sig-v1\n", &entries.manifest, &raw)
                    .ok_or_else(|| problem(Exit::Refused, "Invalid plugin signature."))
            })
            .transpose()?;
        let wasm = entries
            .wasm
            .map(|data| wasm::validate(&data).map(|dispatch| (dispatch, data)))
            .transpose()?;
        for range in manifest.depends.values() {
            dependencies::requirement(range)?;
        }
        Ok(Self {
            hash: digest(&bytes),
            manifest,
            signer,
            worker: entries.worker,
            wasm,
            bytes,
        })
    }

    pub fn supported(&self) -> Result<()> {
        let manifest = &self.manifest;
        version(&manifest.version)?;
        if version(&manifest.min_app)? > version(env!("CARGO_PKG_VERSION"))? {
            return Err(problem(
                Exit::Disabled,
                "This plugin needs a newer version of RChat.",
            ));
        }
        if !manifest.hooks.use_.is_empty() {
            return Err(problem(
                Exit::Disabled,
                "This plugin uses hooks unavailable in the CLI.",
            ));
        }
        permissions::validate(&manifest.permissions)
    }

    pub fn verify(&self, expected: Option<&str>) -> Result<()> {
        let signer = self.signer.as_deref().ok_or_else(|| {
            problem(
                Exit::Refused,
                "This package is unsigned. Use plugin inspect to review its file hashes.",
            )
        })?;
        if expected.is_some_and(|key| key != signer) {
            return Err(problem(
                Exit::Refused,
                "The plugin signer does not match the selected public key.",
            ));
        }
        self.supported()
    }

    pub fn check_update(&self, previous: &Package) -> Result<()> {
        if previous.manifest.id != self.manifest.id || previous.signer != self.signer {
            return Err(problem(
                Exit::Conflict,
                "The plugin ID or signing key has changed.",
            ));
        }
        if version(&self.manifest.version)? <= version(&previous.manifest.version)? {
            return Err(problem(
                Exit::Conflict,
                "Choose a newer version of this plugin.",
            ));
        }
        Ok(())
    }
}
