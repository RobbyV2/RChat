//! A confidential application's device is separate from every sign-in.
//! The caller stores its OAuth credentials and the local enrollment name.
use super::{Device, Start, files::Files, host::Native, network::Network};
use crate::{Client, Error, Result, api};
use rchat_e2ee::device::core::Core;

/// Identifies the private storage for one consent request. Keep the same
/// enrollment name across restarts and token refreshes. Use a fresh name
/// for each new authorization, even when the account is the same.
#[derive(Clone)]
pub struct Application {
    pub(super) id: String,
    pub(super) username: String,
    enrollment: String,
}

impl Application {
    pub fn new(id: &str, username: &str, enrollment: &str) -> Result<Self> {
        if [id, username, enrollment]
            .iter()
            .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
        {
            return Err(Error::Content);
        }
        Ok(Self {
            id: id.to_owned(),
            username: username.to_owned(),
            enrollment: enrollment.to_owned(),
        })
    }

    pub(super) async fn core(&self, client: &Client) -> Result<Core<Native>> {
        let root = client.data_dir().ok_or(Error::Storage)?;
        let key = format!(
            "application\0{}\0{}\0{}",
            self.id, self.username, self.enrollment
        );
        let files = Files::open_with_vault(root, client.origin(), &key, client.storage_vault())
            .map_err(|_| Error::Storage)?;
        Core::start(
            Native {
                files,
                net: Network(client.clone(), Some(self.id.clone())),
            },
            false,
        )
        .await
        .map_err(super::worker::failed)
    }

    /// Make or recover the public keys to submit as e2ee_device in a
    /// pushed authorization request. This operation makes no network requests.
    pub async fn keys(&self, client: &Client) -> Result<api::EncryptionApplicationKeys> {
        if client.managed() || client.is_ended() {
            return Err(Error::Credential);
        }
        let app = self.clone();
        let client = client.clone();
        let rt = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            rt.block_on(async {
                let core = app.core(&client).await?;
                let device = match core.device().map_err(super::worker::failed)? {
                    Some(d) if d.username == app.username && !d.shared => d,
                    Some(_) => return Err(Error::Credential),
                    None => core
                        .new_device(&app.username, false, None)
                        .await
                        .map_err(super::worker::failed)?,
                };
                Ok(api::EncryptionApplicationKeys {
                    device_id: device.id,
                    signature_pub: device.signature_pub,
                    history_pub: device.history_pub,
                })
            })
        })
        .await
        .map_err(|_| Error::Storage)?
    }

    /// Open the enrolled device with the application's access token. The
    /// owner must already have approved this device. After refreshing a token,
    /// close the old handle and connect with the new token and same data directory.
    pub async fn connect(&self, client: &Client) -> Result<Device> {
        if client.managed() || client.is_ended() || client.session().is_none() {
            return Err(Error::Credential);
        }
        client.start_device(Start::Application(self.clone())).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_application_enrollment_keeps_only_its_own_keys() {
        let temp = tempfile::tempdir().unwrap();
        let build = |origin: &str| {
            Client::builder(origin)
                .data_dir(temp.path())
                .build()
                .unwrap()
        };
        let origin = "https://example.invalid";
        let client = build(origin);
        let app = Application::new("board", "alice", "first").unwrap();
        let first = app.keys(&client).await.unwrap();
        let same = app.keys(&build(origin)).await.unwrap();
        assert_eq!(first.device_id, same.device_id);
        assert_eq!(first.signature_pub, same.signature_pub);
        assert_eq!(first.history_pub, same.history_pub);
        assert!(matches!(app.connect(&client).await, Err(Error::Credential)));
        for (id, username, enrollment) in [
            ("board", "alice", "second"),
            ("other", "alice", "first"),
            ("board", "bob", "first"),
        ] {
            let other = Application::new(id, username, enrollment)
                .unwrap()
                .keys(&client)
                .await
                .unwrap();
            assert_ne!(first.device_id, other.device_id);
            assert_ne!(first.signature_pub, other.signature_pub);
            assert_ne!(first.history_pub, other.history_pub);
        }
        let elsewhere = app.keys(&build("https://elsewhere.invalid")).await.unwrap();
        assert_ne!(first.device_id, elsewhere.device_id);
        assert!(Application::new("board", "alice\0a", "b").is_err());
        assert!(Application::new("board", "alice", "").is_err());
        let core = app.core(&client).await.unwrap();
        assert!(core.identity().await.unwrap().is_none());
        assert!(matches!(app.keys(&client).await, Err(Error::Storage)));
    }
}
