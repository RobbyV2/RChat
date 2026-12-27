//! Save attachments only from messages the selected account can read. A remote
//! filename never becomes a path, and a download never launches a viewer.
use super::{Exit, Result};
use std::path::PathBuf;

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    target: Target,
    /// Directory for message or files downloads. Defaults to the current directory.
    #[arg(long, global = true, value_name = "DIR")]
    out: Option<PathBuf>,
    /// Allow verified peer downloads over a direct connection, exposing this IP to peers.
    #[cfg(target_os = "linux")]
    #[arg(long, global = true, value_name = "IP")]
    peer_interface: Option<std::net::IpAddr>,
}

#[derive(clap::Subcommand)]
enum Target {
    #[command(flatten)]
    Offline(crate::offline::Download),
    /// Save an attachment by numeric message id or a message link on this instance.
    Message { message: Reference },
    /// Save attachments from the history of a channel, DM or thread, newest first.
    Files {
        place: String,
        #[command(flatten)]
        history: History,
    },
}

#[derive(clap::Args, Clone, Copy, Default)]
struct History {
    /// Only messages older than this ID. Use the last saved message ID to continue.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    before: Option<i64>,
    /// Only messages newer than this ID.
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
    after: Option<i64>,
    /// Stop after this many attachments, including unavailable ones.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    limit: Option<u64>,
}

#[cfg_attr(not(any(unix, windows)), allow(dead_code))]
#[derive(Clone)]
struct Reference {
    id: i64,
    link: Option<url::Url>,
}

impl std::str::FromStr for Reference {
    type Err = &'static str;

    fn from_str(raw: &str) -> std::result::Result<Self, Self::Err> {
        const INVALID: &str = "Expected a positive message id or a local RChat message link.";
        if raw.contains("://") {
            let link = crate::messages::Link::parse(raw).ok_or(INVALID)?;
            return Ok(Self {
                id: link.message.ok_or(INVALID)?,
                link: Some(link.url),
            });
        }
        let id = raw
            .parse::<i64>()
            .ok()
            .filter(|&id| id > 0)
            .ok_or(INVALID)?;
        Ok(Self { id, link: None })
    }
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    if let Target::Offline(download) = args.target {
        #[cfg(target_os = "linux")]
        if args.peer_interface.is_some() {
            eprintln!("Use --peer-interface with download message or download files.");
            return Err(Exit::Usage);
        }
        if args.out.is_some() {
            eprintln!(
                "Offline copies go in the selected account's data folder. Use --out with download message or download files."
            );
            return Err(Exit::Usage);
        }
        return crate::offline::run(download.into(), instance, account, data_dir, guest).await;
    }
    if let Target::Files { history, .. } = &args.target
        && let (Some(before), Some(after)) = (history.before, history.after)
        && before <= after
    {
        eprintln!("Choose a --before ID greater than the --after ID.");
        return Err(Exit::Usage);
    }
    #[cfg(any(unix, windows))]
    {
        transfer::run(args, instance, account, data_dir, guest).await
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (args, instance, account, data_dir, guest);
        eprintln!("Safe attachment downloads are unavailable on this platform.");
        Err(Exit::Disabled)
    }
}

#[cfg(unix)]
pub(crate) use transfer::folder;

#[cfg(any(unix, windows))]
mod transfer {
    use super::{Args, Exit, History, PathBuf, Result, Target};
    use crate::{
        Client,
        messages::{Conversation, Destination, display, home, locate, valid_media_id},
        requests,
    };
    use rchat_cli_core::{
        api,
        files::{self, Name, Saved},
    };
    use rchat_client::{
        Secret,
        wire::{MediaKind, MediaRef, Message},
    };
    use rchat_crypto::hash::Sha256Stream;
    #[cfg(unix)]
    use rustix::fs::{Mode, OFlags, fstatvfs, open, openat};
    use serde_json::json;
    use std::{
        fs::File,
        io::{self, Cursor, Read},
        path::Path,
        time::Duration,
    };
    #[cfg(unix)]
    use std::{
        os::unix::fs::MetadataExt,
        time::{SystemTime, UNIX_EPOCH},
    };
    use tokio::sync::mpsc;
    use zeroize::Zeroizing;

    #[cfg(unix)]
    pub(crate) fn folder(path: &Path) -> Result<File> {
        if path.as_os_str().is_empty() {
            return Err(Exit::Usage);
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut dir = open(".", flags, Mode::empty()).map_err(|_| Exit::Usage)?;
        for component in path.components() {
            dir = openat(&dir, component.as_os_str(), flags, Mode::empty())
                .map_err(|_| Exit::Usage)?;
        }
        let folder = File::from(dir);
        let meta = folder.metadata().map_err(|_| Exit::Usage)?;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(Exit::Refused);
        }
        Ok(folder)
    }

    #[cfg(windows)]
    fn folder(path: &Path) -> Result<PathBuf> {
        use std::path::{Component, Prefix};
        if path.as_os_str().is_empty() {
            return Err(Exit::Usage);
        }
        let path = std::path::absolute(path).map_err(|_| Exit::Usage)?;
        if !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(Exit::Refused);
        }
        // Do not follow ancestors here. receive_in checks and holds each
        // component against replacement before it touches an output file.
        Ok(path)
    }

    pub(super) async fn run(
        args: Args,
        instance: Option<String>,
        account: Option<String>,
        data_dir: Option<PathBuf>,
        guest: bool,
    ) -> Result<()> {
        let folder = folder(args.out.as_deref().unwrap_or(Path::new("."))).inspect_err(|_| {
            eprintln!("Choose an existing directory you own with --out. Links and directories writable by others are refused.");
        })?;
        let address = match &args.target {
            Target::Files { place, .. } => Some(Destination::parse(place)?),
            _ => None,
        };
        let (operation, link) = match &args.target {
            Target::Message { message } => ("message_lookup", message.link.as_ref()),
            Target::Files { .. } => {
                let address = address.as_ref().ok_or(Exit::Usage)?;
                (address.operation(false), address.url())
            }
            Target::Offline(_) => return Err(Exit::Usage),
        };
        let entry = api::entry(false, operation).ok_or(Exit::Error)?;
        let client = requests::connect_for(
            &entry,
            instance.as_deref(),
            account.as_deref(),
            data_dir,
            guest,
            link,
        )
        .await?;
        let output = Output {
            folder,
            #[cfg(target_os = "linux")]
            peer_interface: args.peer_interface,
        };
        match args.target {
            Target::Files { history, .. } => {
                let place = address.ok_or(Exit::Usage)?.resolve(&client, false).await?;
                let mut chat = Conversation {
                    client,
                    place,
                    device: None,
                };
                let result = output.history(&mut chat, history).await;
                if let Some(device) = chat.device {
                    device.close().await;
                }
                result
            }
            Target::Message { message } => {
                output
                    .message(client, message.id, message.link.as_ref())
                    .await
            }
            Target::Offline(_) => Err(Exit::Usage),
        }
    }

    struct Output {
        #[cfg(unix)]
        folder: File,
        #[cfg(windows)]
        folder: PathBuf,
        #[cfg(target_os = "linux")]
        peer_interface: Option<std::net::IpAddr>,
    }

    impl Output {
        async fn message(&self, client: Client, id: i64, link: Option<&url::Url>) -> Result<()> {
            let (place, parent) = locate(&client, id, link).await?;
            let mut chat = Conversation {
                client,
                place,
                device: None,
            };
            let message = chat.at(id).await?;
            if home(message.channel_id, message.dm_id)? != parent {
                return Err(Exit::Refused);
            }
            let result = self.save(&mut chat, &message).await;
            if let Some(device) = chat.device {
                device.close().await;
            }
            result
        }

        async fn history(&self, chat: &mut Conversation, history: History) -> Result<()> {
            let parent = chat.parent().await?;
            let mut before = history.before;
            let mut saved = 0_u64;
            let mut skipped = 0_u64;
            let result = async {
                loop {
                    let messages = chat.history(before, None, Some(100)).await?;
                    let Some(first) = messages.first() else { break };
                    // Validate the entire sorted page before acting on any of it.
                    if first.id <= 0
                        || messages.len() > 100
                        || messages
                            .iter()
                            .any(|m| home(m.channel_id, m.dm_id) != Ok(parent))
                        || messages.windows(2).any(|w| w[0].id >= w[1].id)
                        || before.is_some_and(|id| messages.iter().any(|m| m.id >= id))
                    {
                        eprintln!("The instance returned inconsistent message history.");
                        return Err(Exit::Error);
                    }
                    before = Some(first.id);
                    for message in messages.iter().rev() {
                        // The server's after query walks in the opposite direction.
                        // Apply the lower bound locally to keep newest-first ordering.
                        if history.after.is_some_and(|id| message.id <= id) {
                            return Ok(());
                        }
                        if message.media.is_none()
                            && message.e2ee.as_ref().is_none_or(|e| e.media.is_none())
                        {
                            continue;
                        }
                        match self.save(chat, message).await {
                            Ok(()) => saved += 1,
                            Err(Exit::Missing | Exit::Disabled | Exit::Refused) => skipped += 1,
                            Err(exit) => return Err(exit),
                        }
                        if history.limit == Some(saved + skipped) {
                            return Ok(());
                        }
                    }
                    // Older sites may return short pages before the end of history.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Ok(())
            }
            .await;
            if skipped > 0 || (saved > 0 && result.is_err()) {
                eprintln!(
                    "Saved {saved} file(s). Skipped {skipped} unavailable or unsupported attachment(s)."
                );
                return Err(Exit::Partial);
            }
            result
        }

        async fn save(&self, chat: &mut Conversation, message: &Message) -> Result<()> {
            if !chat.matches(message) {
                return Err(Exit::Refused);
            }
            let client = chat.client.clone();
            let (media, bytes) = attachment(message, client.server_time_ms() / 1000)?;
            let file = if message.e2ee.is_some() {
                if client.data_dir().is_none() {
                    return Err(Exit::Refused);
                }
                let opened = chat
                    .device()
                    .await?
                    .decrypt_dm_with_file(message)
                    .await
                    .map_err(file_error)?;
                Some(opened.file.ok_or(Exit::Refused)?)
            } else {
                None
            };
            let (name, bytes) = match &file {
                Some(file) => (Name::received(file.filename()), file.size()),
                None => (Name::received(&media.filename), bytes),
            };
            #[cfg(unix)]
            let save = {
                let space = fstatvfs(&self.folder).map_err(|_| Exit::Error)?;
                let mut budget = space.f_bavail.saturating_mul(space.f_frsize);
                if media.kind == MediaKind::P2p {
                    // Peer transfers also have a private copy until verification completes.
                    budget /= 2;
                }
                if bytes > budget {
                    eprintln!("There is not enough disk space to save this attachment.");
                    return Err(Exit::Limit);
                }
                let folder = self.folder.try_clone().map_err(|_| Exit::Error)?;
                move |input: Box<dyn Read + Send>| {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default();
                    files::receive(&folder, &name, input, bytes, budget, now.as_secs())
                }
            };
            #[cfg(windows)]
            let save = {
                let folder = self.folder.clone();
                move |input: Box<dyn Read + Send>| {
                    files::receive_in(&folder, &name, input, bytes, bytes)
                }
            };
            let saved = match media.kind {
                MediaKind::Server => {
                    let (send, recv) = mpsc::channel(1);
                    let writer = tokio::task::spawn_blocking(move || {
                        save(Box::new(Blocks {
                            data: Cursor::default(),
                            recv,
                        }))
                    });
                    let transfer = async {
                        match file {
                            Some(file) => encrypted(file, &send).await?,
                            None => fetch(&client, media, bytes, &send).await?,
                        }
                        // Only the final marker allows publication. A deadline can
                        // pass during a transfer even if all the bytes arrived.
                        attachment(message, client.server_time_ms() / 1000)?;
                        send.send(Block::default()).await.map_err(|_| Exit::Error)
                    }
                    .await;
                    drop(send);
                    let result = writer.await.map_err(|_| Exit::Error)?;
                    // A failed writer closes the channel. Preserve its disk
                    // error unless the transfer itself ended prematurely.
                    if !matches!(&result, Err(err) if err.kind() != io::ErrorKind::UnexpectedEof) {
                        transfer?;
                    }
                    result
                }
                MediaKind::P2p => {
                    let file = self.peer(&client, message, bytes).await?;
                    attachment(message, client.server_time_ms() / 1000)?;
                    tokio::task::spawn_blocking(move || save(Box::new(file)))
                        .await
                        .map_err(|_| Exit::Error)?
                }
            }
            .map_err(|err| {
                if err.kind() == io::ErrorKind::StorageFull {
                    eprintln!("There is not enough disk space to save this attachment.");
                    return Exit::Limit;
                }
                eprintln!("Could not save the complete attachment in the selected directory.");
                Exit::Error
            })?;
            receipt(message.id, &saved, bytes)
        }

        #[cfg(not(target_os = "linux"))]
        async fn peer(&self, _: &Client, _: &Message, _: u64) -> Result<File> {
            eprintln!("Safe peer downloads are unavailable on this platform.");
            Err(Exit::Disabled)
        }

        #[cfg(target_os = "linux")]
        async fn peer(&self, client: &Client, message: &Message, bytes: u64) -> Result<File> {
            use std::os::{
                fd::AsRawFd,
                unix::fs::{OpenOptionsExt, PermissionsExt},
            };

            let Some(interface) = self.peer_interface else {
                eprintln!(
                    "Peer download skipped. --peer-interface IP allows a direct connection and reveals that address to the peer."
                );
                return Err(Exit::Disabled);
            };
            if interface.is_unspecified() || interface.is_multicast() {
                return Err(Exit::Usage);
            }
            // PeerFiles accepts a path. Keep its private working copy under the
            // pinned descriptor, then unlink it before publishing through receive.
            let staging = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in(format!("/proc/self/fd/{}", self.folder.as_raw_fd()))
                .map_err(|_| Exit::Disabled)?;
            let path = staging.path().join("payload");
            let mut events = client
                .events(Default::default())
                .await
                .map_err(requests::failure)?;
            let files = events.gateway().peer_files();
            let receipt = tokio::select! {
                result = files.save(message, interface, path.clone()) => result.map_err(requests::failure)?,
                result = async {
                    while let Some(event) = events.next().await { event.map_err(requests::failure)?; }
                    Err(Exit::Unreachable)
                } => return result,
            };
            if !receipt.verified || receipt.bytes != bytes {
                return Err(Exit::Refused);
            }
            let file = File::options()
                .read(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                .open(&path)
                .map_err(|_| Exit::Error)?;
            let meta = file.metadata().map_err(|_| Exit::Error)?;
            if !meta.is_file() || meta.len() != bytes {
                return Err(Exit::Refused);
            }
            staging.close().map_err(|_| Exit::Error)?;
            Ok(file)
        }
    }

    fn attachment(message: &Message, now: i64) -> Result<(&MediaRef, u64)> {
        if message.unreadable {
            eprintln!("The message is unavailable.");
            return Err(Exit::Refused);
        }
        let media = if let Some(envelope) = &message.e2ee {
            if message.media.is_some()
                || message.dm_id.is_none_or(|id| id <= 0)
                || message.channel_id.is_some()
                || message.thread_root_id.is_some()
                || envelope
                    .media
                    .as_ref()
                    .is_some_and(|m| m.kind != MediaKind::Server)
            {
                return Err(Exit::Refused);
            }
            if envelope.expires_at.is_some_and(|at| at <= now)
                || envelope.timer > 0 && envelope.expires_at.is_none()
            {
                return Err(Exit::Missing);
            }
            envelope.media.as_ref()
        } else {
            message.media.as_ref()
        };
        let Some(media) = media else {
            eprintln!("This message has no attachment.");
            return Err(Exit::Missing);
        };
        if media.removed
            || media.removed_by_author
            || media.expires_at.is_some_and(|at| at <= now)
            || message.expires_at.is_some_and(|at| at <= now)
        {
            eprintln!("The attachment has expired or been removed.");
            return Err(Exit::Missing);
        }
        if !valid_media_id(&media.id) || message.id <= 0 {
            return Err(Exit::Refused);
        }
        if media.sha256.as_ref().is_some_and(|s| {
            s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }) {
            eprintln!("The attachment has an invalid SHA-256 checksum.");
            return Err(Exit::Refused);
        }
        match media.kind {
            MediaKind::Server if media.hoster.is_some() => return Err(Exit::Refused),
            MediaKind::P2p
                if media.hoster.as_deref().is_none_or(str::is_empty) || media.sha256.is_none() =>
            {
                eprintln!("Cannot verify this peer attachment.");
                return Err(Exit::Refused);
            }
            _ => {}
        }
        let bytes = media
            .size
            .and_then(|n| u64::try_from(n).ok())
            .ok_or(Exit::Missing)?;
        Ok((media, bytes))
    }

    fn receipt(id: i64, saved: &Saved, bytes: u64) -> Result<()> {
        if !saved.marked() {
            eprintln!("The file system could not mark this download. Check it before opening.");
        }
        display(
            &json!({"message_id":id, "name":saved.name(), "bytes":bytes, "marked":saved.marked()}),
        )
    }

    fn file_error(error: rchat_client::Error) -> Exit {
        match error {
            rchat_client::Error::Encrypted | rchat_client::Error::Attachment => {
                eprintln!("This encrypted attachment is unavailable or could not be verified.");
                Exit::Refused
            }
            error => requests::failure(error),
        }
    }

    type Block = Zeroizing<Vec<u8>>;

    async fn encrypted(
        file: rchat_client::encryption::DmAttachment<'_>,
        send: &mpsc::Sender<Block>,
    ) -> Result<()> {
        file.download(async |chunk| {
            if chunk.is_empty() {
                return Ok(());
            }
            send.send(chunk)
                .await
                .map_err(|_| rchat_client::Error::Storage)
        })
        .await
        .map_err(file_error)
    }

    // The generated client caps each response, and the object store serves at
    // most 8 MiB per range. Never accumulate an entire large file in memory.
    async fn fetch(
        client: &Client,
        media: &MediaRef,
        bytes: u64,
        send: &mpsc::Sender<Block>,
    ) -> Result<()> {
        const BLOCK: u64 = 8 * 1024 * 1024;
        let id = &media.id;
        let mut hash = media.sha256.as_deref().map(|_| Sha256Stream::new());
        let mut offset = 0;
        loop {
            let count = (bytes - offset).min(BLOCK);
            let mut call = client.api().download_media(id);
            if bytes > BLOCK {
                let end = offset + count - 1;
                call = call
                    .header("Range", Secret::new(format!("bytes={offset}-{end}")))
                    .and_then(|call| call.header("If-Range", Secret::new(format!("\"{id}\""))))
                    .map_err(requests::failure)?;
            }
            let data = call.send().await.map_err(requests::failure)?.value;
            if data.len() as u64 != count {
                eprintln!("The download size differs from the attachment size.");
                return Err(Exit::Error);
            }
            if let Some(hash) = &mut hash {
                hash.update(&data);
            }
            if count > 0 {
                send.send(Block::new(data)).await.map_err(|_| Exit::Error)?;
            }
            offset += count;
            if offset == bytes {
                break;
            }
        }
        if let (Some(hash), Some(expected)) = (hash, media.sha256.as_deref()) {
            use std::fmt::Write;
            let mut actual = String::with_capacity(64);
            for byte in hash.finish() {
                write!(actual, "{byte:02x}").map_err(|_| Exit::Error)?;
            }
            if actual != expected {
                eprintln!("The download failed its SHA-256 check. No file was saved.");
                return Err(Exit::Refused);
            }
        }
        Ok(())
    }

    struct Blocks {
        data: Cursor<Block>,
        recv: mpsc::Receiver<Block>,
    }

    impl Read for Blocks {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.data.position() == self.data.get_ref().len() as u64 {
                // Only an explicit end marker completes a transfer, even for an
                // empty attachment. A dropped sender must discard the part.
                let block = self
                    .recv
                    .blocking_recv()
                    .ok_or(io::ErrorKind::UnexpectedEof)?;
                self.data = Cursor::new(block);
            }
            self.data.read(buf)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::messages::{
            Place,
            test_support::{client, message},
        };
        use axum::{Json, Router, extract::Query, http::HeaderMap, routing::get};
        use clap::Parser;
        #[cfg(unix)]
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::{collections::HashMap, fs};

        fn destination() -> (tempfile::TempDir, Output) {
            let dir = tempfile::tempdir().unwrap();
            #[cfg(unix)]
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            let folder = folder(&dir.path().canonicalize().unwrap()).unwrap();
            (
                dir,
                Output {
                    folder,
                    #[cfg(target_os = "linux")]
                    peer_interface: None,
                },
            )
        }

        fn conversation(client: Client) -> Conversation {
            Conversation {
                client,
                place: Place::Channel(7),
                device: None,
            }
        }

        #[test]
        fn only_explicit_download_subcommands_are_accepted() {
            for args in [
                &["rchat-cli", "download", "23"][..],
                &["rchat-cli", "download", "message", "0"],
                &[
                    "rchat-cli",
                    "download",
                    "message",
                    "https://bob@host/dm/3/90/",
                ],
                &[
                    "rchat-cli",
                    "download",
                    "message",
                    "https://host/dm/3/90/?token=secret",
                ],
                &["rchat-cli", "download", "message", "2", "--overwrite"],
                &["rchat-cli", "download", "message", "2", "--limit", "1"],
                &["rchat-cli", "download", "files", "2", "--before", "0"],
                &["rchat-cli", "download", "files", "2", "--limit", "0"],
            ] {
                assert!(crate::Options::try_parse_from(args.iter().copied()).is_err());
            }
            assert!(
                crate::Options::try_parse_from([
                    "rchat-cli",
                    "download",
                    "files",
                    "dm:2",
                    "--before",
                    "42",
                    "--after",
                    "3",
                    "--limit",
                    "2",
                    "--out",
                    "docs"
                ])
                .is_ok()
            );
            assert!(
                crate::Options::try_parse_from(["rchat-cli", "download", "message", "23"]).is_ok()
            );
            assert!(
                crate::Options::try_parse_from([
                    "rchat-cli",
                    "download",
                    "message",
                    "https://chat.example/dm/3/90/"
                ])
                .is_ok()
            );
        }

        #[cfg(unix)]
        #[test]
        fn links_and_shared_directories_are_never_download_roots() {
            let (dir, _) = destination();
            let root = dir.path().canonicalize().unwrap();
            symlink(&root, root.join("link")).unwrap();
            fs::create_dir(root.join("subdir")).unwrap();
            assert!(folder(&root.join("link")).is_err());
            assert!(folder(&root.join("link/subdir")).is_err());
            fs::set_permissions(&root, fs::Permissions::from_mode(0o770)).unwrap();
            assert_eq!(folder(&root).err(), Some(Exit::Refused));
        }

        #[tokio::test]
        async fn single_message_checks_the_thread_and_writes_only_inside_the_open_directory() {
            let (dir, output) = destination();
            let root = dir.path();
            let existing = root.join("existing");
            fs::write(&existing, b"keep").unwrap();
            #[cfg(unix)]
            symlink(&existing, root.join("report.txt")).unwrap();
            #[cfg(windows)]
            fs::write(root.join("report.txt"), b"keep").unwrap();
            let app = Router::new()
                .route(
                    "/api/v1/messages/{id}/location",
                    get(|Query(q): Query<HashMap<String, String>>| async move {
                        assert_eq!(q["preview"], "false");
                        Json(json!({"thread_root_id":21, "channel_id":7, "server":"my team"}))
                    }),
                )
                .route(
                    "/api/v1/messages/21/thread",
                    get(|Query(q): Query<HashMap<String, i64>>| async move {
                        assert_eq!(q["limit"], 1);
                        let mut row = message(23);
                        row["thread_root_id"] = 21.into();
                        if q["around"] == 24 {
                            row["id"] = 24.into();
                            row["channel_id"] = 8.into();
                        }
                        Json(vec![row])
                    }),
                )
                .route("/api/v1/media/{id}", get(|| async { "ok" }));
            let site = client(app).await;
            assert_eq!(
                output.message(site.clone(), 22, None).await,
                Err(Exit::Missing)
            );
            assert_eq!(
                output.message(site.clone(), 24, None).await,
                Err(Exit::Refused)
            );
            let wrong = url::Url::parse("https://other.invalid/dm/7/23/").unwrap();
            assert_eq!(
                output.message(site.clone(), 23, Some(&wrong)).await,
                Err(Exit::Refused)
            );
            let wrong = url::Url::parse(&format!("{}/dm/7/23/", site.origin())).unwrap();
            assert_eq!(
                output.message(site.clone(), 23, Some(&wrong)).await,
                Err(Exit::Refused)
            );
            let link =
                url::Url::parse(&format!("{}/s/my%20team/7/t/21/23/", site.origin())).unwrap();
            output.message(site, 23, Some(&link)).await.unwrap();
            let saved = root.join("report (1).txt");
            assert_eq!(fs::read(&saved).unwrap(), b"ok");
            #[cfg(unix)]
            assert_eq!(fs::metadata(saved).unwrap().mode() & 0o177, 0);
            assert_eq!(fs::read(root.join("report.txt")).unwrap(), b"keep");
            assert_eq!(fs::read(existing).unwrap(), b"keep");
            assert_eq!(fs::read_dir(root).unwrap().count(), 3);
        }

        #[tokio::test]
        async fn history_follows_short_pages_skips_removed_files_and_rejects_repeats() {
            let (dir, output) = destination();
            let app = Router::new()
                .route(
                    "/api/v1/channels/7/messages",
                    get(|Query(q): Query<HashMap<String, i64>>| async move {
                        let mut gone = message(3);
                        gone["media"]["removed"] = true.into();
                        Json(match q.get("before") {
                            None => vec![message(4), gone],
                            Some(3) => vec![message(1)],
                            Some(1) => vec![],
                            _ => panic!("unexpected cursor"),
                        })
                    }),
                )
                .route("/api/v1/media/{id}", get(|| async { "ok" }));
            let mut chat = Conversation {
                client: client(app).await,
                place: Place::Channel(7),
                device: None,
            };
            assert_eq!(
                output.history(&mut chat, History::default()).await,
                Err(Exit::Partial)
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
            let app = Router::new().route(
                "/api/v1/channels/7/messages",
                get(|| async { Json(vec![message(9), message(9)]) }),
            );
            chat.client = client(app).await;
            assert_eq!(
                output.history(&mut chat, History::default()).await,
                Err(Exit::Error)
            );
        }

        #[tokio::test]
        async fn history_bounds_are_exclusive_and_limit_counts_only_attachments() {
            let (dir, output) = destination();
            let app = Router::new()
                .route(
                    "/api/v1/channels/7/messages",
                    get(|Query(q): Query<HashMap<String, i64>>| async move {
                        assert!(!q.contains_key("after"));
                        assert_eq!(q["before"], 9);
                        let mut text = message(8);
                        text["media"] = json!(null);
                        Json(vec![text, message(7), message(6), message(5)])
                    }),
                )
                .route(
                    "/api/v1/media/{id}",
                    get(
                        |axum::extract::Path(id): axum::extract::Path<String>| async move {
                            assert_eq!(id, format!("{:032x}", 7));
                            "ok"
                        },
                    ),
                );
            let mut chat = conversation(client(app).await);
            for (after, limit) in [(Some(6), None), (None, Some(1))] {
                output
                    .history(
                        &mut chat,
                        History {
                            before: Some(9),
                            after,
                            limit,
                        },
                    )
                    .await
                    .unwrap();
            }
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
            assert_eq!(fs::read(dir.path().join("report (1).txt")).unwrap(), b"ok");
        }

        #[tokio::test]
        async fn a_hosted_checksum_is_checked_before_publication_even_for_an_empty_file() {
            let (dir, output) = destination();
            let mut chat = conversation(
                client(Router::new().route("/api/v1/media/{id}", get(|| async { "ok" }))).await,
            );
            let mut row: Message = serde_json::from_value(message(9)).unwrap();
            for bad in ["invalid".to_owned(), "0".repeat(64)] {
                row.media.as_mut().unwrap().sha256 = Some(bad);
                assert_eq!(output.save(&mut chat, &row).await, Err(Exit::Refused));
            }
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
            row.media.as_mut().unwrap().sha256 =
                Some("2689367b205c16ce32ed4200942b8b8b1e262dfc70d9bc9fbc77c49699a4f1df".into());
            output.save(&mut chat, &row).await.unwrap();
            assert_eq!(fs::read(dir.path().join("report.txt")).unwrap(), b"ok");
            chat.client =
                client(Router::new().route("/api/v1/media/{id}", get(|| async { "" }))).await;
            row.media.as_mut().unwrap().size = Some(0);
            assert_eq!(output.save(&mut chat, &row).await, Err(Exit::Refused));
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }

        #[tokio::test]
        async fn encrypted_removed_unverified_or_malformed_media_are_never_requested() {
            let (dir, output) = destination();
            let site = client(
                Router::new().fallback(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .await;
            for (key, value) in [
                ("id", json!("../escape")),
                ("size", json!(-1)),
                ("removed", json!(true)),
                ("expires_at", json!(1)),
                ("kind", json!("p2p")),
            ] {
                let mut row = message(9);
                row["media"][key] = value;
                let msg = serde_json::from_value(row).unwrap();
                assert!(matches!(
                    output.save(&mut conversation(site.clone()), &msg).await,
                    Err(Exit::Missing | Exit::Refused)
                ));
            }
            let mut row = message(9);
            row["e2ee"] = json!({"group":"g","epoch":1,"sender_leaf":1,"device":"d","timer":0,
                "env":"secret","frank":"f","media":row["media"]});
            row["media"] = serde_json::Value::Null;
            let msg = serde_json::from_value(row).unwrap();
            assert_eq!(
                output.save(&mut conversation(site.clone()), &msg).await,
                Err(Exit::Refused)
            );
            let mut peer = message(10);
            peer["media"]["kind"] = "p2p".into();
            peer["media"]["hoster"] = "dawn".into();
            peer["media"]["sha256"] = "a".repeat(64).into();
            let peer = serde_json::from_value(peer).unwrap();
            assert_eq!(
                output.save(&mut conversation(site.clone()), &peer).await,
                Err(Exit::Disabled)
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }

        #[tokio::test]
        async fn failed_or_truncated_responses_leave_no_files_even_for_zero_bytes() {
            let (dir, output) = destination();
            let site =
                client(Router::new().route("/api/v1/media/{id}", get(|| async { "x" }))).await;
            let msg = serde_json::from_value(message(6)).unwrap();
            assert_eq!(
                output.save(&mut conversation(site.clone()), &msg).await,
                Err(Exit::Error)
            );
            let mut empty = message(7);
            empty["media"]["size"] = 0.into();
            let empty = serde_json::from_value(empty).unwrap();
            assert_eq!(
                output
                    .save(&mut conversation(client(Router::new()).await), &empty)
                    .await,
                Err(Exit::Missing)
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }

        #[test]
        fn an_encrypted_dm_requires_a_single_live_hosted_reference() {
            let mut row = message(9);
            row["channel_id"] = json!(null);
            row["dm_id"] = json!(3);
            row["e2ee"] = json!({"group":"g","epoch":1,"sender_leaf":1,"device":"d","timer":300,
                "expires_at":301,"env":"secret","frank":"f","media":row["media"]});
            row["media"] = json!(null);
            let original: Message = serde_json::from_value(row).unwrap();
            assert!(attachment(&original, 300).is_ok());
            assert_eq!(attachment(&original, 301).err(), Some(Exit::Missing));
            let mut mixed = original.clone();
            mixed.media = mixed.e2ee.as_ref().unwrap().media.clone();
            assert_eq!(attachment(&mixed, 300).err(), Some(Exit::Refused));
            let mut unavailable = original.clone();
            unavailable
                .e2ee
                .as_mut()
                .unwrap()
                .media
                .as_mut()
                .unwrap()
                .removed = true;
            assert_eq!(attachment(&unavailable, 300).err(), Some(Exit::Missing));
            let mut peer = original;
            peer.e2ee.as_mut().unwrap().media.as_mut().unwrap().kind = MediaKind::P2p;
            assert_eq!(attachment(&peer, 300).err(), Some(Exit::Refused));
        }

        #[cfg(unix)]
        #[test]
        fn all_bytes_without_final_verification_never_publish_a_file() {
            let (dir, output) = destination();
            for bytes in [0, 2] {
                let (send, recv) = mpsc::channel(1);
                if bytes > 0 {
                    send.blocking_send(Block::new(b"ok".to_vec())).unwrap();
                }
                drop(send);
                let blocks = Blocks {
                    data: Cursor::default(),
                    recv,
                };
                assert!(
                    files::receive(
                        &output.folder,
                        &Name::received("private.txt"),
                        blocks,
                        bytes,
                        20,
                        0,
                    )
                    .is_err()
                );
                assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }

        #[tokio::test]
        async fn large_files_are_received_in_bounded_ranges() {
            let (dir, output) = destination();
            let app = Router::new().route(
                "/api/v1/media/{id}",
                get(|headers: HeaderMap| async move {
                    match headers["range"].to_str().unwrap() {
                        "bytes=0-8388607" => vec![1_u8; 8 * 1024 * 1024],
                        "bytes=8388608-8388608" => vec![2_u8],
                        _ => panic!("unexpected range"),
                    }
                }),
            );
            let mut row = message(1);
            row["media"]["size"] = 8_388_609.into();
            let msg = serde_json::from_value(row).unwrap();
            output
                .save(&mut conversation(client(app).await), &msg)
                .await
                .unwrap();
            let mut file = File::open(dir.path().join("report.txt")).unwrap();
            assert_eq!(file.metadata().unwrap().len(), 8_388_609);
            use std::io::{Seek, SeekFrom};
            file.seek(SeekFrom::End(-2)).unwrap();
            let mut last = [0; 2];
            file.read_exact(&mut last).unwrap();
            assert_eq!(last, [1, 2]);
        }
    }
}
