//! A signed-in session's encryption device. Storage, group changes and
//! message operations are serialized on one device thread.
mod files;
mod host;
mod network;
mod worker;

use crate::{Client, Error, Result, Secret, api, wire};
use std::{thread, time::Duration};
use tokio::sync::{mpsc, oneshot};

/// Share only with an approved device of the same account.
#[derive(Debug)]
pub struct Approval {
    pub code: Secret<String>,
    pub qr: Secret<String>,
}

struct Started {
    id: String,
    approval: Option<Approval>,
}

enum Request {
    Check(oneshot::Sender<Result<bool>>),
    Approve(Secret<String>, oneshot::Sender<Result<()>>),
    Seal(i64, String, oneshot::Sender<Result<Option<api::E2eeSend>>>),
    Open(
        i64,
        String,
        Box<wire::MessageE2ee>,
        oneshot::Sender<Result<String>>,
    ),
    Close,
}

/// Keep this handle alive while using encrypted places. Dropping it disconnects
/// the device. Call `close` to wait until its files have been released.
pub struct Device {
    client: Client,
    started: Started,
    tx: mpsc::Sender<Request>,
    closed: oneshot::Receiver<()>,
}

impl Client {
    /// Bind or register a private device. The account's first device requires
    /// confirmation. Later devices show an approval request to an existing one.
    pub async fn encryption(
        &self,
        label: &str,
        confirmation: Option<api::ReAuthBody>,
    ) -> Result<Device> {
        if !self.managed() {
            return Err(Error::Credential);
        }
        self.data_dir().ok_or(Error::Storage)?;
        let username = self.account().await?.username.clone();
        let label = label.to_owned();
        let client = self.clone();
        let (tx, rx) = mpsc::channel(16);
        let (start, ready) = oneshot::channel();
        let (stop, closed) = oneshot::channel();
        thread::Builder::new()
            .name("rchat-device".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(async {
                        tokio::select! {
                            _ = client.ended() => (),
                            _ = worker::run(&client, username, label, confirmation, rx, start) => (),
                        }
                    });
                }
                let _ = stop.send(());
            })
            .map_err(|_| Error::Storage)?;
        let started = tokio::time::timeout(Duration::from_secs(60), ready)
            .await
            .map_err(|_| Error::Transport)?
            .map_err(|_| Error::Encrypted)??;
        Ok(Device {
            client: self.clone(),
            started,
            tx,
            closed,
        })
    }
}

impl Device {
    pub fn id(&self) -> &str {
        &self.started.id
    }
    pub fn approval(&self) -> Option<&Approval> {
        self.started.approval.as_ref()
    }

    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T>>) -> Request,
    ) -> Result<T> {
        if !self.client.managed() {
            return Err(Error::Credential);
        }
        let (reply, result) = oneshot::channel();
        self.tx
            .send(make(reply))
            .await
            .map_err(|_| Error::Encrypted)?;
        result.await.map_err(|_| Error::Encrypted)?
    }

    /// Confirm a QR payload received directly from your other device.
    pub async fn approve(&self, qr: Secret<String>) -> Result<()> {
        self.request(|reply| Request::Approve(qr, reply)).await
    }

    /// Check for an approval bundle and verify it against this device's request.
    pub async fn ready(&mut self) -> Result<bool> {
        let active = self.request(Request::Check).await?;
        if active {
            self.started.approval = None;
        }
        Ok(active)
    }

    pub async fn close(self) {
        let _ = self.tx.send(Request::Close).await;
        let _ = self.closed.await;
    }

    fn check(&self, client: &Client) -> Result<()> {
        if !self.client.same_session(client) || !self.client.managed() {
            return Err(Error::Credential);
        }
        Ok(())
    }

    pub(crate) async fn seal(&self, client: &Client, dm: i64, text: &str) -> Result<api::E2eeSend> {
        self.check(client)?;
        client.validate(text).await?;
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Some(body) = self
                    .request(|reply| Request::Seal(dm, text.to_owned(), reply))
                    .await?
                {
                    return Ok(body);
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        })
        .await
        .map_err(|_| Error::Encrypted)?
    }

    pub(crate) async fn open(&self, client: &Client, raw: &wire::Message) -> Result<String> {
        self.check(client)?;
        let dm = raw.dm_id.ok_or(Error::Encrypted)?;
        let envelope = Box::new(raw.e2ee.clone().ok_or(Error::Encrypted)?);
        self.request(|reply| Request::Open(dm, raw.author.username.clone(), envelope, reply))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_personal_token_never_opens_a_device_or_contacts_the_site() {
        let tmp = tempfile::tempdir().unwrap();
        let client = Client::builder("https://example.invalid")
            .token(Secret::new("token".to_string()))
            .build()
            .unwrap();
        assert!(matches!(
            client.encryption("private", None).await,
            Err(Error::Credential)
        ));
        let client = Client::builder("https://example.invalid")
            .data_dir(tmp.path())
            .token(Secret::new("token".to_string()))
            .build()
            .unwrap();
        let count = || std::fs::read_dir(tmp.path()).unwrap().count();
        let before = count();
        assert!(matches!(
            client.encryption("private", None).await,
            Err(Error::Credential)
        ));
        assert_eq!(count(), before);
    }
}
