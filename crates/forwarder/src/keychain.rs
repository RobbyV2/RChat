//! The profile is chosen by the shell, the hop by validated local settings.
//! Only the provider called by the dialer can return a stored password.
use crate::{
    Secrets,
    route::{Hop, Protocol},
};
use keyring_core::{CredentialStore, Entry};
use secrecy::{ExposeSecret, SecretString};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "android")]
use android_native_keyring_store::Store;
#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
#[cfg(target_os = "ios")]
use apple_native_keyring_store::protected::Store;
#[cfg(windows)]
use windows_native_keyring_store::Store;
#[cfg(target_os = "linux")]
use zbus_secret_service_keyring_store::Store;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeychainError {
    Invalid,
    Unavailable,
}

pub struct Keychain {
    profile: String,
    store: Mutex<Option<Arc<CredentialStore>>>,
}

impl Keychain {
    pub fn new(profile: &str) -> Result<Self, KeychainError> {
        if profile.is_empty()
            || profile.len() > 128
            || !profile
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(KeychainError::Invalid);
        }
        Ok(Self {
            profile: profile.into(),
            store: Mutex::default(),
        })
    }

    fn entry(&self, hop: &Hop) -> Result<Entry, KeychainError> {
        let id = hop.id();
        if !(8..=32).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Err(KeychainError::Invalid);
        }
        let service = format!("rchat-proxy:{}:{id}", self.profile);
        let mut store = self.store.lock().map_err(|_| KeychainError::Unavailable)?;
        if store.is_none() {
            *store = Some(platform_store()?);
        }
        Entry::new_in_store(store.as_ref().unwrap(), &service, "proxy")
            .map_err(|_| KeychainError::Unavailable)
    }

    pub fn save(&self, hop: &Hop, password: SecretString) -> Result<(), KeychainError> {
        if password.expose_secret().is_empty() || password.expose_secret().len() > 1024 {
            return Err(KeychainError::Invalid);
        }
        let prefix = binding(hop).ok_or(KeychainError::Invalid)?;
        let value = SecretString::from(format!("{prefix}{}", password.expose_secret()));
        self.entry(hop)?
            .set_password(value.expose_secret())
            .map_err(|_| KeychainError::Unavailable)
    }

    pub fn forget(&self, hop: &Hop) -> Result<(), KeychainError> {
        match self.entry(hop)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(_) => Err(KeychainError::Unavailable),
        }
    }
}

impl Secrets for Keychain {
    fn read(&self, hop: &Hop) -> Option<SecretString> {
        let expected = binding(hop)?;
        let stored = SecretString::from(self.entry(hop).ok()?.get_password().ok()?);
        stored
            .expose_secret()
            .strip_prefix(&expected)
            .map(SecretString::from)
    }
}

// Moving an existing hop id to a different proxy, changing the login, or
// disabling TLS must never forward the old secret to the new destination.
fn binding(hop: &Hop) -> Option<String> {
    let Hop::External {
        protocol,
        host,
        port,
        user,
        ..
    } = hop
    else {
        return None;
    };
    let kind = match protocol {
        Protocol::Http { tls: true } => "https",
        Protocol::Http { tls: false } => "http",
        Protocol::Socks5 { .. } => "socks5",
        Protocol::Shadowsocks { method } => method.as_str(),
        Protocol::Socks4a => return None,
    };
    let username = user.as_deref().unwrap_or("");
    if username.chars().any(char::is_control) || kind.chars().any(char::is_control) {
        return None;
    }
    Some(format!(
        "v1\n{kind}\n{}:{port}\n{username}\n",
        host.as_str()
    ))
}

#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "macos",
    target_os = "ios",
    target_os = "android"
))]
fn platform_store() -> Result<Arc<CredentialStore>, KeychainError> {
    Ok(Store::new().map_err(|_| KeychainError::Unavailable)?)
}

#[cfg(not(any(
    target_os = "linux",
    windows,
    target_os = "macos",
    target_os = "ios",
    target_os = "android"
)))]
fn platform_store() -> Result<Arc<CredentialStore>, KeychainError> {
    Err(KeychainError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::guard::Host;

    fn hop() -> Hop {
        Hop::External {
            id: "fixture1".into(),
            host: Host::parse("proxy.test").unwrap(),
            port: 443.try_into().unwrap(),
            user: Some("fixture".into()),
            protocol: Protocol::Http { tls: true },
        }
    }

    #[test]
    fn storage_keys_are_unambiguous_and_bound_to_the_proxy() {
        assert!(Keychain::new("profile:other").is_err());
        let expected = binding(&hop()).unwrap();
        let mut updated = hop();
        let Hop::External {
            ref mut protocol, ..
        } = updated
        else {
            unreachable!()
        };
        *protocol = Protocol::Http { tls: false };
        assert_ne!(binding(&updated).unwrap(), expected);
        assert!(
            Keychain::new("profile")
                .unwrap()
                .save(&hop(), SecretString::from(""))
                .is_err()
        );
    }
}
