//! Resolve hosted places for one selected client. A message never falls back
//! to a plaintext send when a local encryption device is missing or unready.
use super::{Client, Device, Exit, Result, api, interactive, requests};
use clap::Args;
use rchat_cli_core::{
    api::{self as catalog, Invocation},
    clean::{Mode, text},
    command::Encryption,
    output::{Fields, Format, Output, Reveal, Sink},
};
use rchat_client::{
    Event, RawBody, Subscriptions,
    wire::{MediaKind, MediaRef, Message, WsEvent},
};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
};
use zeroize::Zeroizing;

#[path = "messages/editor.rs"]
mod editor;
#[path = "messages/places.rs"]
mod places;
#[cfg(test)]
#[path = "messages/test_support.rs"]
pub(super) mod test_support;
#[path = "messages/upload.rs"]
mod upload;
pub(crate) use places::{Address, Destination, Link, Place, home, locate};

#[derive(Args)]
pub(super) struct Send {
    /// Channel, DM or thread. See rchat-cli help places.
    place: String,
    /// Message text, or - to read it from stdin. Optional with --file or --edit.
    #[arg(required_unless_present_any = ["file", "edit"])]
    text: Option<String>,
    /// Compose in VISUAL or EDITOR. Leave the draft empty to cancel, including files.
    #[arg(long, conflicts_with = "text")]
    edit: bool,
    /// Attach a regular file, including in an encrypted DM. Repeat for separate
    /// messages. Text and --reply-to apply to the first file.
    #[arg(long, value_name = "PATH")]
    file: Vec<PathBuf>,
    /// Quote this message in an unencrypted conversation.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    reply_to: Option<i64>,
}

#[derive(Args)]
pub(super) struct ReadArgs {
    /// Channel, DM or thread. See rchat-cli help places.
    place: String,
    /// Show messages older than this ID.
    #[arg(long, conflicts_with_all = ["after", "follow"], value_parser = clap::value_parser!(i64).range(1..))]
    before: Option<i64>,
    /// Start after this ID. With --follow, catch up before printing new messages.
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
    after: Option<i64>,
    /// Center the page on this message ID. A message link supplies it by default.
    #[arg(long, conflicts_with_all = ["before", "after", "follow"], value_parser = clap::value_parser!(i64).range(1..))]
    around: Option<i64>,
    /// Number of messages on the first page.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    limit: Option<i64>,
    /// Print each new message on its own line.
    #[arg(long)]
    follow: bool,
}

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Read messages or follow a conversation.
    Read(ReadArgs),
    /// Show pinned messages in a channel or DM.
    Pins { place: String },
    /// Follow and send messages in a line-oriented chat.
    Chat { place: String },
    /// Send a message, using the approved device for encrypted DMs.
    Send(Send),
}

pub(super) fn valid_media_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn live_upload(media: &MediaRef, now: i64) -> bool {
    media.kind == MediaKind::Server
        && media.hoster.is_none()
        && valid_media_id(&media.id)
        && media.size.is_some_and(|n| n >= 0)
        && !media.removed
        && !media.removed_by_author
        && media.expires_at.is_none_or(|at| at > now)
}

// The typed Settings structure supplies defaults for old sites. Here an omitted
// switch must stay unknown, and the separate at-rest setting has no bearing.
async fn flags(client: &Client, operation: &str, id: Option<i64>) -> Result<Value> {
    let path = id
        .into_iter()
        .map(|n| ("id".to_owned(), n.to_string()))
        .collect();
    let query = if operation == "message_lookup" {
        json!({"preview":false})
    } else {
        json!({})
    };
    let raw = client
        .api()
        .call(operation, &path, &query, RawBody::Empty)
        .map_err(requests::failure)?
        .send()
        .await
        .map_err(requests::failure)?;
    serde_json::from_slice(&raw.value).map_err(|_| Exit::Refused)
}

pub(crate) async fn channel_server(client: &Client, id: i64) -> Result<String> {
    let location = flags(client, "channel_location", Some(id)).await?;
    if location["kind"] != "channel" || location["channel_id"] != id {
        return Err(Exit::Refused);
    }
    location["server"]["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(Exit::Missing)
}

fn channel_state(location: &Value, id: i64) -> Encryption {
    if location["kind"] != "channel" || location["channel_id"] != id {
        return Encryption::Unknown;
    }
    Encryption::resolve(location["e2ee"].as_bool(), None)
}

async fn encryption(client: &Client, dest: Option<Place>) -> Result<Encryption> {
    let enabled = flags(client, "get_settings", None).await?["e2ee"].as_bool();
    if enabled == Some(false) {
        return Ok(Encryption::Clear);
    }
    let channel = match dest {
        Some(Place::Channel(id)) => id,
        Some(Place::Thread(id)) => {
            let location = flags(client, "message_lookup", Some(id)).await?;
            let Some(channel) = location["channel_id"].as_i64().filter(|&n| n > 0) else {
                return Ok(Encryption::Unknown);
            };
            channel
        }
        Some(Place::Dm(_)) if enabled == Some(true) => return Ok(Encryption::Encrypted),
        _ => return Ok(Encryption::Unknown),
    };
    Ok(channel_state(
        &flags(client, "channel_location", Some(channel)).await?,
        channel,
    ))
}

pub(super) async fn raw_encryption(
    client: &Client,
    operation: &str,
    args: &Invocation,
) -> Result<Encryption> {
    let id = args
        .path
        .get("id")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0);
    let dest = match operation {
        "send_channel_message" => id.map(Place::Channel),
        "send_dm_message" => id.map(Place::Dm),
        "send_thread_message" | "edit_message" => id.map(Place::Thread),
        "create_scheduled" => args.body.as_ref().and_then(|v| {
            v["dm_id"]
                .is_null()
                .then(|| v["channel_id"].as_i64())
                .flatten()
                .map(Place::Channel)
        }),
        _ => None,
    };
    encryption(client, dest).await
}

pub(crate) fn safe_content(content: &str) -> bool {
    Fields::default().allow_argument("content", &Zeroizing::new(json!(content).to_string()))
        && !content
            .split_whitespace()
            .any(|word| rchat_identity::codes::secret_kind_of(word).is_some())
}

const INPUT_LIMIT: u64 = 1024 * 1024;

fn read_text(input: impl Read) -> Result<Zeroizing<String>> {
    let mut text = Zeroizing::new(String::new());
    input
        .take(INPUT_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| Exit::Usage)?;
    if text.len() as u64 > INPUT_LIMIT {
        return Err(Exit::Limit);
    }
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Ok(text)
}

fn submitted(raw: String, attached: bool) -> Result<Zeroizing<String>> {
    let text = if raw == "-" {
        read_text(io::stdin().lock())?
    } else {
        Zeroizing::new(raw)
    };
    if (!attached && text.trim().is_empty()) || !safe_content(&text) {
        eprintln!("Enter message text without a credential.");
        return Err(Exit::Usage);
    }
    Ok(text)
}

pub(super) struct Conversation {
    pub(super) client: Client,
    pub(super) place: Place,
    pub(super) device: Option<Device>,
}

impl Conversation {
    pub(super) async fn parent(&self) -> Result<Place> {
        let Place::Thread(root) = self.place else {
            return Ok(self.place);
        };
        let (place, parent) = locate(&self.client, root, None).await?;
        if place != parent {
            return Err(Exit::Refused);
        }
        Ok(parent)
    }

    pub(super) async fn device(&mut self) -> Result<&Device> {
        if self.device.is_none() {
            self.device = Some(
                self.client
                    .approved_encryption()
                    .await
                    .map_err(super::fail)?,
            );
        }
        self.device.as_ref().ok_or(Exit::NeedsApp)
    }

    pub(super) async fn send(&mut self, content: &str, reply: Option<i64>) -> Result<Message> {
        self.send_with_media(content, reply, None).await
    }

    async fn send_with_media(
        &mut self,
        content: &str,
        reply: Option<i64>,
        uploaded: Option<(&MediaRef, Place)>,
    ) -> Result<Message> {
        let parent = if let Some((_, expected)) = uploaded {
            if self.parent().await? != expected {
                eprintln!("The attachment destination changed. Nothing was posted.");
                return Err(Exit::Refused);
            }
            expected
        } else {
            self.place
        };
        let state = encryption(&self.client, Some(parent)).await?;
        if state != Encryption::Clear {
            if let (Place::Dm(id), Encryption::Encrypted, None, None) =
                (self.place, state, reply, uploaded)
            {
                return self
                    .device()
                    .await?
                    .send_dm(id, content)
                    .await
                    .map_err(requests::failure);
            }
            eprintln!(
                "This message needs encryption or the conversation's encryption status is unavailable. Open the conversation in RChat."
            );
            return Err(Exit::Refused);
        }
        let mut body: api::SendReq =
            serde_json::from_value(json!({"content":content, "reply_to":reply}))
                .map_err(|_| Exit::Error)?;
        body.media_id = uploaded.map(|(media, _)| Some(media.id.clone()));
        let api = self.client.api();
        let call = match self.place {
            Place::Channel(id) => api.send_channel_message(id, &body),
            Place::Dm(id) => api.send_dm_message(id, &body),
            Place::Thread(id) => api.send_thread_message(id, &body),
        };
        let message = call.send().await.map_err(requests::failure)?.value;
        if !self.matches(&message)
            || message.id <= 0
            || message.e2ee.is_some()
            || uploaded.is_some_and(|(stored, place)| {
                // The instance can remove photo metadata before storage. Compare
                // the posted reference with that result.
                message.unreadable
                    || home(message.channel_id, message.dm_id) != Ok(place)
                    || message.media.as_ref().is_none_or(|m| {
                        m.id != stored.id
                            || m.size != stored.size
                            || !live_upload(m, self.client.server_time_ms() / 1000)
                    })
            })
        {
            return Err(Exit::UnknownOutcome);
        }
        Ok(message)
    }

    pub(super) async fn edit(&mut self, id: i64, content: &str) -> Result<Message> {
        if content.trim().is_empty() || !safe_content(content) {
            return Err(Exit::Usage);
        }
        let original = self.at(id).await?;
        let parent = home(original.channel_id, original.dm_id)?;
        if original.unreadable
            || original.e2ee.is_some()
            || self.parent().await? != parent
            || encryption(&self.client, Some(parent)).await? != Encryption::Clear
        {
            return Err(Exit::Refused);
        }
        let body = serde_json::from_value(json!({"content":content})).map_err(|_| Exit::Error)?;
        let message = self
            .client
            .api()
            .edit_message(id, &body)
            .send()
            .await
            .map_err(requests::failure)?
            .value;
        if message.id != id
            || !self.matches(&message)
            || message.e2ee.is_some()
            || message.channel_id != original.channel_id
            || message.dm_id != original.dm_id
        {
            return Err(Exit::UnknownOutcome);
        }
        Ok(message)
    }

    pub(super) fn matches(&self, message: &Message) -> bool {
        match self.place {
            Place::Channel(id) => {
                message.channel_id == Some(id)
                    && message.dm_id.is_none()
                    && message.thread_root_id.is_none()
            }
            Place::Dm(id) => {
                message.dm_id == Some(id)
                    && message.channel_id.is_none()
                    && message.thread_root_id.is_none()
            }
            Place::Thread(id) => {
                message.thread_root_id == Some(id)
                    && home(message.channel_id, message.dm_id).is_ok()
            }
        }
    }

    pub(super) async fn history(
        &self,
        before: Option<i64>,
        after: Option<i64>,
        limit: Option<i64>,
    ) -> Result<Vec<Message>> {
        self.page(before, after, None, limit).await
    }

    /// An around query may return the next message if the requested one was removed.
    pub(super) async fn at(&self, id: i64) -> Result<Message> {
        if id <= 0 {
            return Err(Exit::Usage);
        }
        let mut rows = self.page(None, None, Some(id), Some(1)).await?;
        if rows.len() != 1 {
            return Err(Exit::Missing);
        }
        rows.pop().filter(|m| m.id == id).ok_or(Exit::Missing)
    }

    async fn page(
        &self,
        before: Option<i64>,
        after: Option<i64>,
        around: Option<i64>,
        limit: Option<i64>,
    ) -> Result<Vec<Message>> {
        let api = self.client.api();
        let call = match self.place {
            Place::Channel(id) => api.channel_messages(
                id,
                &api::ChannelMessagesParams {
                    before,
                    after,
                    limit,
                    around,
                },
            ),
            Place::Dm(id) => api.dm_messages(
                id,
                &api::DmMessagesParams {
                    before,
                    after,
                    limit,
                    around,
                },
            ),
            Place::Thread(id) => api.thread_messages(
                id,
                &api::ThreadMessagesParams {
                    before,
                    after,
                    limit,
                    around,
                },
            ),
        };
        let mut result = call.send().await.map_err(requests::failure)?.value;
        if !result.iter().all(|m| self.matches(m)) {
            return Err(Exit::Error);
        }
        result.sort_by_key(|m| m.id);
        Ok(result)
    }

    async fn print(&mut self, messages: Vec<Message>, format: Format) -> Result<()> {
        let mut rows = Vec::with_capacity(messages.len());
        for message in &messages {
            rows.push(self.visible(message).await?);
        }
        Sink::new(false, None)?.write_format(render(&rows)?, format)
    }

    pub(super) async fn visible(&mut self, m: &Message) -> Result<Value> {
        let mut value = serde_json::to_value(m).map_err(|_| Exit::Error)?;
        if m.e2ee.is_some()
            && matches!(self.place, Place::Dm(_))
            && self.client.data_dir().is_some()
        {
            value["media"] = Value::Null;
            match self.device().await?.decrypt_dm_with_file(m).await {
                Ok(opened) => {
                    value["content"] = opened.text.into();
                    if let Some(file) = opened.file {
                        let name = rchat_cli_core::files::Name::received(file.filename());
                        value["media"] = json!({
                            "kind": "server", "encrypted": true, "filename": name.as_str(),
                            "size": file.size(), "mime": file.mime(),
                        });
                    } else if m.e2ee.as_ref().is_some_and(|e| e.media.is_some()) {
                        value["media"] = json!({"encrypted": true, "unavailable": true});
                    }
                }
                Err(_) => value["content"] = "[Encrypted message unavailable]".into(),
            }
            value["encrypted"] = true.into();
            if let Some(row) = value.as_object_mut() {
                row.remove("e2ee");
                row.remove("annotations");
            }
        }
        Ok(value)
    }
}

fn render(value: &impl serde::Serialize) -> Result<Output> {
    let raw = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Exit::Error)?);
    Fields::default().render(&raw, Reveal::Withhold)
}

pub(super) fn display(value: &Value) -> Result<()> {
    Sink::new(false, None)?.write(render(value)?)
}

/// Return false when the downstream reader has finished receiving records.
pub(crate) fn stream_line(value: &Value) -> Result<bool> {
    let shown = render(value)?;
    write_record(
        &mut io::stdout().lock(),
        shown.public_json().ok_or(Exit::Error)?,
    )
}

fn write_record(out: &mut impl Write, line: &str) -> Result<bool> {
    match writeln!(out, "{line}").and_then(|_| out.flush()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(_) => Err(Exit::Error),
    }
}

fn chat_attachment(media: &Value) -> String {
    if media["unavailable"] == true
        || media["removed"] == true
        || media["removed_by_author"] == true
    {
        return " [attachment unavailable]".into();
    }
    match media["filename"].as_str() {
        Some(name) => format!(" [file {}]", text(name, Mode::Name)),
        None => String::new(),
    }
}

fn chat_line(value: Value) -> Result<bool> {
    let line = if matches!(render(&value)?, Output::Withheld) {
        "| [Private message withheld]".to_owned()
    } else {
        let file = chat_attachment(&value["media"]);
        format!(
            "| {}  {}  {}{file}",
            value["id"],
            text(
                value["author"]["username"].as_str().unwrap_or("?"),
                Mode::Name
            ),
            text(value["content"].as_str().unwrap_or_default(), Mode::Plain)
        )
    };
    write_record(&mut io::stdout().lock(), &line)
}

impl Conversation {
    async fn follow(&mut self, query: ReadArgs, chat: bool) -> Result<()> {
        let stop = crate::stop_signal()?;
        tokio::select! {
            _ = stop => Ok(()),
            result = self.stream(query, chat) => result,
        }
    }

    async fn stream(&mut self, query: ReadArgs, chat: bool) -> Result<()> {
        let sub = match self.place {
            Place::Channel(id) => {
                Subscriptions::default().subscribe(channel_server(&self.client, id).await?)
            }
            Place::Thread(id) => {
                let loc = flags(&self.client, "message_lookup", Some(id)).await?;
                match loc["server"].as_str() {
                    Some(server) => Subscriptions::default().subscribe(server),
                    None => Subscriptions::default(),
                }
            }
            Place::Dm(_) => Subscriptions::default(),
        };
        let mut events = self.client.events(sub).await.map_err(requests::failure)?;
        // Subscribe before the snapshot. Events already present in it are suppressed.
        loop {
            match events.next().await.transpose().map_err(requests::failure)? {
                Some(Event::Ready | Event::Resumed { .. }) => break,
                Some(Event::Disconnected { code }) => super::events::disconnected(code)?,
                Some(_) => continue,
                None => return Err(Exit::Unreachable),
            }
        }
        let mut last = query.after.unwrap_or(0);
        let mut lines = chat.then(input_lines);
        if chat {
            eprintln!(
                "Enter a message to send, or /quit to leave. Lines beginning with | are chat messages."
            );
        }
        let mut pending = self.history(None, query.after, query.limit).await?;
        let mut catching_up = query.after.is_some();
        loop {
            for m in pending.drain(..) {
                if m.id <= last {
                    continue;
                }
                last = m.id;
                let value = self.visible(&m).await?;
                let open = if chat {
                    chat_line(value)?
                } else {
                    stream_line(&value)?
                };
                if !open {
                    return Ok(());
                }
            }
            if catching_up {
                pending = self.history(None, Some(last), None).await?;
                if let Some(message) = pending.last() {
                    if message.id <= last {
                        return Err(Exit::Error);
                    }
                    continue;
                }
                catching_up = false;
            }
            tokio::select! {
                item = events.next() => match item.transpose().map_err(requests::failure)? {
                    Some(Event::Message { raw, .. }) => {
                        if let WsEvent::Message { message, .. } = *raw && self.matches(&message) {
                            pending.push(*message);
                        }
                    }
                    Some(Event::Resumed { .. }) => catching_up = true,
                    Some(Event::Raw(raw)) if matches!(*raw, WsEvent::Resync) => catching_up = true,
                    Some(Event::Disconnected { code }) => super::events::disconnected(code)?,
                    None => return Err(Exit::Unreachable),
                    _ => {}
                },
                line = async { match &mut lines {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }} => {
                    let Some(line) = line else { return Ok(()) };
                    if line == "/quit" { return Ok(()); }
                    if !line.trim().is_empty() {
                        if !safe_content(&line) {
                            eprintln!("That line looks like a credential and was withheld.");
                            continue;
                        }
                        self.send(&line, None).await?;
                    }
                },
            }
        }
    }
}

fn input_lines() -> tokio::sync::mpsc::Receiver<String> {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    std::thread::spawn(move || {
        for line in io::stdin().lines() {
            let Ok(line) = line else { break };
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    rx
}

impl Action {
    pub(super) async fn run(
        self,
        instance: Option<String>,
        account: Option<String>,
        data_dir: Option<PathBuf>,
        guest: bool,
        output: Option<Format>,
    ) -> Result<()> {
        let write = matches!(self, Self::Send(_) | Self::Chat { .. });
        if guest && matches!(self, Self::Read(ReadArgs { follow: true, .. })) {
            eprintln!(
                "Following live messages needs a signed-in account. Omit --follow for guest history."
            );
            return Err(Exit::Refused);
        }
        if matches!(self, Self::Chat { .. }) && !interactive() {
            eprintln!("Chat needs a terminal. Use read --follow to stream messages to a pipe.");
            return Err(Exit::SignIn);
        }
        if matches!(self, Self::Send(Send { edit: true, .. })) && !interactive() {
            eprintln!("Editing a message needs a terminal. Use - to read text from stdin.");
            return Err(Exit::Cancelled);
        }
        let format = match &self {
            Self::Read(ReadArgs { follow: false, .. }) | Self::Pins { .. } => {
                requests::format(output, data_dir.as_ref())?
            }
            _ => Format::Json,
        };
        let address = Destination::parse(match &self {
            Self::Read(args) => &args.place,
            Self::Chat { place } | Self::Pins { place } => place,
            Self::Send(args) => &args.place,
        })?;
        let operation = match (address.operation(write), &self) {
            ("channel_messages", Self::Pins { .. }) => "channel_pins",
            ("dm_messages", Self::Pins { .. }) => "dm_pins",
            (_, Self::Pins { .. }) => {
                eprintln!("Choose a channel or DM to see pinned messages.");
                return Err(Exit::Usage);
            }
            (operation, _) => operation,
        };
        let entry = catalog::entry(false, operation).ok_or(Exit::Error)?;
        let client = requests::connect_for(
            &entry,
            instance.as_deref(),
            account.as_deref(),
            data_dir.clone(),
            guest,
            address.url(),
        )
        .await?;
        let prepared = match &self {
            Self::Send(args) => Some(upload::Prepared::new(&client, args, data_dir).await?),
            _ => None,
        };
        let anchor = address.message();
        let place = address.resolve(&client, write).await?;
        let mut conversation = Conversation {
            client,
            place,
            device: None,
        };
        let outcome = self
            .perform(&mut conversation, prepared, format, anchor)
            .await;
        if let Some(device) = conversation.device {
            device.close().await;
        }
        outcome
    }

    async fn perform(
        self,
        conversation: &mut Conversation,
        prepared: Option<upload::Prepared>,
        format: Format,
        anchor: Option<i64>,
    ) -> Result<()> {
        match self {
            Self::Send(args) => {
                prepared
                    .ok_or(Exit::Usage)?
                    .send(conversation, args.reply_to)
                    .await
            }
            Self::Read(args) if args.follow => conversation.follow(args, false).await,
            Self::Read(args) => {
                let around = args
                    .around
                    .or(anchor.filter(|_| args.before.is_none() && args.after.is_none()));
                let messages = conversation
                    .page(args.before, args.after, around, args.limit)
                    .await?;
                conversation.print(messages, format).await
            }
            Self::Pins { .. } => {
                let api = conversation.client.api();
                let call = match conversation.place {
                    Place::Channel(id) => api.channel_pins(id),
                    Place::Dm(id) => api.dm_pins(id),
                    Place::Thread(_) => return Err(Exit::Usage),
                };
                let messages = call.send().await.map_err(requests::failure)?.value;
                if messages
                    .iter()
                    .any(|m| home(m.channel_id, m.dm_id) != Ok(conversation.place))
                {
                    return Err(Exit::Refused);
                }
                conversation.print(messages, format).await
            }
            Self::Chat { place } => {
                conversation
                    .follow(
                        ReadArgs {
                            place,
                            before: None,
                            after: None,
                            around: None,
                            limit: Some(20),
                            follow: true,
                        },
                        true,
                    )
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{client, message};
    use super::*;
    use axum::{
        Json, Router,
        routing::{get, patch},
    };
    use clap::Parser;

    #[test]
    fn a_finished_pipe_stops_following_and_other_io_errors_fail() {
        struct Closed(io::ErrorKind);
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(
            write_record(&mut Closed(io::ErrorKind::BrokenPipe), "line"),
            Ok(false)
        );
        assert_eq!(
            write_record(&mut Closed(io::ErrorKind::Other), "line"),
            Err(Exit::Error)
        );
    }

    #[test]
    fn send_requires_text_or_files_and_accepts_multiple_attachments() {
        assert!(crate::Options::try_parse_from(["rchat-cli", "send", "dm:2"]).is_err());
        assert!(crate::Options::try_parse_from(["rchat-cli", "send", "7", "-", "--edit"]).is_err());
        for args in [
            &["rchat-cli", "send", "7", "text"][..],
            &["rchat-cli", "send", "7", "--edit"],
            &["rchat-cli", "send", "dm:2", "--edit", "--file", "one"],
            &["rchat-cli", "send", "7", "--file", "one"],
            &[
                "rchat-cli",
                "send",
                "7",
                "text",
                "--file",
                "one",
                "--file",
                "two",
            ],
        ] {
            assert!(crate::Options::try_parse_from(args.iter().copied()).is_ok());
        }
        assert_eq!(submitted(" ".into(), false).err(), Some(Exit::Usage));
        assert!(submitted(String::new(), true).is_ok());
        assert_eq!(
            submitted(format!("file {}", "a".repeat(64)), true).err(),
            Some(Exit::Usage)
        );
    }

    #[test]
    fn line_chat_shows_hosted_and_peer_files_without_rendering_controls() {
        for kind in ["server", "p2p"] {
            let label = chat_attachment(&json!({"kind":kind,"filename":"note\n\u{1b}.txt"}));
            assert!(label.starts_with(" [file note") && label.ends_with(".txt]"));
            assert!(!label.chars().any(char::is_control));
        }
        assert_eq!(
            chat_attachment(&json!({"filename":"old.txt","removed":true})),
            " [attachment unavailable]"
        );
        assert_eq!(chat_attachment(&Value::Null), "");
    }

    #[tokio::test]
    async fn edits_require_the_exact_clear_message_and_verified_destination() {
        let app = Router::new()
            .route(
                "/api/v1/channels/7/messages",
                get(|| async { Json(vec![message(8)]) }),
            )
            .route(
                "/api/v1/settings",
                get(|| async { Json(json!({"e2ee":true})) }),
            )
            .route(
                "/api/v1/channels/7/location",
                get(|| async { Json(json!({"kind":"channel","channel_id":7,"e2ee":false})) }),
            )
            .route(
                "/api/v1/messages/8",
                patch(|Json(body): Json<Value>| async move {
                    assert_eq!(body, json!({"content":"updated"}));
                    let mut changed = message(8);
                    changed["content"] = "updated".into();
                    Json(changed)
                }),
            );
        let mut chat = Conversation {
            client: client(app).await,
            place: Place::Channel(7),
            device: None,
        };
        assert_eq!(chat.edit(7, "old").await.err(), Some(Exit::Missing));
        assert_eq!(chat.edit(8, "updated").await.unwrap().content, "updated");
        let app = Router::new()
            .route(
                "/api/v1/channels/7/messages",
                get(|| async { Json(vec![message(8)]) }),
            )
            .route(
                "/api/v1/settings",
                get(|| async { Json(json!({"e2ee":true})) }),
            )
            .route(
                "/api/v1/channels/7/location",
                get(|| async { Json(json!({"kind":"channel","channel_id":7,"e2ee":true})) }),
            );
        chat.client = client(app).await;
        assert_eq!(chat.edit(8, "private").await.err(), Some(Exit::Refused));
    }

    #[test]
    fn only_an_explicit_channel_flag_for_the_right_destination_is_authoritative() {
        for value in [
            json!({"kind":"channel","channel_id":5}),
            json!({"kind":"channel","channel_id":4,"e2ee":false}),
            json!({"kind":"dm","channel_id":5,"e2ee":false}),
            json!({"kind":"channel","channel_id":5,"e2ee":"false"}),
        ] {
            assert!(channel_state(&value, 5) == Encryption::Unknown);
        }
        for (flag, state) in [(true, Encryption::Encrypted), (false, Encryption::Clear)] {
            assert!(
                channel_state(&json!({"kind":"channel","channel_id":5,"e2ee":flag}), 5) == state
            );
        }
    }
}
