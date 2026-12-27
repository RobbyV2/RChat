//! A read-only projection of the account book. Tokens and default choices are separate
//! records. A recent read never selects the author of a later write.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

use rchat_identity::codes::{SecretKind, TokenKind, secret_kind_of};
use rchat_identity::scopes::{self, Required, Use};
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use crate::Exit;
use crate::clean::odd;
use crate::instance::{Endpoint, Instance, Origin};
use crate::output::Secret;

pub mod config;
pub mod history;
mod local;
mod vault;
pub mod web;
pub use local::{LocalAccount, LocalBook};

/// Credentials supplied to a script are independent of any saved interactive session.
/// A broken input must never cause a fallback to an account on disk.
pub fn personal_token() -> Result<Option<rchat_client::Secret<String>>, Exit> {
    script_token(
        std::env::var_os("RCHAT_TOKEN"),
        std::env::var_os("RCHAT_TOKEN_FILE"),
    )
}

fn script_token(
    value: Option<OsString>,
    file: Option<OsString>,
) -> Result<Option<rchat_client::Secret<String>>, Exit> {
    let bytes = match (value.map(|s| Zeroizing::new(s.into_encoded_bytes())), file) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(Exit::Usage),
        (Some(bytes), None) => bytes,
        (None, Some(path)) => token_bytes(Path::new(&path))?,
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Exit::SignIn)?
        .trim();
    if secret_kind_of(text) != Some(TokenKind::Secret(SecretKind::Personal)) {
        return Err(Exit::SignIn);
    }
    Ok(Some(rchat_client::Secret::new(text.to_owned())))
}

fn token_bytes(path: &Path) -> Result<Zeroizing<Vec<u8>>, Exit> {
    local::read_private(path, 4096).map_err(|_| Exit::SignIn)
}

pub struct Account {
    id: String,
    origin: Origin,
    instance: String,
    guest: bool,
    identities: Vec<String>,
}

impl Account {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn guest(&self) -> bool {
        self.guest
    }

    pub fn instance_id(&self) -> &str {
        &self.instance
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn matches(&self, site: &Instance) -> bool {
        self.instance == site.id() && self.origin() == site.origin()
    }
}

pub struct Book(Vec<Account>);

fn username(raw: &str) -> Option<String> {
    let name = raw.to_lowercase();
    (!name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 100
        && !name.contains('@')
        && !name.chars().any(char::is_control)
        && name != "~guest")
        .then_some(name)
}

impl Book {
    /// Fail closed on ambiguous or oversized books. Silently dropping a duplicate
    /// instance or an account could turn an ambiguous write into a single-account one.
    pub fn parse(bytes: &[u8]) -> Result<Self, Exit> {
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(Exit::Error);
        }
        let raw: Value = serde_json::from_slice(bytes).map_err(|_| Exit::Error)?;
        let instances = raw["instances"].as_array().ok_or(Exit::Error)?;
        if raw["v"] != 1 || instances.len() > 256 {
            return Err(Exit::Error);
        }
        let mut sites = BTreeSet::new();
        let mut origins = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut all = Vec::new();
        for site in instances {
            let origin = site["origin"]
                .as_str()
                .filter(|s| s.contains("://"))
                .and_then(Origin::parse)
                .ok_or(Exit::Error)?;
            let instance = site["id"].as_str().ok_or(Exit::Error)?;
            if instance.is_empty()
                || instance.len() > 256
                || instance.chars().any(char::is_control)
                || !sites.insert(instance)
                || !origins.insert(origin.authority().to_owned())
            {
                return Err(Exit::Error);
            }
            let account = |name: &str, guest, identities| Account {
                id: format!("{name}@{}", origin.authority()),
                origin: origin.clone(),
                instance: instance.to_owned(),
                guest,
                identities,
            };
            if site["guest"] == true {
                all.push(account("~guest", true, vec![]));
            }
            for entry in site["accounts"].as_array().ok_or(Exit::Error)? {
                let name = entry["username"]
                    .as_str()
                    .and_then(username)
                    .ok_or(Exit::Error)?;
                let mut locals = Vec::new();
                if let Some(identities) = entry["identities"].as_array() {
                    for identity in identities {
                        let local = identity["local"].as_str().ok_or(Exit::Error)?;
                        if local.is_empty()
                            || local.len() > 128
                            || locals.len() >= 8
                            || !local
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                            || locals.iter().any(|prev| prev == local)
                        {
                            return Err(Exit::Error);
                        }
                        locals.push(local.to_owned());
                    }
                }
                let acct = account(&name, false, locals);
                if !ids.insert(acct.id.clone()) || ids.len() > 50 {
                    return Err(Exit::Error);
                }
                all.push(acct);
            }
        }
        Ok(Self(all))
    }

    pub fn accounts(&self) -> &[Account] {
        &self.0
    }

    pub fn choose(&self, options: Choice<'_>) -> Result<Selected<'_>, Exit> {
        let Choice {
            account,
            origin,
            link,
            write,
            guest,
            prefs,
        } = options;
        if origin.zip(link).is_some_and(|(a, b)| a != b) {
            return Err(Exit::Usage);
        }
        let site = origin.or(link);
        let label = self.0.iter().filter(|a| !a.guest).count() > 1;
        let here = |a: &&Account| site.is_none_or(|url| url == &a.origin);
        let chosen = if let Some(id) = account {
            self.0
                .iter()
                .filter(here)
                .find(|a| a.id == id && (!guest || a.guest))
        } else if guest {
            let url = site.ok_or(Exit::Usage)?;
            self.0.iter().find(|a| a.guest && &a.origin == url)
        } else {
            let signed: Vec<_> = self.0.iter().filter(here).filter(|a| !a.guest).collect();
            let saved = |id: Option<&String>| {
                id.and_then(|key| signed.iter().copied().find(|a| &a.id == key))
            };
            if let Some(url) = site {
                saved(prefs.defaults.get(url.as_str())).or_else(|| match signed.as_slice() {
                    [] => self.0.iter().filter(here).find(|a| a.guest),
                    [only] => Some(*only),
                    _ => saved(prefs.current.as_ref()).or_else(|| {
                        if write {
                            None
                        } else {
                            saved(prefs.recent.get(url.as_str()))
                        }
                    }),
                })
            } else {
                saved(prefs.current.as_ref()).or(match signed.as_slice() {
                    [only] => Some(*only),
                    _ => None,
                })
            }
        }
        .ok_or(Exit::Usage)?;
        if write && chosen.guest {
            return Err(Exit::Refused);
        }
        Ok(Selected {
            account: chosen,
            label,
        })
    }
}

#[derive(Default)]
pub struct Preferences {
    pub current: Option<String>,
    pub defaults: BTreeMap<String, String>,
    pub recent: BTreeMap<String, String>,
}

pub struct Choice<'a> {
    pub account: Option<&'a str>,
    pub origin: Option<&'a Origin>,
    pub link: Option<&'a Origin>,
    pub write: bool,
    pub guest: bool,
    pub prefs: &'a Preferences,
}

pub struct Selected<'a> {
    pub account: &'a Account,
    pub label: bool,
}

/// Only the confirmed full-session path can produce a device-capable account.
pub struct Device<'a>(&'a Account);

impl<'a> Device<'a> {
    pub fn session(account: &'a Account, site: &Instance, token: &Secret) -> Result<Self, Exit> {
        if account.guest
            || !account.matches(site)
            || secret_kind_of(token.expose()) != Some(TokenKind::Session)
        {
            return Err(Exit::SignIn);
        }
        Ok(Self(account))
    }

    pub fn identity(&self, local: Option<&str>) -> Result<&str, Exit> {
        match (local, self.0.identities.as_slice()) {
            (Some(wanted), ids) => ids
                .iter()
                .find(|id| id.as_str() == wanted)
                .map(String::as_str)
                .ok_or(Exit::Usage),
            (None, [only]) => Ok(only),
            _ => Err(Exit::Usage),
        }
    }
}

pub struct Personal<'a> {
    account: &'a Account,
    scopes: BTreeSet<String>,
    token: Secret,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Account,
    Scope(&'static str),
    Unsupported,
}

impl<'a> Personal<'a> {
    /// The adapter obtains scopes from the selected instance for this token.
    pub fn new(
        account: &'a Account,
        scopes: BTreeSet<String>,
        token: Secret,
    ) -> Result<Self, Exit> {
        if account.guest
            || secret_kind_of(token.expose()) != Some(TokenKind::Secret(SecretKind::Personal))
        {
            return Err(Exit::SignIn);
        }
        Ok(Self {
            account,
            scopes,
            token,
        })
    }

    /// No ambient credentials or redirects. The adapter receives the same URL and
    /// method that were checked, once, just as the request leaves the client.
    pub fn request<T>(
        &self,
        endpoint: &Endpoint<'_>,
        method: &str,
        context: Use,
        document_scopes: &[&str],
        send: impl FnOnce(&str, &Url, &Secret) -> T,
    ) -> Result<T, Refused> {
        if !self.account.matches(endpoint.instance) {
            return Err(Refused::Account);
        }
        let Some(Required::Scopes(needs)) = scopes::required_for(method, &endpoint.path, &context)
        else {
            return Err(Refused::Unsupported);
        };
        for need in needs.iter().chain(document_scopes).copied() {
            let Some(def) = scopes::scope_def(need) else {
                return Err(Refused::Unsupported);
            };
            if def.from_client {
                return Err(Refused::Unsupported);
            }
            if !self.scopes.contains(need) {
                return Err(Refused::Scope(def.scope));
            }
        }
        Ok(send(method, &endpoint.url, &self.token))
    }
}

pub fn session_label(typed: Option<&str>) -> String {
    let label: String = typed
        .unwrap_or_default()
        .chars()
        .filter(|&c| !odd(c))
        .take(64)
        .collect();
    match label.trim() {
        "" => "rchat-cli".into(),
        name => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_credentials_have_one_unambiguous_source_and_kind() {
        let token = format!("rcp_{}", "A".repeat(43));
        assert!(script_token(None, None).unwrap().is_none());
        let provided = script_token(Some(token.clone().into()), None)
            .unwrap()
            .unwrap();
        assert_eq!(provided.expose(), &token);
        assert!(!format!("{provided:?}").contains(&token));
        assert!(matches!(
            script_token(Some(token.clone().into()), Some("unused".into())),
            Err(Exit::Usage)
        ));
        for bad in [
            "b".repeat(64),
            format!("rca_{}", "B".repeat(43)),
            "rcp_incomplete".into(),
            format!("{token}\n{token}"),
            String::new(),
        ] {
            assert!(matches!(
                script_token(Some(bad.into()), None),
                Err(Exit::SignIn)
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn personal_credentials_only_come_from_private_regular_files() {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api");
        let token = format!("rcp_{}", "X".repeat(43));
        fs::write(&path, format!("{token}\r\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let read = |file: &Path| script_token(None, Some(file.into()));
        assert_eq!(read(&path).unwrap().unwrap().expose(), &token);
        assert!(read(dir.path()).is_err());
        let alias = dir.path().join("alias");
        symlink(&path, &alias).unwrap();
        assert!(read(&alias).is_err());
        fs::remove_file(&alias).unwrap();
        fs::hard_link(&path, &alias).unwrap();
        assert!(read(&path).is_err());
        fs::remove_file(&alias).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, format!("{token}{}", " ".repeat(4096))).unwrap();
        assert!(read(&path).is_err());
        fs::write(&path, [0xff]).unwrap();
        assert!(read(&path).is_err());
    }
}
