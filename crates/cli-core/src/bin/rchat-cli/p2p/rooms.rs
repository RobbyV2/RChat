//! All destinations are scoped to the open identity. The peer client checks
//! signatures, membership and channel visibility before it returns a place.
use super::{Exit, Result, contacts, display, failure, input, posts, read_file, secret};
use rchat_cli_core::output::Fields;
use rchat_client::{
    Channel, Error, Event, Identity, Message, PeerEvents, Place, PlaceKind, Secret,
};
use rchat_p2p_native::core::server::codes;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::time::{Instant, timeout_at};

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// List active P2P rooms and their visible text channel IDs.
    Rooms,
    /// List saved P2P contacts and their DM room IDs.
    Contacts,
    /// List joined P2P servers.
    Servers,
    /// Pin a contact's signed device certificates from a privately entered card.
    AddContact {
        /// Read a signed contact card from a local PNG or JPEG.
        #[arg(long)]
        qr_image: Option<PathBuf>,
    },
    /// Compare a DM's safety number or their rcv1 code privately. No badge is saved.
    #[command(alias = "verify-contact")]
    ContactVerify {
        room: String,
        /// Read the other person's verification code from a local PNG or JPEG.
        #[arg(long)]
        qr_image: Option<PathBuf>,
    },
    /// Share your verification code for a saved DM in person.
    ContactCode {
        room: String,
        /// Reveal on an alternate screen or to a pipe.
        #[arg(long, conflicts_with = "out")]
        show_secret: bool,
        /// Write to a new private file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Redeem a private P2P server invite code and wait for admission.
    Join {
        /// Scan a private invite or link from a local PNG or JPEG.
        #[arg(long)]
        qr_image: Option<PathBuf>,
        /// Inspect an invite or public link without requesting admission.
        #[arg(long)]
        preview: bool,
    },
    /// Show a room and the text channels visible to this identity.
    #[command(alias = "channels")]
    Room { room: String },
    /// Read a page of room members. Online means connected to this device.
    Members {
        room: String,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Stay online for incoming messages. Optionally dial a saved DM first.
    #[command(alias = "connect")]
    Listen { dm: Option<String> },
    /// Read up to 50 locally stored messages in receipt order.
    Read {
        #[command(flatten)]
        target: Target,
        /// Read replies in the thread under this top-level message ID.
        #[arg(long, value_name = "ROOT", value_parser = posts::event_id)]
        thread: Option<String>,
        /// Exclusive local sequence number returned by an earlier read.
        #[arg(long, conflicts_with = "follow", value_parser = clap::value_parser!(i64).range(1..))]
        before: Option<i64>,
        /// Keep listening for new messages in this channel, one JSON record per line.
        #[arg(long)]
        follow: bool,
    },
    /// Show local messages still waiting for a peer storage receipt.
    Pending,
    /// Download one verified attachment from a connected peer (up to 32 MiB).
    Download {
        /// Exact room ID from p2p rooms.
        room: String,
        /// Signed message ID from p2p read.
        message: String,
        /// For a server, dial a member using their saved DM room ID.
        #[arg(long, value_name = "DM_ROOM")]
        via: Option<String>,
        /// Attachment number, starting at 1.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=50))]
        attachment: u8,
        /// Existing private directory for the received file.
        #[arg(long, default_value = ".", value_name = "DIR")]
        out: PathBuf,
    },
    /// Save a signed message and retry delivery until a peer confirms storage.
    Send {
        #[command(flatten)]
        target: Target,
        /// Message text. Omit it or use - for a private prompt. Files may omit captions.
        text: Option<String>,
        /// For a server, dial a member using their saved DM room ID.
        #[arg(long, value_name = "DM_ROOM")]
        via: Option<String>,
        /// Offer one regular file (up to 32 MiB) while this identity is online.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Seconds to connect and wait for a peer to acknowledge storing the message.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=60))]
        wait: Option<u64>,
    },
}

#[derive(clap::Args)]
pub(super) struct Target {
    /// Exact room ID from p2p rooms.
    room: String,
    /// Exact text channel ID. May be omitted for a single channel.
    #[arg(long)]
    channel: Option<String>,
}

fn summary(place: &Place) -> Result<Value> {
    let kind = match place.kind() {
        PlaceKind::PeerDm => "dm",
        PlaceKind::Room => "server",
        _ => return Err(Exit::Refused),
    };
    let channels = place
        .channels()
        .iter()
        .map(|c| json!({"id":c.id(),"name":c.name()}))
        .collect::<Vec<_>>();
    Ok(json!({"id":place.id(),"kind":kind,"name":place.name(),"channels":channels}))
}

// An invite is a hint until the SDK verifies the signed room ACL. Never
// print the bearer secret, code ID, dial addresses or arbitrary extensions.
fn invitation(text: &str) -> Result<Value> {
    let link = text.starts_with("rcl1.");
    let parsed = codes::parse(text, link).ok_or_else(|| {
        eprintln!("Use a complete rci1 invite code or rcl1 public link.");
        Exit::Usage
    })?;
    Ok(json!({
        "kind": if link { "public_link" } else { "invite" },
        "room":parsed["room"], "name":parsed["name"],
        "peer_count":parsed["peers"].as_array().map(Vec::len)
    }))
}

fn choose_channel<'a>(ids: impl Iterator<Item = &'a str>, wanted: Option<&str>) -> Result<usize> {
    let mut matching = ids
        .enumerate()
        .filter(|(_, id)| wanted.is_none_or(|value| value == *id));
    match (matching.next(), matching.next()) {
        (Some((index, _)), None) => Ok(index),
        (None, _) => {
            eprintln!("No matching text channel is available in this room.");
            Err(Exit::Missing)
        }
        _ => {
            eprintln!("Choose one channel with --channel ID. Find its ID with p2p room ROOM.");
            Err(Exit::Usage)
        }
    }
}

impl Target {
    pub(super) async fn resolve(self, peer: &Identity) -> Result<Channel> {
        let room = peer.room(&self.room).await.map_err(failure)?;
        if room.id() != self.room || !matches!(room.kind(), PlaceKind::PeerDm | PlaceKind::Room) {
            return Err(Exit::Refused);
        }
        let mut channels = room.channels();
        let index = choose_channel(channels.iter().map(Channel::id), self.channel.as_deref())?;
        Ok(channels.swap_remove(index))
    }
}

// Only expose the typed view and attachment summaries. The signed envelope
// can carry previous text and device certificates.
fn message(row: &Message) -> Value {
    let files = row
        .peer_raw()
        .and_then(|raw| raw["c"]["att"].as_array())
        .into_iter().flatten().enumerate()
        .map(|(index, a)| json!({"number":index+1, "name":a["name"].as_str(), "size":a["size"].as_u64()}))
        .collect::<Vec<_>>();
    let mut view = json!({
        "id":row.id(), "room":row.channel().place().id(), "channel":row.channel().id(),
        "sequence":row.before(), "author":{"id":row.author().username,"name":row.author().display_name},
        "content":row.content(), "attachment_count":files.len(), "attachments":files
    });
    if let Some(raw) = row.peer_raw() {
        for field in ["reply", "thread"] {
            if let Some(id) = raw["c"][field].as_str() {
                view[field] = id.into();
            }
        }
    }
    view
}

async fn listen(
    mut events: PeerEvents,
    channel: Option<&Channel>,
    thread: Option<&str>,
    mut last: i64,
) -> Result<()> {
    eprintln!("Listening for P2P messages. Press Ctrl-C to stop.");
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    loop {
        let event = tokio::select! {
            event = events.next() => event.ok_or(Exit::Unreachable)?.map_err(failure)?,
            _ = &mut stop => return Ok(()),
        };
        if let Event::Peer {
            message: Some(post),
            ..
        } = event
        {
            if let Some(target) = channel {
                if post.channel().place().id() != target.place().id()
                    || post.channel().id() != target.id()
                    || post.before() <= last
                    || post.peer_raw().and_then(|raw| raw["c"]["thread"].as_str()) != thread
                {
                    continue;
                }
                last = post.before();
            }
            if !crate::messages::stream_line(&message(&post))? {
                return Ok(());
            }
        }
    }
}

pub(super) async fn connect(peer: &Identity, dm: &str) -> Result<()> {
    if peer.room(dm).await.map_err(failure)?.kind() != PlaceKind::PeerDm {
        eprintln!("Choose a saved DM room ID from p2p contacts.");
        return Err(Exit::Usage);
    }
    peer.connect(dm).await.map_err(|_| {
        eprintln!("Could not connect to that contact. Both devices must have accepted the other and be online.");
        Exit::Unreachable
    })
}

impl Action {
    pub(super) async fn run(self, peer: &Identity) -> Result<()> {
        match self {
            Self::Rooms | Self::Contacts | Self::Servers => {
                let rooms = peer.rooms().await.map_err(failure)?;
                let rows = rooms
                    .iter()
                    .filter(|room| match self {
                        Self::Contacts => room.kind() == PlaceKind::PeerDm,
                        Self::Servers => room.kind() == PlaceKind::Room,
                        _ => true,
                    })
                    .map(summary)
                    .collect::<Result<Vec<_>>>()?;
                display(&Value::Array(rows))
            }
            Self::AddContact { qr_image } => {
                display(&summary(&contacts::add(peer, qr_image.as_deref()).await?)?)
            }
            Self::ContactVerify { room, qr_image } => {
                contacts::verify(peer, &room, qr_image.as_deref()).await
            }
            Self::ContactCode {
                room,
                show_secret,
                out,
            } => contacts::code(peer, &room, show_secret, out.as_deref()).await,
            Self::Join { preview, qr_image } => {
                let code =
                    crate::qr::prompt(qr_image.as_deref(), "P2P server invite code or link  ")?;
                let code = code.expose().trim();
                let info = invitation(code)?;
                if preview {
                    eprintln!(
                        "These details come from the invitation. Membership and server identity have not been checked."
                    );
                    return display(&info);
                }
                if info["kind"] == "public_link" {
                    eprintln!(
                        "Open this public link in the app or ask a member for an rci1 invite code."
                    );
                    return Err(Exit::NeedsApp);
                }
                eprintln!(
                    "Invited room ID  {}",
                    info["room"].as_str().ok_or(Exit::Usage)?
                );
                if !input("Join this server and share your P2P profile with its members? [y/N]")?
                    .eq_ignore_ascii_case("y")
                {
                    return Err(Exit::Cancelled);
                }
                let place = peer.join(code).await.map_err(|error| match error {
                    Error::Peer | Error::Transport => {
                        eprintln!(
                            "Server admission was not confirmed. Check p2p servers before retrying."
                        );
                        Exit::UnknownOutcome
                    }
                    other => failure(other),
                })?;
                if place.kind() != PlaceKind::Room || info["room"] != place.id() {
                    return Err(Exit::Refused);
                }
                display(&summary(&place)?)
            }
            Self::Room { room } => display(&summary(&peer.room(&room).await.map_err(failure)?)?),
            Self::Members { room, cursor } => {
                let room = peer.room(&room).await.map_err(failure)?;
                let page = room.members(cursor).await.map_err(failure)?;
                let members = page
                    .value
                    .iter()
                    .map(|m| {
                        json!({
                            "id":m.author.username,"name":m.author.display_name,"online":m.online
                        })
                    })
                    .collect::<Vec<_>>();
                display(&json!({"members":members,"next_cursor":page.next_cursor}))
            }
            Self::Listen { dm } => {
                let events = peer.events();
                if let Some(dm) = dm {
                    connect(peer, &dm).await?;
                }
                listen(events, None, None, 0).await
            }
            Self::Read {
                target,
                thread,
                before,
                follow,
            } => {
                let channel = target.resolve(peer).await?;
                let root = match thread.as_deref() {
                    Some(id) => Some(posts::find(&channel, None, id).await?),
                    None => None,
                };
                // Subscribe first to avoid a gap at the history/live boundary.
                let events = follow.then(|| peer.events());
                let rows = posts::page(&channel, root.as_ref(), before).await?;
                if let Some(events) = events {
                    for post in &rows {
                        if !crate::messages::stream_line(&message(post))? {
                            return Ok(());
                        }
                    }
                    let last = rows.last().map_or(0, Message::before);
                    listen(events, Some(&channel), thread.as_deref(), last).await
                } else {
                    display(&Value::Array(rows.iter().map(message).collect()))
                }
            }
            Self::Pending => {
                let pending = peer.pending().await.map_err(failure)?;
                display(&Value::Array(
                    pending
                        .into_iter()
                        .map(|(room, id)| json!({"room":room,"id":id}))
                        .collect(),
                ))
            }
            Self::Download {
                room,
                message,
                via,
                attachment,
                out,
            } => download(peer, room, message, via, attachment, out).await,
            Self::Send {
                target,
                text,
                via,
                file,
                wait,
            } => {
                let channel = target.resolve(peer).await?;
                send(
                    peer,
                    &channel,
                    text,
                    via,
                    file,
                    Duration::from_secs(wait.ok_or(Exit::Usage)?),
                )
                .await
            }
        }
    }
}

pub(super) fn draft(raw: Option<String>, attached: bool) -> Result<Secret<String>> {
    let text = match raw {
        None if attached => return Ok(Secret::new(String::new())),
        Some(raw) if raw != "-" => {
            eprintln!("Message arguments can appear in shell history. Use - for a private prompt.");
            Secret::new(raw)
        }
        _ => secret("Message  ")?,
    };
    let value = text.expose();
    if value.trim().is_empty()
        || value.chars().count() > 4000
        || !Fields::default().allow_argument("content", &json!(value).to_string())
    {
        eprintln!("Use 1 to 4000 characters without a credential.");
        return Err(Exit::Usage);
    }
    Ok(text)
}

pub(super) fn contact<'a>(place: &'a Place, via: Option<&'a str>) -> Result<&'a str> {
    match (place.kind(), via) {
        (PlaceKind::PeerDm, None) => Ok(place.id()),
        (PlaceKind::Room, Some(id)) if !id.is_empty() => Ok(id),
        _ => {
            eprintln!("For a server, use --via DM_ROOM to dial a member. Omit --via for a DM.");
            Err(Exit::Usage)
        }
    }
}

#[cfg(any(unix, windows))]
async fn download(
    peer: &Identity,
    room: String,
    id: String,
    via: Option<String>,
    attachment: u8,
    out: PathBuf,
) -> Result<()> {
    use rchat_cli_core::files::{self, Name};
    #[cfg(unix)]
    let folder = crate::download::folder(&out).inspect_err(|_| {
        eprintln!("Choose a private directory you own with --out DIR. Links are refused.");
    })?;
    let place = peer.room(&room).await.map_err(failure)?;
    let dm = contact(&place, via.as_deref())?;
    connect(peer, dm).await?;
    let (leaf, bytes) = peer
        .download(&room, &id, usize::from(attachment - 1), dm)
        .await
        .map_err(failure)?;
    let size = bytes.expose().len() as u64;
    let name = Name::received(&leaf);
    const MAX: u64 = 32 * 1024 * 1024;
    #[cfg(windows)]
    let saved = files::receive_in(&out, &name, bytes.expose().as_slice(), size, MAX);
    #[cfg(unix)]
    let saved = {
        use std::time::{SystemTime, UNIX_EPOCH};
        let space = rustix::fs::fstatvfs(&folder).map_err(|_| Exit::Error)?;
        let budget = MAX.min(space.f_bavail.saturating_mul(space.f_frsize));
        if budget < size {
            eprintln!("There is not enough disk space to save this file.");
            return Err(Exit::Limit);
        }
        files::receive(
            &folder,
            &name,
            bytes.expose().as_slice(),
            size,
            budget,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        )
    };
    let saved = saved.map_err(|e| {
        eprintln!("Cannot save this file in the selected directory.");
        match e.kind() {
            std::io::ErrorKind::PermissionDenied => Exit::Refused,
            std::io::ErrorKind::StorageFull => Exit::Limit,
            _ => Exit::Error,
        }
    })?;
    if !saved.marked() {
        eprintln!(
            "The file system could not mark this download. Check the file before opening it."
        );
    }
    display(&json!({"id":id,"room":room,"name":saved.name(),"bytes":size,"marked":saved.marked()}))
}

#[cfg(not(any(unix, windows)))]
async fn download(
    _: &Identity,
    _: String,
    _: String,
    _: Option<String>,
    _: u8,
    _: PathBuf,
) -> Result<()> {
    eprintln!("Safe attachment downloads are unavailable on this platform.");
    Err(Exit::Disabled)
}

async fn send(
    peer: &Identity,
    channel: &Channel,
    raw: Option<String>,
    via: Option<String>,
    file: Option<PathBuf>,
    wait: Duration,
) -> Result<()> {
    let place = channel.place();
    let dm = contact(place, via.as_deref())?;
    let text = draft(raw, file.is_some())?;
    let upload = if let Some(path) = file {
        let leaf = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(Exit::Usage)?;
        if !Fields::default().allow_argument("name", &json!(leaf).to_string()) {
            eprintln!("Use a filename without credentials.");
            return Err(Exit::Usage);
        }
        Some((leaf.to_owned(), read_file(&path, 32 * 1024 * 1024)?))
    } else {
        None
    };
    let deadline = Instant::now() + wait;
    let attached = upload.is_some();
    let file = upload.map(|(name, mut bytes)| (name, std::mem::take(&mut *bytes)));
    let id = peer
        .enqueue(place.id(), channel.id(), dm, text.expose(), file)
        .await
        .map_err(|error| match error {
            Error::Transport | Error::Peer | Error::Storage => {
                eprintln!("The send may have been saved locally. Check p2p read before retrying.");
                Exit::UnknownOutcome
            }
            other => failure(other),
        })?;
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let stored = tokio::select! {
        result = timeout_at(deadline, peer.wait_stored(place.id(), &id)) => matches!(result, Ok(Ok(()))),
        _ = &mut stop => false,
    };
    if attached {
        eprintln!("A receipt confirms the message only. Run p2p listen to keep offering the file.");
        if stored {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => (),
                _ = &mut stop => (),
            }
        }
    }
    let (result, status) = delivery(&id, place.id(), channel.id(), stored, attached);
    display(&result)?;
    if !stored {
        eprintln!(
            "Saved here. No member confirmed storage. This device will retry while online. Check p2p pending or run p2p listen."
        );
    }
    status
}

pub(super) fn delivery(
    id: &str,
    room: &str,
    channel: &str,
    stored: bool,
    attached: bool,
) -> (Value, Result<()>) {
    let mut result = json!({"id":id,"room":room,"channel":channel,"peer_storage_confirmed":stored});
    if attached {
        result["file_transfer_confirmed"] = false.into();
    }
    let status = if stored { Ok(()) } else { Err(Exit::Partial) };
    (result, status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_and_link_previews_ignore_extensions_and_never_reveal_access_data() {
        use rchat_p2p_native::core::proto::bytes::b64u;
        let room = b64u(&[12; 32]);
        let data = json!({
            "v":1,"name":"Lobby","room":room,"peers":["rcp-abcdefghijklmnopqrstuvwxyz-2"],
            "secret":b64u(&[3;16]),"code":b64u(&[4;32]),"future":"private"
        });
        for (link, kind) in [(false, "invite"), (true, "public_link")] {
            let encoded = codes::encode(&data, link).unwrap();
            assert_eq!(
                invitation(&encoded).unwrap(),
                json!({"kind":kind,"room":room,"name":"Lobby","peer_count":1})
            );
        }
        assert_eq!(invitation("rci1.invalid"), Err(Exit::Usage));
        assert_eq!(invitation("rcl1.invalid"), Err(Exit::Usage));
    }

    #[test]
    fn an_ambiguous_or_unavailable_channel_never_gets_a_default() {
        let ids = ["chat", "news"];
        assert_eq!(choose_channel(ids.into_iter(), None), Err(Exit::Usage));
        assert_eq!(choose_channel(ids.into_iter(), Some("news")), Ok(1));
        assert_eq!(
            choose_channel(ids.into_iter(), Some("News")),
            Err(Exit::Missing)
        );
        assert_eq!(choose_channel(["chat"].into_iter(), None), Ok(0));
        assert_eq!(
            choose_channel(["chat"].into_iter(), Some("news")),
            Err(Exit::Missing)
        );
        assert_eq!(
            choose_channel(["a", "a"].into_iter(), Some("a")),
            Err(Exit::Usage)
        );
    }

    #[test]
    fn storage_acknowledges_a_post_but_never_implies_a_file_download() {
        for stored in [false, true] {
            let (text, status) = delivery("id", "room", "channel", stored, false);
            assert_eq!(text["peer_storage_confirmed"], stored);
            assert!(text.get("file_transfer_confirmed").is_none());
            assert_eq!(status, if stored { Ok(()) } else { Err(Exit::Partial) });
            let (file, status) = delivery("id", "room", "channel", stored, true);
            assert_eq!(file["peer_storage_confirmed"], stored);
            assert_eq!(file["file_transfer_confirmed"], false);
            assert_eq!(status, if stored { Ok(()) } else { Err(Exit::Partial) });
        }
    }

    #[test]
    fn drafts_cannot_be_blank_oversized_or_credentials() {
        assert_eq!(draft(None, true).unwrap().expose(), "");
        for body in [
            " ".into(),
            "a".repeat(4001),
            format!("rcp_{}", "A".repeat(43)),
        ] {
            assert!(matches!(draft(Some(body), false), Err(Exit::Usage)));
        }
        assert_eq!(
            draft(Some("hello".into()), false).unwrap().expose(),
            "hello"
        );
    }
}
