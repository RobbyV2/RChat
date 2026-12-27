use super::*;
use crate::multipart::{Form, Part};
use rchat_crypto::random;
use std::{
    fs::File,
    io::{Cursor, Read},
    sync::Arc,
};
use tokio::sync::mpsc;

struct Source {
    data: Box<dyn Read + Send>,
    size: u64,
}

impl Source {
    fn prepare(mut file: File, size: u64) -> Result<Self> {
        use rchat_media_strip::{HEAD, Kind, strip};
        let meta = file.metadata().map_err(|_| Error::Attachment)?;
        if !meta.is_file() || meta.len() != size {
            return Err(Error::Attachment);
        }
        // Read each byte from the checked handle once. Keep the inspected
        // prefix even if the source is being changed during the transfer.
        let n = size.min(HEAD as u64) as usize;
        let mut head = Zeroizing::new(vec![0; n]);
        file.read_exact(&mut head).map_err(|_| Error::Attachment)?;
        if Kind::of(&head).is_none() {
            return Ok(Self {
                data: Box::new(Cursor::new(head).chain(file)),
                size,
            });
        }
        // Same photo processing bound as the web client.
        if size > 128 * 1024 * 1024 {
            return Err(Error::TooLarge);
        }
        head.resize(size as usize, 0);
        file.read_exact(&mut head[n..])
            .map_err(|_| Error::Attachment)?;
        let clean = Zeroizing::new(strip(&head).ok().flatten().ok_or(Error::Attachment)?);
        Ok(Self {
            size: clean.len() as u64,
            data: Box::new(Cursor::new(clean)),
        })
    }

    fn seal(mut self, layout: Layout, send: mpsc::Sender<Vec<u8>>) -> Result<FileKey> {
        let key = Zeroizing::new(random::array().map_err(|_| Error::Encrypted)?);
        let prefix = Zeroizing::new(random::array().map_err(|_| Error::Encrypted)?);
        let mut sealer = layout.sealer(&key, &prefix);
        let mut hash = Sha256Stream::new();
        let mut data = Zeroizing::new(vec![0; FILE_CHUNK]);
        while let Some(n) = sealer.remaining_chunk() {
            let chunk = &mut data[..n];
            self.data.read_exact(chunk).map_err(|_| Error::Attachment)?;
            hash.update(chunk);
            let sealed = sealer.push(chunk).map_err(|_| Error::Encrypted)?;
            send.blocking_send(sealed).map_err(|_| Error::Transport)?;
        }
        if self
            .data
            .read(&mut data[..1])
            .map_err(|_| Error::Attachment)?
            != 0
        {
            return Err(Error::Attachment);
        }
        Ok(FileKey {
            media_id: String::new(),
            name: String::new(),
            mime: "application/octet-stream".into(),
            key: codec::b64u(&*key),
            prefix: codec::b64u(&*prefix),
            chunk: FILE_CHUNK,
            size: self.size,
            sha256: codec::hex(&hash.finish()),
            p2p_sha256: None,
        })
    }

    async fn upload(self, client: &Client, dm: i64, name: &str, limit: u64) -> Result<FileKey> {
        let layout = Layout::new(self.size).map_err(|_| Error::TooLarge)?;
        if layout.sealed_size() > limit {
            return Err(Error::TooLarge);
        }
        let (tx, rx) = mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || self.seal(layout, tx));
        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv()
                .await
                .map(|chunk| (Ok::<_, std::io::Error>(chunk), rx))
        });
        let part =
            Part::stream_with_length(reqwest::Body::wrap_stream(stream), layout.sealed_size())
                .file_name("file")
                .mime_str("application/octet-stream")
                .map_err(|_| Error::Encode)?;
        let media = client
            .api()
            .upload_media(
                &api::UploadMediaParams {
                    place: Some(format!("d:{dm}")),
                    e2ee: Some(1),
                    ..Default::default()
                },
                Form::new().part("file", part),
            )
            .send()
            .await?
            .value;
        let mut file = worker.await.map_err(|_| Error::Attachment)??;
        if !valid_media(&media, layout, client.server_time_ms() / 1000) || media.filename != "file"
        {
            return Err(Error::Decode);
        }
        file.media_id = media.id;
        file.name = name.to_owned();
        Ok(file)
    }
}

impl Device {
    /// Send a regular file from its already-open handle. The instance receives
    /// only sealed chunks and a reference to them in the encrypted message.
    pub async fn send_dm_file(
        &self,
        dm: i64,
        text: &str,
        name: &str,
        file: File,
        bytes: u64,
    ) -> Result<Message> {
        if name.is_empty() || name.encode_utf16().count() > 255 || name.contains(['/', '\\']) {
            return Err(Error::Content);
        }
        if !text.is_empty() {
            self.client.validate(text).await?;
        }
        check_access(&self.client, dm).await?;
        let site = self.client.api().instance().send().await?.value;
        if !site.features.uploads || !site.e2ee {
            return Err(Error::Attachment);
        }
        let limit = u64::try_from(site.limits.upload_bytes).map_err(|_| Error::Decode)?;
        if bytes > limit {
            return Err(Error::TooLarge);
        }
        let source = tokio::task::spawn_blocking(move || Source::prepare(file, bytes))
            .await
            .map_err(|_| Error::Attachment)??;
        self.wait_for_dm(|reply| Request::PrepareDm(dm, reply))
            .await?;
        let file = source.upload(&self.client, dm, name, limit).await?;
        let settings = self.client.api().get_settings().send().await?.value;
        if !settings.e2ee || !settings.asset_uploads {
            return Err(Error::Attachment);
        }
        self.post_dm(dm, text, Some(Arc::new(file))).await
    }
}

#[cfg(test)]
mod tests;
