use serde::Deserialize;
use std::collections::HashSet;

const MAX_ID: usize = 40;
const MAX_NAME: usize = 40;
const MAX_VERSION: usize = 128;
const MAX_LICENSE: usize = 128;
const MAX_PERMISSION: usize = 260;
const MAX_LIST: usize = 128;
const MAX_FILES: usize = 200;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub min_app: String,
    pub api: u32,
    pub license: String,
    pub permissions: Permissions,
    pub parts: Parts,
    #[serde(default)]
    pub hooks: Hooks,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub depends: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub exports: Exports,
    pub files: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Permissions {
    pub required: Vec<String>,
    pub optional: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Parts {
    pub worker: String,
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Hooks {
    #[serde(default, rename = "use")]
    pub use_: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Setting {
    pub key: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Exports {
    #[serde(default)]
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    InvalidJson,
    InvalidField(&'static str),
    UnsupportedApi,
    PagePart,
    Duplicate(&'static str),
    InvalidDependency,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|_| ManifestError::InvalidJson)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if !valid_id(&self.id, MAX_ID) {
            return Err(ManifestError::InvalidField("id"));
        }
        if !plain_label(&self.name, MAX_NAME)
            || !valid_version(&self.version)
            || !valid_version(&self.min_app)
            || self.license.len() > MAX_LICENSE
            || self.license.is_empty()
        {
            return Err(ManifestError::InvalidField("metadata"));
        }
        if self.api != 1 {
            return Err(ManifestError::UnsupportedApi);
        }
        if self.parts.worker != "worker.js" || self.parts.page.is_some() {
            return Err(ManifestError::PagePart);
        }
        validate_permissions(&self.permissions)?;
        validate_names(&self.hooks.use_, "hooks")?;
        validate_names(&self.exports.services, "services")?;
        let setting_keys = self
            .settings
            .iter()
            .map(|setting| setting.key.as_str())
            .collect::<Vec<_>>();
        validate_names(&setting_keys, "settings")?;
        if self
            .depends
            .keys()
            .any(|id| !valid_id(id, MAX_ID) || id == &self.id)
        {
            return Err(ManifestError::InvalidDependency);
        }
        if self.files.is_empty() || self.files.len() > MAX_FILES {
            return Err(ManifestError::InvalidField("files"));
        }
        if self
            .files
            .keys()
            .any(|name| name.is_empty() || name.contains('\0'))
            || self.files.values().any(|hash| !valid_sha256(hash))
        {
            return Err(ManifestError::InvalidField("files"));
        }
        Ok(())
    }
}

fn validate_permissions(permissions: &Permissions) -> Result<(), ManifestError> {
    if permissions.required.len() > MAX_LIST || permissions.optional.len() > MAX_LIST {
        return Err(ManifestError::InvalidField("permissions"));
    }
    let mut seen = HashSet::new();
    for permission in permissions.required.iter().chain(&permissions.optional) {
        if permission.is_empty() || permission.len() > MAX_PERMISSION || !seen.insert(permission) {
            return Err(ManifestError::Duplicate("permissions"));
        }
    }
    if permissions
        .optional
        .iter()
        .any(|permission| permission == "full_access")
    {
        return Err(ManifestError::InvalidField("permissions"));
    }
    Ok(())
}

fn validate_names<S: AsRef<str>>(names: &[S], field: &'static str) -> Result<(), ManifestError> {
    if names.len() > MAX_LIST {
        return Err(ManifestError::InvalidField(field));
    }
    let mut seen = HashSet::new();
    for name in names {
        let name = name.as_ref();
        if !valid_name(name) || !seen.insert(name) {
            return Err(ManifestError::Duplicate(field));
        }
    }
    Ok(())
}

fn valid_id(value: &str, max: usize) -> bool {
    value.len() >= 2
        && value.len() <= max
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || (index > 0 && byte == b'-')
        })
        && value.as_bytes()[0].is_ascii_lowercase()
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_uppercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'.' | b'-')
        })
        && value.as_bytes()[0].is_ascii_lowercase()
}

fn plain_label(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(|char| char.is_control())
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_VERSION
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "id": "example-plugin",
            "name": "Example plugin",
            "version": "1.0.0",
            "min_app": "0.6.0",
            "api": 1,
            "license": "MIT",
            "permissions": {"required": [], "optional": []},
            "parts": {"worker": "worker.js"},
            "exports": {"services": ["translate"]},
            "files": {"manifest.json": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "worker.js": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
        }))
        .unwrap()
    }

    #[test]
    fn accepts_a_valid_isolated_manifest() {
        let manifest = Manifest::parse(&sample()).unwrap();
        assert_eq!(manifest.parts.worker, "worker.js");
        assert_eq!(manifest.exports.services, ["translate"]);
    }

    #[test]
    fn rejects_page_parts_and_duplicate_permissions() {
        let mut value: serde_json::Value = serde_json::from_slice(&sample()).unwrap();
        value["parts"]["page"] = serde_json::json!("page.js");
        assert_eq!(
            Manifest::parse(&serde_json::to_vec(&value).unwrap()),
            Err(ManifestError::PagePart)
        );
        value["parts"] = serde_json::json!({"worker": "worker.js"});
        value["permissions"]["required"] = serde_json::json!(["read:messages", "read:messages"]);
        assert_eq!(
            Manifest::parse(&serde_json::to_vec(&value).unwrap()),
            Err(ManifestError::Duplicate("permissions"))
        );
    }
}
