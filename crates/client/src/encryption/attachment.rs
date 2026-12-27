//! The authenticated message names the file, its real length, digest and key.
//! The instance holds padded chunks under a neutral filename.
use super::{Device, Request};
use crate::{
    Client, Error, Result, Secret, api,
    wire::{MediaKind, MediaRef, Message},
};
use rchat_crypto::{
    file::{FILE_CHUNK, Layout, SEALED_CHUNK},
    hash::Sha256Stream,
};
use rchat_e2ee::codec;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

#[derive(Serialize, Deserialize)]
pub(super) struct FileKey {
    pub(super) media_id: String,
    key: String,
    prefix: String,
    chunk: usize,
    size: u64,
    sha256: String,
    name: String,
    mime: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    p2p_sha256: Option<String>,
}

impl Drop for FileKey {
    fn drop(&mut self) {
        self.key.zeroize();
        self.prefix.zeroize();
    }
}

pub(super) struct MessageBody {
    pub(super) text: String,
    file: Option<FileKey>,
}

impl MessageBody {
    pub(super) fn parse(raw: &[u8], has_media: bool) -> Result<Self> {
        #[derive(Deserialize)]
        struct Text {
            text: String,
        }
        #[derive(Deserialize)]
        struct Attached {
            file: FileKey,
        }
        // A removed or unsupported file must not hide a valid caption.
        let Text { text } = serde_json::from_slice(raw).map_err(|_| Error::Decode)?;
        let file = if has_media {
            serde_json::from_slice::<Attached>(raw).ok().map(|a| a.file)
        } else {
            None
        };
        Ok(Self { text, file })
    }
}

fn decode<const N: usize>(value: &str) -> Option<Zeroizing<[u8; N]>> {
    let bytes = Zeroizing::new(codec::unb64u(value)?);
    Some(Zeroizing::new(bytes.as_slice().try_into().ok()?))
}

impl FileKey {
    fn layout(&self, media: &MediaRef, now: i64) -> Option<Layout> {
        let layout = Layout::new(self.size).ok()?;
        (self.media_id == media.id
            && self.chunk == FILE_CHUNK
            && self.p2p_sha256.is_none()
            && self.name.encode_utf16().count() <= 255
            && self.mime.encode_utf16().count() <= 255
            && self.sha256.len() == 64
            && codec::unhex(&self.sha256).is_some()
            && decode::<32>(&self.key).is_some()
            && decode::<8>(&self.prefix).is_some()
            && valid_media(media, layout, now))
        .then_some(layout)
    }

    pub(super) fn check_sent(
        &self,
        message: &Message,
        body: &api::SendReq,
        device: &str,
        now: i64,
    ) -> Result<()> {
        let envelope = message.e2ee.as_ref().ok_or(Error::Decode)?;
        let sent = body
            .e2ee
            .as_ref()
            .and_then(Option::as_ref)
            .ok_or(Error::Encode)?;
        if message.id <= 0
            || message.thread_root_id.is_some()
            || message.media.is_some()
            || message.unreadable
            || envelope.device != device
            || envelope.env != sent.env
            || envelope.frank != sent.frank
            || envelope
                .media
                .as_ref()
                .and_then(|m| self.layout(m, now))
                .is_none()
        {
            return Err(Error::Decode);
        }
        Ok(())
    }
}

fn valid_media(media: &MediaRef, layout: Layout, now: i64) -> bool {
    media.kind == MediaKind::Server
        && media.id.len() == 32
        && codec::unhex(&media.id).is_some()
        && media.hoster.is_none()
        && media.sha256.is_none()
        && !media.removed
        && !media.removed_by_author
        && media.expires_at.is_none_or(|at| at > now)
        && media.size == Some(layout.sealed_size() as i64)
}

// Check without opening or reopening a DM.
async fn check_access(client: &Client, dm: i64) -> Result<()> {
    if !client.managed() || dm <= 0 {
        return Err(Error::Credential);
    }
    let rows = client
        .api()
        .list_dms(&api::ListDmsParams {
            ids: Some(dm.to_string()),
            ..Default::default()
        })
        .send()
        .await?
        .value;
    let [row] = rows.as_slice() else {
        return Err(Error::Attachment);
    };
    if row.id != dm
        || row.closed
        || client
            .api()
            .blocked_usernames()
            .send()
            .await?
            .value
            .contains(&row.other.username)
    {
        return Err(Error::Attachment);
    }
    Ok(())
}

/// The verified caption and an available server attachment, if any.
pub struct OpenedDm<'d> {
    pub text: String,
    pub file: Option<DmAttachment<'d>>,
}

/// A verified file reference scoped to the current encryption device.
pub struct DmAttachment<'d> {
    device: &'d Device,
    file: FileKey,
    layout: Layout,
    expires_at: Option<i64>,
    dm: i64,
}

impl Device {
    /// Open a hosted direct message without fetching any attachment bytes.
    pub async fn decrypt_dm_with_file(&self, message: &Message) -> Result<OpenedDm<'_>> {
        let dm = message.dm_id.filter(|id| *id > 0).ok_or(Error::Encrypted)?;
        let envelope = message.e2ee.as_ref().ok_or(Error::Encrypted)?;
        let now = self.client.server_time_ms() / 1000;
        if message.id <= 0
            || message.unreadable
            || message.channel_id.is_some()
            || message.thread_root_id.is_some()
            || message.media.is_some()
            || message.expires_at.is_some_and(|at| at <= now)
            || envelope.expires_at.is_some_and(|at| at <= now)
            || envelope.timer > 0 && envelope.expires_at.is_none()
        {
            return Err(Error::Encrypted);
        }
        let body = self.open_body(&self.client, message).await?;
        let mut result = OpenedDm {
            text: body.text,
            file: None,
        };
        if let (Some(file), Some(media)) = (body.file, &envelope.media)
            && let Some(layout) = file.layout(media, now)
        {
            check_access(&self.client, dm).await?;
            let expires_at = [message.expires_at, envelope.expires_at, media.expires_at]
                .into_iter()
                .flatten()
                .min();
            result.file = Some(DmAttachment {
                device: self,
                file,
                layout,
                expires_at,
                dm,
            });
        }
        Ok(result)
    }
}

impl DmAttachment<'_> {
    /// Authenticated sender-supplied metadata. Treat the name as untrusted.
    pub fn filename(&self) -> &str {
        &self.file.name
    }

    pub fn size(&self) -> u64 {
        self.file.size
    }

    pub fn mime(&self) -> &str {
        &self.file.mime
    }

    /// Deliver authenticated chunks to private staging. Publish only on success,
    /// after verifying the entire file and checking expiry and access again.
    pub async fn download(
        self,
        write: impl AsyncFnMut(Zeroizing<Vec<u8>>) -> Result<()>,
    ) -> Result<()> {
        let client = &self.device.client;
        let current = || {
            self.expires_at
                .is_none_or(|at| at > client.server_time_ms() / 1000)
                && !client.is_ended()
                && !self.device.tx.is_closed()
        };
        self.file
            .download(client, self.layout, current, write)
            .await?;
        check_access(client, self.dm).await?;
        if !self.device.request(Request::Check).await? || !current() {
            return Err(Error::Encrypted);
        }
        Ok(())
    }
}

impl FileKey {
    async fn download(
        &self,
        client: &Client,
        layout: Layout,
        current: impl Fn() -> bool,
        mut write: impl AsyncFnMut(Zeroizing<Vec<u8>>) -> Result<()>,
    ) -> Result<()> {
        // Align every range with authenticated chunks and the 8 MiB store cap.
        const STEP: u64 = (8 * 1024 * 1024 / SEALED_CHUNK * SEALED_CHUNK) as u64;
        let key = decode::<32>(&self.key).ok_or(Error::Attachment)?;
        let prefix = decode::<8>(&self.prefix).ok_or(Error::Attachment)?;
        let bytes = layout.sealed_size();
        let mut hash = Sha256Stream::new();
        let mut offset = 0;
        while offset < bytes {
            if !current() {
                return Err(Error::Encrypted);
            }
            let count = (bytes - offset).min(STEP);
            let mut call = client.api().download_media(&self.media_id);
            if bytes > STEP {
                let end = offset + count - 1;
                call = call
                    .header("Range", Secret::new(format!("bytes={offset}-{end}")))?
                    .header("If-Range", Secret::new(format!("\"{}\"", self.media_id)))?;
            }
            let data = call.send().await?.value;
            if data.len() as u64 != count || !current() {
                return Err(Error::Attachment);
            }
            let (chunks, trailing) = data.as_chunks::<SEALED_CHUNK>();
            if !trailing.is_empty() {
                return Err(Error::Attachment);
            }
            for chunk in chunks {
                let index = offset / SEALED_CHUNK as u64;
                let plain = Zeroizing::new(
                    layout
                        .open(&key, &prefix, index, chunk)
                        .map_err(|_| Error::Attachment)?,
                );
                hash.update(&plain);
                if !plain.is_empty() {
                    write(plain).await?;
                }
                offset += SEALED_CHUNK as u64;
            }
        }
        if codec::hex(&hash.finish()) != self.sha256 {
            return Err(Error::Attachment);
        }
        Ok(())
    }
}

mod upload;
