//! Account and application encryption devices. Storage, group changes and
//! message operations are serialized on one device thread.
mod application;
pub use application::Application;
mod approval;
pub use approval::{ApplicationReview, ChatChoice};
mod attachment;
pub use attachment::{DmAttachment, OpenedDm};
use attachment::{FileKey, MessageBody};
pub mod backup;
mod files;
mod host;
mod network;
mod worker;

use crate::{Client, Error, Result, Secret, api, wire};
use std::{sync::Arc, thread, time::Duration};
use tokio::sync::{mpsc, oneshot};

/// Share only with an approved device of the same account.
#[derive(Debug)]
pub struct Approval {
    pub code: Secret<String>,
    pub qr: Secret<String>,
}

enum Start {
    Session {
        username: String,
        label: Option<String>,
        proof: Option<api::ReAuthBody>,
        pending_id: Option<String>,
    },
    Application(Application),
}

struct Started {
    id: String,
    approval: Option<Approval>,
}

enum GroupAction {
    Joined,
    Rotate,
    Resync,
}

enum Request {
    Backup(backup::Job),
    Group(i64, GroupAction, oneshot::Sender<Result<bool>>),
    Check(oneshot::Sender<Result<bool>>),
    Review(String, oneshot::Sender<Result<ApplicationReview>>),
    SaveReview(
        Box<ApplicationReview>,
        Vec<usize>,
        oneshot::Sender<Result<()>>,
    ),
    Approve(Secret<String>, oneshot::Sender<Result<()>>),
    PrepareDm(i64, oneshot::Sender<Result<Option<()>>>),
    Seal(
        i64,
        String,
        Option<Arc<FileKey>>,
        oneshot::Sender<Result<Option<api::E2eeSend>>>,
    ),
    Open(
        i64,
        String,
        Box<wire::MessageE2ee>,
        oneshot::Sender<Result<MessageBody>>,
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
        self.session_device(Some(label.to_owned()), confirmation)
            .await
    }

    /// Resume an approved device. Never enroll, replace or rebind a device here.
    pub async fn approved_encryption(&self) -> Result<Device> {
        self.session_device(None, None).await
    }

    async fn session_device(
        &self,
        label: Option<String>,
        confirmation: Option<api::ReAuthBody>,
    ) -> Result<Device> {
        if !self.managed() {
            return Err(Error::Credential);
        }
        self.data_dir().ok_or(Error::Storage)?;
        let username = self.account().await?.username.clone();
        self.start_device(Start::Session {
            username,
            label,
            proof: confirmation,
            pending_id: None,
        })
        .await
    }

    async fn start_device(&self, mode: Start) -> Result<Device> {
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
                            _ = worker::run(&client, mode, rx, start) => (),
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
        if self.client.is_ended() {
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
        if !self.client.managed() {
            return Err(Error::Credential);
        }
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

    pub(crate) fn check(&self, client: &Client) -> Result<()> {
        if !self.client.same_session(client) || self.client.is_ended() {
            return Err(Error::Credential);
        }
        Ok(())
    }

    /// Read a direct message from a typed API response using this device.
    pub async fn decrypt_dm(&self, message: &wire::Message) -> Result<String> {
        self.open(&self.client, message).await
    }

    /// Send to an existing DM by id without opening a new conversation.
    pub async fn send_dm(&self, dm: i64, text: &str) -> Result<wire::Message> {
        self.client.validate(text).await?;
        self.post_dm(dm, text, None).await
    }

    async fn post_dm(
        &self,
        dm: i64,
        text: &str,
        file: Option<Arc<FileKey>>,
    ) -> Result<wire::Message> {
        let sealed = self
            .wait_for_dm(|reply| Request::Seal(dm, text.to_owned(), file.clone(), reply))
            .await?;
        let body = api::SendReq {
            media_id: file.as_ref().map(|f| Some(f.media_id.clone())),
            e2ee: Some(Some(sealed)),
            ..crate::Channel::body(String::new(), None)
        };
        let message = self
            .client
            .api()
            .send_dm_message(dm, &body)
            .send()
            .await?
            .value;
        if message.dm_id != Some(dm) || message.channel_id.is_some() || message.e2ee.is_none() {
            return Err(Error::Encrypted);
        }
        if let Some(file) = file {
            file.check_sent(
                &message,
                &body,
                self.id(),
                self.client.server_time_ms() / 1000,
            )?;
        }
        Ok(message)
    }

    /// Catch up with pending invitations and check whether this device has joined.
    pub async fn joined_dm(&self, dm: i64) -> Result<bool> {
        self.request(|reply| Request::Group(dm, GroupAction::Joined, reply))
            .await
    }

    /// Ask the instance for an update slot and rotate this device's group keys.
    pub async fn rotate_dm(&self, dm: i64) -> Result<bool> {
        self.request(|reply| Request::Group(dm, GroupAction::Rotate, reply))
            .await
    }

    /// Rejoin a DM with the current state if the local handshake log has a gap.
    pub async fn resync_dm(&self, dm: i64) -> Result<bool> {
        self.request(|reply| Request::Group(dm, GroupAction::Resync, reply))
            .await
    }

    async fn wait_for_dm<T>(
        &self,
        request: impl Fn(oneshot::Sender<Result<Option<T>>>) -> Request,
    ) -> Result<T> {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Some(body) = self.request(&request).await? {
                    return Ok(body);
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        })
        .await
        .map_err(|_| Error::Encrypted)?
    }

    pub(crate) async fn open(&self, client: &Client, raw: &wire::Message) -> Result<String> {
        Ok(self.open_body(client, raw).await?.text)
    }

    async fn open_body(&self, client: &Client, raw: &wire::Message) -> Result<MessageBody> {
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
