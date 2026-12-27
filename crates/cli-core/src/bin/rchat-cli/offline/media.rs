//! Permanent files share the conversation edition's commit, access checks and
//! lifetime. A file is never extracted merely by reading a saved message.
use super::{Client, CopyInfo, Exit, Result, Store, api, bulk::Saved, requests, store::Pending};
use crate::messages::valid_media_id;
use rchat_client::{Error, Secret};
use rchat_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use tokio::time::{Duration, Instant, sleep_until};
use zeroize::Zeroizing;

pub(super) const MIB: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Attachment {
    pub(super) offset: u64,
    bytes: u64,
    sha256: String,
}

fn size(row: &Saved) -> Option<u64> {
    let m = &row.message;
    let f = m.media.as_ref()?;
    if m.unreadable
        || m.e2ee.is_some()
        || m.expires_at.is_some()
        || f.kind != api::MediaKind::Server
        || f.hoster.is_some()
        || f.expires_at.is_some()
        || f.removed
        || f.removed_by_author
        || !valid_media_id(&f.id)
    {
        return None;
    }
    u64::try_from(f.size?)
        .ok()
        .filter(|n| (1..=16 * MIB).contains(n))
}

impl Attachment {
    pub(super) fn new(row: &Saved, data: &[u8], offset: u64) -> Result<Self> {
        let bytes = data.len() as u64;
        if size(row) != Some(bytes) {
            return Err(Exit::Refused);
        }
        let mut digest = String::with_capacity(64);
        for byte in sha256(data) {
            write!(digest, "{byte:02x}").map_err(|_| Exit::Error)?;
        }
        if row
            .message
            .media
            .as_ref()
            .and_then(|m| m.sha256.as_ref())
            .is_some_and(|hash| hash != &digest)
        {
            return Err(Exit::Refused);
        }
        Ok(Self {
            offset,
            bytes,
            sha256: digest,
        })
    }

    pub(super) fn record(&self, file: &str, row: &Saved) -> String {
        format!(
            "{file}:media:{}:{}:{}",
            row.message.id, self.offset, self.sha256
        )
    }
}

// A cursor over the previous edition, in the same descending order as bulk
// pages. Reuse requires a fresh server reference to the same immutable file.
pub(super) struct Previous<'a> {
    copy: &'a CopyInfo,
    pages: Box<dyn Iterator<Item = Result<Vec<Saved>>> + Send + 'a>,
    rows: std::vec::IntoIter<Saved>,
}

impl<'a> Previous<'a> {
    pub(super) fn open(store: &Store<'a>, copy: Option<&'a CopyInfo>) -> Result<Option<Self>> {
        let Some(copy) = copy.filter(|c| !c.denied && c.files > 0) else {
            return Ok(None);
        };
        Ok(Some(Self {
            copy,
            pages: Box::new(store.pages::<Saved>(copy)?),
            rows: Vec::new().into_iter(),
        }))
    }

    fn get(
        &mut self,
        store: &Store<'_>,
        id: i64,
        media: &api::MediaRef,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        loop {
            let Some(next) = self.rows.as_slice().first() else {
                let Some(page) = self.pages.next() else {
                    return Ok(None);
                };
                self.rows = page?.into_iter();
                continue;
            };
            if next.message.id < id {
                return Ok(None);
            }
            let old = self.rows.next().ok_or(Exit::Error)?;
            if old.message.id != id {
                continue;
            }
            return if old.offline_file.is_some()
                && !self.copy.hidden(id, old.message.thread_root_id)
                && !self.copy.removed_files.contains(&id)
                && old.message.media.as_ref().is_some_and(|f| {
                    f.id == media.id && f.size == media.size && f.sha256 == media.sha256
                }) {
                store.attachment(self.copy, &old).map(Some)
            } else {
                Ok(None)
            };
        }
    }
}

pub(super) struct Files {
    next: Instant,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            next: Instant::now(),
        }
    }
}

impl Files {
    async fn fetch(
        &mut self,
        client: &Client,
        id: &str,
        bytes: u64,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        // The current server caps each range at 8 MiB. Use the typed client
        // for PoW, request limits and the instance's retry cooldown.
        const BLOCK: u64 = 8 * MIB;
        let mut data = Zeroizing::new(Vec::with_capacity(bytes as usize));
        while (data.len() as u64) < bytes {
            let offset = data.len() as u64;
            let count = (bytes - offset).min(BLOCK);
            sleep_until(self.next).await;
            self.next = Instant::now() + Duration::from_millis(500);
            let mut request = client.api().download_media(id);
            if bytes > BLOCK {
                let end = offset + count - 1;
                request = request
                    .header("Range", Secret::new(format!("bytes={offset}-{end}")))
                    .and_then(|call| call.header("If-Range", Secret::new(format!("\"{id}\""))))
                    .map_err(requests::failure)?;
            }
            let chunk = match request.send().await {
                Err(Error::Api(e)) if matches!(e.api.status, 403 | 404 | 410) => return Ok(None),
                value => Zeroizing::new(value.map_err(requests::failure)?.value),
            };
            if chunk.len() as u64 != count {
                return Err(Exit::Conflict);
            }
            data.extend_from_slice(&chunk);
        }
        Ok(Some(data))
    }

    pub(super) async fn save(
        &mut self,
        client: &Client,
        store: &Store<'_>,
        pending: &mut Pending,
        previous: &mut Option<Previous<'_>>,
        rows: &mut [Saved],
        budget: u64,
    ) -> Result<()> {
        let limit = u64::from(pending.info.file_limit_mib) * MIB;
        if limit == 0 {
            return Ok(());
        }
        // The per-page transfer budget only applies to new downloads. A
        // change in pagination should not evict an already verified file.
        let mut left = 32 * MIB;
        for row in rows {
            let Some(f) = row.message.media.as_ref() else {
                continue;
            };
            let room = budget.saturating_sub(pending.info.file_bytes);
            let Some(n) = size(row).filter(|&n| n <= room.min(limit)) else {
                pending.info.missing_files += 1;
                continue;
            };
            if pending.info.automatic_since.is_some()
                && !f
                    .mime
                    .as_deref()
                    .is_some_and(|mime| mime.starts_with("image/"))
                && f.placeholder.is_none()
            {
                continue;
            }
            let cached = match previous {
                Some(old) => old.get(store, row.message.id, f)?,
                None => None,
            };
            let data = match cached {
                Some(data) => data,
                None if n > left => {
                    pending.info.missing_files += 1;
                    continue;
                }
                None => match self.fetch(client, &f.id, n).await? {
                    Some(data) => {
                        left -= n;
                        data
                    }
                    None => {
                        pending.info.missing_files += 1;
                        continue;
                    }
                },
            };
            store.attach(pending, row, &data)?;
        }
        Ok(())
    }
}

#[cfg(any(unix, windows))]
pub(super) fn extract(
    store: &Store<'_>,
    copy: &CopyInfo,
    id: i64,
    out: &std::path::Path,
) -> Result<()> {
    use rchat_cli_core::files::{self, Name};
    if copy.peer.is_some() {
        return Err(Exit::Disabled);
    }
    #[cfg(unix)]
    let folder = crate::download::folder(out)?;
    let row = store
        .read(copy, id.checked_add(1), None, 1)?
        .pop()
        .filter(|r| r.message.id == id)
        .ok_or(Exit::Missing)?;
    let bytes = store.attachment(copy, &row)?;
    let file = row.message.media.ok_or(Exit::Missing)?;
    let name = Name::received(&file.filename);
    #[cfg(unix)]
    let space = rustix::fs::fstatvfs(&folder).map_err(|_| Exit::Error)?;
    #[cfg(unix)]
    let saved = files::receive(
        &folder,
        &name,
        bytes.as_slice(),
        bytes.len() as u64,
        space.f_bavail.saturating_mul(space.f_frsize),
        super::store::now()?,
    )
    .map_err(|_| Exit::Error)?;
    #[cfg(windows)]
    let saved = files::receive_in(out, &name, bytes.as_slice(), bytes.len() as u64, 16 * MIB)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => Exit::Refused,
            std::io::ErrorKind::StorageFull => Exit::Limit,
            _ => Exit::Error,
        })?;
    if !saved.marked() {
        eprintln!("The file system could not mark this download. Check it before opening.");
    }
    super::display(&serde_json::json!({
        "message_id":id, "name":saved.name(), "bytes":bytes.len(), "marked":saved.marked()
    }))
}
