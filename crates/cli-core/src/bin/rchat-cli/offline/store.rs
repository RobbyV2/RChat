//! The sealed index is the commit point. Each edition has a random file name
//! and independently authenticated, newest-first blocks. A cancelled refresh
//! never changes the previous edition. No plaintext is written, even to a temp file.
use super::{Exit, LocalAccount, Result, Scope, Target, bulk::Saved, media, peer};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use rchat_client::StorageVault;
use rchat_crypto::{hash::sha256, random};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const INDEX: &str = "index";
pub(super) const MAX_COPIES: usize = 4096;
const MAX_ACCOUNT: u64 = 2 * 1024 * 1024 * 1024;
const MAX_BLOCK: usize = 8 * 1024 * 1024;
const MAX_SEALED: usize = 16 * 1024 * 1024 + 1024;
// The high bit distinguishes a sealed file payload from a message block.
// Existing editions only contain message blocks and remain readable.
const PAYLOAD: u32 = 1 << 31;

pub(super) fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Exit::Error)?
        .as_secs())
}

pub(super) fn folder(local: &LocalAccount) -> Result<(PathBuf, String)> {
    // The primary client directory may also hold other origins. Include
    // the full user and pinned instance even for that legacy layout.
    let id = local.id.as_deref().ok_or(Exit::SignIn)?;
    let site = local.instance_id.as_deref().ok_or(Exit::SignIn)?;
    let identity = serde_json::to_vec(&(&local.origin, site, id)).map_err(|_| Exit::Error)?;
    let key = format!("offline-v1-{}", URL_SAFE_NO_PAD.encode(sha256(&identity)));
    Ok((local.data_dir.join(&key), key))
}

fn private(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o077 == 0
            && (!meta.is_file() || meta.nlink() == 1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(any(unix, windows)))]
    {
        !meta.is_symlink()
    }
}

fn open(path: &Path, lock: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !private(&meta) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn lock(dir: &Path, wait: bool) -> Result<File> {
    let meta = dir.symlink_metadata().map_err(|_| Exit::Error)?;
    if !meta.is_dir() || !private(&meta) {
        return Err(Exit::Refused);
    }
    let lock = open(&dir.join("lock"), true).map_err(|_| Exit::Refused)?;
    if wait {
        lock.lock().map_err(|_| Exit::Error)?;
    } else {
        lock.try_lock().map_err(|_| Exit::Busy)?;
    }
    Ok(lock)
}

fn sync(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|_| Exit::Error)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub(super) fn purge(local: &LocalAccount) -> Result<()> {
    let (dir, _) = folder(local)?;
    if !dir.try_exists().map_err(|_| Exit::Error)? {
        return Ok(());
    }
    // Signing out has already revoked the session. Let any in-flight
    // operation unwind before removing this account's private directory.
    let guard = lock(&dir, true)?;
    drop(guard);
    fs::remove_dir_all(&dir).map_err(|_| Exit::Error)?;
    sync(&local.data_dir)
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct CopyInfo {
    target: Target,
    file: String,
    blocks: u64,
    pub(super) bytes: u64,
    messages: u64,
    omitted: u64,
    oldest: Option<i64>,
    pub(super) newest: Option<i64>,
    pub(super) synced_at: u64,
    pub(super) denied: bool,
    #[serde(default)]
    pub(super) sensitive: Option<bool>,
    #[serde(default)]
    pub(super) peer: Option<peer::Origin>,
    // Only the sealed index and message blocks carry the approving device id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) device_id: Option<String>,
    #[serde(default)]
    pub(super) files: u64,
    #[serde(default)]
    pub(super) file_bytes: u64,
    #[serde(default)]
    pub(super) missing_files: u64,
    #[serde(default)]
    pub(super) file_limit_mib: u8,
    #[serde(default)]
    pub(super) roots: usize,
    // None means explicitly kept. Only automatic copies can age out.
    #[serde(default)]
    pub(super) automatic_since: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) withdrawn: BTreeSet<i64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) edits: BTreeSet<i64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) removed_files: BTreeSet<i64>,
}

impl CopyInfo {
    pub(super) fn hidden(&self, id: i64, root: Option<i64>) -> bool {
        self.denied
            || self.withdrawn.contains(&id)
            || self.edits.contains(&id)
            || root.is_some_and(|r| self.withdrawn.contains(&r))
    }

    pub(super) fn target(&self) -> &Target {
        &self.target
    }

    pub(super) fn describe(&self) -> Value {
        json!({
            "place": self.target.scope.place(), "label": self.target.label,
            "bytes": self.bytes, "messages": self.messages, "omitted": self.omitted,
            "oldest": self.oldest, "newest": self.newest, "synced_at": self.synced_at,
            "peer": self.peer, "files": self.files, "file_bytes": self.file_bytes,
            "sensitive": self.sensitive,
            "missing_files": self.missing_files, "file_limit_mib": self.file_limit_mib,
            "retention": if self.automatic_since.is_some() { "automatic" } else { "manual" },
            "state": if self.denied { "unavailable" } else { "ready" }
        })
    }

    fn record(&self, block: u64) -> String {
        format!("{}:{}:{block}", self.target.scope.wire(), self.file)
    }

    fn stale(&self, now: u64) -> bool {
        let Some(opened) = self.automatic_since else {
            return false;
        };
        let (recent, days) = match self.target.scope {
            Scope::Channel(_) => (opened, 30),
            Scope::Dm(_) => (
                opened.max(self.newest.unwrap_or_default().max(0) as u64),
                90,
            ),
            Scope::Peer(_) => return false,
        };
        now.saturating_sub(recent) > days * 86_400
    }
}

pub(super) struct Pending {
    file: NamedTempFile,
    pub(super) info: CopyInfo,
    available: u64,
    before: Option<i64>,
}

pub(super) trait Row: Serialize + serde::de::DeserializeOwned {
    fn allowed(&self, scope: Scope) -> bool;
    fn device_id(&self) -> Option<&str> {
        None
    }
    fn id(&self) -> i64;
    fn root(&self) -> Option<i64>;
    fn created(&self) -> i64;
}

impl Pending {
    pub(super) fn progress(&self) {
        eprintln!(
            "{}  {} saved, {} omitted, {} bytes",
            self.info.target.scope.place(),
            self.info.messages,
            self.info.omitted,
            self.info.bytes
        );
    }
}

pub(super) struct Store<'a> {
    dir: PathBuf,
    key: String,
    origin: String,
    username: Option<String>,
    vault: &'a dyn StorageVault,
    guard: Option<File>,
    revision: [u8; 32],
    pub(super) copies: Vec<CopyInfo>,
}

fn edition(name: &str) -> bool {
    name.strip_suffix(".copy")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn staging(dir: &Path) -> Result<NamedTempFile> {
    let file = tempfile::Builder::new()
        .prefix("staging-")
        .rand_bytes(16)
        .suffix(".part")
        .tempfile_in(dir)
        .map_err(|_| Exit::Error)?;
    #[cfg(any(unix, windows))]
    file.as_file().try_lock().map_err(|_| Exit::Busy)?;
    Ok(file)
}

impl<'a> Store<'a> {
    pub(super) fn open(local: &LocalAccount, vault: &'a dyn StorageVault) -> Result<Self> {
        let (dir, key) = folder(local)?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => sync(&local.data_dir)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(Exit::Error),
        }
        let guard = lock(&dir, false)?;
        let mut store = Self {
            dir,
            key,
            origin: local.origin.clone(),
            username: local.username.clone(),
            vault,
            guard: Some(guard),
            revision: [0; 32],
            copies: vec![],
        };
        match open(&store.dir.join(INDEX), false) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_SEALED as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Exit::Error)?;
                let plain = vault
                    .open(&store.key, INDEX, &bytes)
                    .map_err(|_| Exit::Refused)?;
                store.revision = sha256(&bytes);
                store.copies = serde_json::from_slice(&plain).map_err(|_| Exit::Error)?;
                if store.copies.len() > MAX_COPIES
                    || store.copies.iter().any(|c| {
                        !edition(&c.file)
                            || c.bytes > MAX_ACCOUNT
                            || c.file_bytes > c.bytes
                            || c.file_limit_mib > 16
                            || c.device_id.as_ref().is_some_and(|id| {
                                !matches!(c.target.scope, Scope::Dm(_))
                                    || id.is_empty()
                                    || id.len() > 512
                            })
                            || match (&c.target.scope, &c.peer) {
                                (Scope::Peer(_), Some(origin)) => {
                                    origin.scope().ok() != Some(c.target.scope)
                                }
                                (Scope::Peer(_), None) | (_, Some(_)) => true,
                                _ => false,
                            }
                    })
                {
                    return Err(Exit::Refused);
                }
                store.clean(false)?;
                let time = now()?;
                if store.copies.iter().any(|copy| copy.stale(time)) {
                    let mut next = store.copies.clone();
                    next.retain(|copy| !copy.stale(time));
                    store.save(next)?;
                    store.clean(false)?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                store.clean(true)?;
                store.save(vec![])?;
            }
            Err(_) => return Err(Exit::Refused),
        }
        Ok(store)
    }

    pub(super) fn owns_device(&self, client: &super::Client, username: &str) -> bool {
        client.origin() == self.origin
            && client.data_dir() == self.dir.parent()
            && self.username.as_deref() == Some(username)
    }

    // A background refresh releases the account lock while paging the site.
    // On commit, even a single foreground change invalidates this snapshot.
    #[cfg(any(unix, windows))]
    pub(super) fn background(&mut self) {
        self.guard = None;
    }

    fn check_revision(&mut self) -> Result<()> {
        if self.guard.is_some() {
            return Ok(());
        }
        let guard = lock(&self.dir, false)?;
        let mut bytes = Vec::new();
        open(&self.dir.join(INDEX), false)
            .map_err(|_| Exit::Refused)?
            .take(MAX_SEALED as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Exit::Error)?;
        if self.revision != sha256(&bytes) {
            return Err(Exit::Busy);
        }
        self.guard = Some(guard);
        Ok(())
    }

    // A crash may leave an encrypted temp file or an unreferenced edition.
    // Never discard editions if the index went missing or failed authentication.
    fn clean(&self, missing: bool) -> Result<()> {
        let active: HashSet<_> = self.copies.iter().map(|c| c.file.as_str()).collect();
        for entry in fs::read_dir(&self.dir).map_err(|_| Exit::Error)? {
            let entry = entry.map_err(|_| Exit::Error)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let staged = name
                .strip_prefix("staging-")
                .and_then(|s| s.strip_suffix(".part"))
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_alphanumeric()));
            if staged || (edition(name) && !active.contains(name)) {
                if missing && !staged {
                    return Err(Exit::Refused);
                }
                #[cfg(any(unix, windows))]
                if staged {
                    let Ok(file) = open(&entry.path(), false) else {
                        continue;
                    };
                    if file.try_lock().is_err() {
                        continue;
                    }
                }
                fs::remove_file(entry.path()).map_err(|_| Exit::Error)?;
            }
        }
        Ok(())
    }

    fn save(&mut self, next: Vec<CopyInfo>) -> Result<()> {
        self.check_revision()?;
        let raw = Zeroizing::new(serde_json::to_vec(&next).map_err(|_| Exit::Error)?);
        let bytes = self
            .vault
            .seal(&self.key, INDEX, &raw)
            .map_err(|_| Exit::Refused)?;
        let mut file = staging(&self.dir)?;
        file.write_all(&bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| Exit::Error)?;
        file.persist(self.dir.join(INDEX))
            .map_err(|_| Exit::Error)?;
        self.copies = next;
        self.revision = sha256(&bytes);
        sync(&self.dir)
    }

    pub(super) fn deny(&mut self, scope: Scope) -> Result<()> {
        self.deny_matching(|copy| copy.target.scope == scope)
    }

    // Approval belongs to one native device. Learning it has been replaced
    // or revoked affects every copy it opened, even during a single-DM refresh.
    pub(super) fn deny_other_devices(&mut self, active: Option<&str>) -> Result<()> {
        self.deny_matching(|copy| copy.device_id.is_some() && copy.device_id.as_deref() != active)
    }

    fn deny_matching(&mut self, matches: impl Fn(&CopyInfo) -> bool) -> Result<()> {
        if !self
            .copies
            .iter()
            .any(|copy| matches(copy) && (!copy.denied || copy.automatic_since.is_some()))
        {
            return Ok(());
        }
        let mut next = self.copies.clone();
        let mut remove = Vec::new();
        next.retain_mut(|copy| {
            if !matches(copy) {
                return true;
            }
            if copy.automatic_since.is_some() {
                remove.push(copy.file.clone());
                return false;
            }
            copy.denied = true;
            true
        });
        self.save(next)?;
        for file in remove {
            fs::remove_file(self.dir.join(file)).map_err(|_| Exit::Error)?;
        }
        sync(&self.dir)
    }

    pub(super) fn update(&mut self, change: impl FnMut(&mut CopyInfo)) -> Result<()> {
        let mut next = self.copies.clone();
        next.iter_mut().for_each(change);
        self.save(next)
    }

    pub(super) fn disable_hosted(&mut self) -> Result<()> {
        if self.copies.iter().any(|c| c.peer.is_none() && !c.denied) {
            self.update(|copy| copy.denied |= copy.peer.is_none())?;
        }
        Ok(())
    }

    pub(super) fn viewed(&mut self, scope: Scope) -> Result<()> {
        if let Some(i) = self
            .copies
            .iter()
            .position(|c| c.target.scope == scope && c.automatic_since.is_some() && !c.denied)
        {
            let mut next = self.copies.clone();
            next[i].automatic_since = Some(now()?);
            self.save(next)?;
        }
        Ok(())
    }

    pub(super) fn release(&mut self, scope: Scope) -> Result<()> {
        let mut next = self.copies.clone();
        let index = next
            .iter()
            .position(|c| c.target.scope == scope)
            .ok_or(Exit::Missing)?;
        let old = next.remove(index);
        self.save(next)?;
        fs::remove_file(self.dir.join(old.file)).map_err(|_| Exit::Error)?;
        sync(&self.dir)
    }

    pub(super) fn remove_peer(&mut self, slot: &str) -> Result<()> {
        let mut next = self.copies.clone();
        next.retain(|copy| !copy.peer.as_ref().is_some_and(|origin| origin.slot == slot));
        if next.len() != self.copies.len() {
            self.save(next)?;
            self.clean(false)?;
            sync(&self.dir)?;
        }
        Ok(())
    }

    // All imported copies acquire names before one index replacement. If a
    // persist fails, clean() reaps the unreferenced encrypted files next time.
    pub(super) fn insert_all(&mut self, pending: Vec<Pending>) -> Result<()> {
        self.check_revision()?;
        if self.copies.len() + pending.len() > MAX_COPIES {
            return Err(Exit::Limit);
        }
        let mut scopes = BTreeSet::new();
        let mut available = MAX_ACCOUNT;
        for copy in self.copies.iter().chain(pending.iter().map(|p| &p.info)) {
            if !scopes.insert(copy.target.scope) {
                return Err(Exit::Conflict);
            }
            available = available.checked_sub(copy.bytes).ok_or(Exit::Limit)?;
        }
        let mut next = self.copies.clone();
        for Pending { file, mut info, .. } in pending {
            info.synced_at = now()?;
            file.as_file().sync_all().map_err(|_| Exit::Error)?;
            file.persist_noclobber(self.dir.join(&info.file))
                .map_err(|_| Exit::Error)?;
            next.push(info);
        }
        next.sort_by_key(|copy| copy.target.scope);
        sync(&self.dir)?;
        self.save(next)
    }

    pub(super) fn start(&self, target: Target) -> Result<Pending> {
        let mut available = MAX_ACCOUNT;
        let mut count = 0;
        for copy in &self.copies {
            if copy.target.scope != target.scope {
                available = available.checked_sub(copy.bytes).ok_or(Exit::Limit)?;
                count += 1;
            }
        }
        if count >= MAX_COPIES || target.label.len() > 1024 {
            return Err(Exit::Limit);
        }
        let id = u128::from_be_bytes(random::array().map_err(|_| Exit::Error)?);
        Ok(Pending {
            file: staging(&self.dir)?,
            info: CopyInfo {
                target,
                file: format!("{id:032x}.copy"),
                blocks: 0,
                bytes: 0,
                messages: 0,
                omitted: 0,
                oldest: None,
                newest: None,
                synced_at: 0,
                denied: false,
                sensitive: None,
                peer: None,
                device_id: None,
                files: 0,
                file_bytes: 0,
                missing_files: 0,
                file_limit_mib: 0,
                roots: 0,
                automatic_since: None,
                withdrawn: BTreeSet::new(),
                edits: BTreeSet::new(),
                removed_files: BTreeSet::new(),
            },
            available,
            before: None,
        })
    }

    pub(super) fn append<T: Row>(
        &self,
        pending: &mut Pending,
        rows: &[T],
        omitted: usize,
    ) -> Result<()> {
        // This is shared by the downloader, peer snapshots and imports. A
        // caller must never bypass the persistence checks with a raw SDK row.
        for row in rows {
            if !row.allowed(pending.info.target.scope)
                || row.id() <= 0
                || pending.before.is_some_and(|before| row.id() >= before)
            {
                return Err(Exit::Refused);
            }
            if let Some(id) = row.device_id() {
                if !matches!(pending.info.target.scope, Scope::Dm(_))
                    || id.is_empty()
                    || id.len() > 512
                    || pending
                        .info
                        .device_id
                        .as_deref()
                        .is_some_and(|old| old != id)
                {
                    return Err(Exit::Refused);
                }
                pending.info.device_id.get_or_insert_with(|| id.to_owned());
            }
            pending.before = Some(row.id());
        }
        pending.info.omitted += omitted as u64;
        for block in rows.chunks(500) {
            self.block(pending, block)?;
        }
        Ok(())
    }

    fn block<T: Row>(&self, pending: &mut Pending, rows: &[T]) -> Result<()> {
        let raw = Zeroizing::new(serde_json::to_vec(rows).map_err(|_| Exit::Error)?);
        if raw.len() > MAX_BLOCK {
            if rows.len() == 1 {
                return Err(Exit::Limit);
            }
            drop(raw);
            let (first, second) = rows.split_at(rows.len() / 2);
            self.block(pending, first)?;
            return self.block(pending, second);
        }
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&raw).map_err(|_| Exit::Error)?;
        let compressed = Zeroizing::new(encoder.finish().map_err(|_| Exit::Error)?);
        let info = &mut pending.info;
        let sealed = self
            .vault
            .seal(&self.key, &info.record(info.blocks), &compressed)
            .map_err(|_| Exit::Refused)?;
        Self::write(pending, &sealed, 0)?;
        let info = &mut pending.info;
        info.blocks += 1;
        info.messages += rows.len() as u64;
        for row in rows {
            info.roots += usize::from(row.root().is_none());
            let time = row.created();
            info.oldest = Some(info.oldest.map_or(time, |n| n.min(time)));
            info.newest = Some(info.newest.map_or(time, |n| n.max(time)));
        }
        Ok(())
    }

    fn write(pending: &mut Pending, sealed: &[u8], flag: u32) -> Result<()> {
        pending.info.bytes += sealed.len() as u64 + 4;
        if sealed.len() > MAX_SEALED || pending.info.bytes > pending.available {
            eprintln!(
                "Offline copies have reached the 2 GiB account limit. Release a copy to make space."
            );
            return Err(Exit::Limit);
        }
        #[cfg(unix)]
        let available = {
            let space = rustix::fs::fstatvfs(pending.file.as_file()).map_err(|_| Exit::Error)?;
            space.f_bavail.saturating_mul(space.f_frsize)
        };
        #[cfg(windows)]
        let available =
            rchat_cli_windows::free_bytes(pending.file.path().parent().ok_or(Exit::Error)?)
                .map_err(|_| Exit::Error)?;
        #[cfg(any(unix, windows))]
        if available < 500_000_000 + sealed.len() as u64 + 4 {
            eprintln!("Less than 500 MB would remain free. Free space and retry the download.");
            return Err(Exit::Limit);
        }
        pending
            .file
            .write_all(&(sealed.len() as u32 | flag).to_be_bytes())
            .and_then(|()| pending.file.write_all(sealed))
            .map_err(|_| Exit::Error)?;
        Ok(())
    }

    pub(super) fn attach(
        &self,
        pending: &mut Pending,
        row: &mut Saved,
        bytes: &[u8],
    ) -> Result<()> {
        if !row.allowed(pending.info.target.scope) {
            return Err(Exit::Refused);
        }
        let attachment = media::Attachment::new(row, bytes, pending.info.bytes)?;
        let key = attachment.record(&pending.info.file, row);
        let sealed = self
            .vault
            .seal(&self.key, &key, bytes)
            .map_err(|_| Exit::Refused)?;
        Self::write(pending, &sealed, PAYLOAD)?;
        pending.info.files += 1;
        pending.info.file_bytes += bytes.len() as u64;
        row.offline_file = Some(attachment);
        Ok(())
    }

    pub(super) fn commit(&mut self, pending: Pending) -> Result<CopyInfo> {
        self.check_revision()?;
        let Pending { file, mut info, .. } = pending;
        info.synced_at = now()?;
        file.as_file().sync_all().map_err(|_| Exit::Error)?;
        file.persist_noclobber(self.dir.join(&info.file))
            .map_err(|_| Exit::Error)?;
        sync(&self.dir)?;
        let mut next = self.copies.clone();
        let old = next
            .iter()
            .position(|c| c.target.scope == info.target.scope)
            .map(|i| next.remove(i));
        next.push(info.clone());
        next.sort_by_key(|c| c.target.scope);
        self.save(next)?;
        if let Some(old) = old {
            fs::remove_file(self.dir.join(old.file)).map_err(|_| Exit::Error)?;
            sync(&self.dir)?;
        }
        Ok(info)
    }

    fn current(&self, info: &CopyInfo) -> Result<File> {
        if info.denied
            || !self.copies.iter().any(|c| {
                c.file == info.file
                    && !c.denied
                    && c.device_id == info.device_id
                    && c.withdrawn == info.withdrawn
                    && c.edits == info.edits
                    && c.removed_files == info.removed_files
            })
        {
            eprintln!("This copy is unavailable. Refresh it to check access.");
            return Err(Exit::Refused);
        }
        let file = open(&self.dir.join(&info.file), false).map_err(|_| Exit::Refused)?;
        if file.metadata().map_err(|_| Exit::Error)?.len() != info.bytes {
            return Err(Exit::Refused);
        }
        Ok(file)
    }

    fn header(file: &mut File) -> Result<(bool, usize)> {
        let mut len = [0; 4];
        file.read_exact(&mut len).map_err(|_| Exit::Refused)?;
        let value = u32::from_be_bytes(len);
        let len = (value & !PAYLOAD) as usize;
        if !(1..=MAX_SEALED).contains(&len) {
            return Err(Exit::Refused);
        }
        Ok((value & PAYLOAD != 0, len))
    }

    pub(super) fn attachment(&self, info: &CopyInfo, row: &Saved) -> Result<Zeroizing<Vec<u8>>> {
        if info.hidden(row.message.id, row.message.thread_root_id)
            || info.removed_files.contains(&row.message.id)
        {
            return Err(Exit::Refused);
        }
        let payload = row.offline_file.as_ref().ok_or(Exit::Missing)?;
        let mut file = self.current(info)?;
        file.seek(SeekFrom::Start(payload.offset))
            .map_err(|_| Exit::Refused)?;
        let (true, len) = Self::header(&mut file)? else {
            return Err(Exit::Refused);
        };
        let mut stored = vec![0; len];
        file.read_exact(&mut stored).map_err(|_| Exit::Refused)?;
        let bytes = self
            .vault
            .open(&self.key, &payload.record(&info.file, row), &stored)
            .map_err(|_| Exit::Refused)?;
        if &media::Attachment::new(row, &bytes, payload.offset)? != payload {
            return Err(Exit::Refused);
        }
        Ok(bytes)
    }

    pub(super) fn pages<T: Row>(
        &self,
        info: &CopyInfo,
    ) -> Result<impl Iterator<Item = Result<Vec<T>>> + use<'a, T>> {
        let mut file = self.current(info)?;
        let info = info.clone();
        let vault = self.vault;
        let key = self.key.clone();
        Ok((0..info.blocks).map(move |block| {
            let len = loop {
                let (payload, len) = Self::header(&mut file)?;
                if !payload {
                    break len;
                }
                file.seek(SeekFrom::Current(len as i64))
                    .map_err(|_| Exit::Refused)?;
            };
            let mut stored = vec![0; len];
            file.read_exact(&mut stored).map_err(|_| Exit::Refused)?;
            let compressed = vault
                .open(&key, &info.record(block), &stored)
                .map_err(|_| Exit::Refused)?;
            let mut raw = Zeroizing::new(Vec::new());
            DeflateDecoder::new(compressed.as_slice())
                .take(MAX_BLOCK as u64 + 1)
                .read_to_end(&mut raw)
                .map_err(|_| Exit::Refused)?;
            if raw.len() > MAX_BLOCK {
                return Err(Exit::Refused);
            }
            let rows: Vec<T> = serde_json::from_slice(&raw).map_err(|_| Exit::Refused)?;
            if rows.iter().any(|row| {
                !row.allowed(info.target.scope)
                    || row
                        .device_id()
                        .is_some_and(|id| info.device_id.as_deref() != Some(id))
            }) {
                return Err(Exit::Refused);
            }
            Ok(rows)
        }))
    }

    pub(super) fn read(
        &self,
        info: &CopyInfo,
        before: Option<i64>,
        thread: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Saved>> {
        let mut rows = self.read_rows::<Saved>(info, before, thread, limit)?;
        for row in &mut rows {
            row.for_display();
            if info.removed_files.contains(&row.message.id) {
                row.message.media = None;
                row.offline_file = None;
            }
        }
        Ok(rows)
    }

    pub(super) fn read_peer(
        &self,
        info: &CopyInfo,
        before: Option<i64>,
        thread: Option<i64>,
        limit: usize,
    ) -> Result<Vec<peer::Post>> {
        self.read_rows(info, before, thread, limit)
    }

    fn read_rows<T: Row>(
        &self,
        info: &CopyInfo,
        before: Option<i64>,
        thread: Option<i64>,
        limit: usize,
    ) -> Result<Vec<T>> {
        let mut rows = Vec::new();
        let mut bytes = 2;
        'blocks: for page in self.pages::<T>(info)? {
            for row in page? {
                if before.is_some_and(|id| row.id() >= id)
                    || info.hidden(row.id(), row.root())
                    || thread.is_some_and(|id| row.id() != id && row.root() != Some(id))
                {
                    continue;
                }
                let encoded = Zeroizing::new(serde_json::to_vec(&row).map_err(|_| Exit::Error)?);
                bytes += encoded.len() + usize::from(!rows.is_empty());
                if bytes > MAX_BLOCK {
                    break 'blocks;
                }
                rows.push(row);
                if rows.len() == limit {
                    break 'blocks;
                }
            }
        }
        rows.reverse();
        Ok(rows)
    }
}
