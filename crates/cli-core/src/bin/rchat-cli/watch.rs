//! Watch the current, authorized state of one topic. A gateway event is a
//! reason to refresh that view, never an unfiltered record for the consumer.
use super::{
    Client, Exit, Result, events,
    messages::{Conversation, Destination, Place, channel_server, stream_line},
    requests,
};
use clap::ValueEnum;
use rchat_cli_core::api as catalog;
use rchat_client::{Event, Subscriptions, wire::WsEvent};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::time::{Instant, sleep, sleep_until};

#[path = "watch/filter.rs"]
mod filter;
#[path = "watch/snapshot.rs"]
mod snapshot;
#[path = "watch/stream.rs"]
mod stream;
#[cfg(test)]
#[path = "watch/tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
enum Topic {
    Me,
    Instance,
    Settings,
    Servers,
    Server,
    Dms,
    Unreads,
    Messages,
    Members,
    Presence,
    Friends,
    Calls,
}

#[derive(clap::Args)]
#[command(
    after_help = "Try watch messages lobby#general, watch messages --dm 9, watch members lobby or watch presence lobby --user ada.\nEach line is JSON. Start with the snapshot value and apply each JSON Patch in order. Ctrl+C stops watching."
)]
pub(super) struct Args {
    /// Live topic for the selected account.
    #[arg(value_enum)]
    topic: Topic,
    /// Server name for server, members or presence. Conversation for messages.
    target: Option<String>,
    /// Server name. With messages, verify the channel belongs to this server.
    #[arg(long, conflicts_with = "dm")]
    server: Option<String>,
    /// Watch this channel ID instead of specifying a conversation.
    #[arg(long, conflicts_with_all = ["target","dm"], value_parser = clap::value_parser!(i64).range(1..))]
    channel: Option<i64>,
    /// Watch this DM ID instead of specifying a conversation.
    #[arg(long, conflicts_with = "target", value_parser = clap::value_parser!(i64).range(1..))]
    dm: Option<i64>,
    /// Restrict presence to named users (repeat up to 200 times).
    #[arg(long = "user", value_name = "NAME")]
    users: Vec<String>,
    /// Messages or members in the live window (default 50).
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..=50))]
    limit: Option<i64>,
}

fn usage(message: &str) -> Exit {
    eprintln!("{message}");
    Exit::Usage
}

fn name(raw: &str) -> Result<String> {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.contains(['/', '\\', '#', '?'])
        || raw.chars().any(char::is_control)
        || rchat_identity::codes::secret_kind_of(raw).is_some()
    {
        return Err(usage("Choose a valid server or user name."));
    }
    Ok(raw.to_lowercase())
}

impl Args {
    /// Reject misplaced filters before opening an account. A mistyped scope
    /// must never silently turn into a broader subscription.
    fn validate(&mut self) -> Result<()> {
        if !matches!(self.topic, Topic::Messages | Topic::Members) && self.limit.is_some() {
            return Err(usage("--limit applies to messages and members only."));
        }
        if self.topic != Topic::Presence && !self.users.is_empty() {
            return Err(usage("--user applies to presence only."));
        }
        if self.users.len() > 200 {
            return Err(usage("Choose at most 200 users."));
        }
        for user in &mut self.users {
            *user = name(user)?;
        }
        self.users.sort();
        self.users.dedup();
        if self.topic != Topic::Messages && (self.channel.is_some() || self.dm.is_some()) {
            return Err(usage("--channel and --dm apply to messages only."));
        }
        match self.topic {
            Topic::Server | Topic::Members | Topic::Presence => {
                if self.server.is_some() && self.target.is_some() {
                    return Err(usage("Choose a server only once."));
                }
                self.server = self.server.take().or(self.target.take());
                if self.server.is_none() {
                    return Err(usage("This topic needs a server name."));
                }
            }
            Topic::Messages => {
                if let Some(id) = self.channel {
                    self.target = Some(format!("channel:{id}"));
                } else if let Some(id) = self.dm {
                    self.target = Some(format!("dm:{id}"));
                } else if self.target.is_none() {
                    return Err(usage("Choose a conversation, --channel ID or --dm ID."));
                }
            }
            _ if self.server.is_some() || self.target.is_some() => {
                return Err(usage("This topic takes no server or conversation."));
            }
            _ => {}
        }
        self.server = self.server.as_deref().map(name).transpose()?;
        if let (Some(server), Some(target)) = (&self.server, &mut self.target) {
            if target.starts_with('#') {
                target.insert_str(0, server);
            } else if target.starts_with('@') || target.starts_with("dm:") {
                return Err(usage("A DM does not belong to a server. Omit --server."));
            }
        }
        Ok(())
    }
}

struct Window {
    chat: Conversation,
    parent: Place,
}

struct Watch {
    args: Args,
    client: Client,
    me: String,
    window: Option<Window>,
    calls: BTreeMap<i64, Value>,
}

pub(super) async fn run(
    mut args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    args.validate()?;
    if guest {
        eprintln!("Live topics need a signed-in account. Use the public API for guest reads.");
        return Err(Exit::Refused);
    }
    let stop = events::stop_signal()?;
    tokio::pin!(stop);
    let Some(mut watch) = events::until_stopped(&mut stop, async {
        let dest = args.target.as_deref().map(Destination::parse).transpose()?;
        let entry = catalog::entry(false, "me").ok_or(Exit::Error)?;
        let client = requests::connect_for(
            &entry,
            instance.as_deref(),
            account.as_deref(),
            data_dir,
            guest,
            dest.as_ref().and_then(Destination::url),
        )
        .await?;
        let me = client
            .account()
            .await
            .map_err(requests::failure)?
            .username
            .clone();
        let window = if let Some(dest) = dest {
            let chat = Conversation {
                place: dest.resolve(&client, false).await?,
                client: client.clone(),
                device: None,
            };
            let parent = chat.parent().await?;
            let server = match parent {
                Place::Channel(id) => Some(channel_server(&client, id).await?),
                Place::Dm(_) => None,
                Place::Thread(_) => return Err(Exit::Refused),
            };
            if args.server.is_some() && args.server != server {
                return Err(usage("Choose a channel on the selected server."));
            }
            args.server = server;
            Some(Window { chat, parent })
        } else {
            None
        };
        Ok(Watch {
            args,
            client,
            me,
            window,
            calls: BTreeMap::new(),
        })
    })
    .await?
    else {
        return Ok(());
    };
    let result = events::until_stopped(stop, watch.stream(stream_line)).await;
    if let Some(device) = watch.window.and_then(|w| w.chat.device) {
        device.close().await;
    }
    result.map(|_| ())
}

impl Watch {
    fn subscriptions(&self) -> Subscriptions {
        let mut sub = Subscriptions::default();
        if let Some(server) = &self.args.server {
            sub = sub.subscribe(server);
            if matches!(
                self.args.topic,
                Topic::Presence | Topic::Members | Topic::Server
            ) {
                sub = sub.viewing(server);
            }
        }
        if self.args.topic == Topic::Calls {
            // This ordering supplies the initial incoming calls before Ready.
            // Watching never sends a join, acceptance or microphone frame.
            sub = sub.voice_session();
        }
        sub
    }

    async fn stream(&mut self, mut emit: impl FnMut(&Value) -> Result<bool>) -> Result<()> {
        let mut output = stream::Output::new(self)?;
        let mut retry = Duration::from_secs(1);
        loop {
            self.calls.clear();
            let started = Instant::now();
            let result = match self.client.events(self.subscriptions()).await {
                Ok(mut events) => {
                    self.connection(&mut output, &mut emit, async || {
                        events::next(&mut events).await
                    })
                    .await
                }
                Err(error) => Err(requests::failure(error)),
            };
            match result {
                Err(Exit::Unreachable) => {
                    // Ordinary sockets are retried by the SDK. Voice snapshots
                    // end at disconnect, and HTTP refreshes can also fail.
                    if started.elapsed() >= Duration::from_secs(60) {
                        retry = Duration::from_secs(1);
                    }
                    sleep(retry).await;
                    retry = (retry * 2).min(Duration::from_secs(30));
                }
                result => return result,
            }
        }
    }

    async fn connection(
        &mut self,
        output: &mut stream::Output,
        emit: &mut impl FnMut(&Value) -> Result<bool>,
        mut next: impl AsyncFnMut() -> Result<Event>,
    ) -> Result<()> {
        let delay = match self.args.topic {
            Topic::Messages | Topic::Calls => Duration::from_millis(100),
            _ => Duration::from_millis(250),
        };
        let mut live = false;
        let mut dirty = false;
        let mut refresh = Instant::now();
        loop {
            // The socket is subscribed before the HTTP read. Events arriving
            // during it are queued by the SDK. Coalesce bursts without pushing
            // the deadline back on every event.
            if dirty && Instant::now() >= refresh {
                dirty = false;
                if !output.publish(self.snapshot().await?, emit)? {
                    return Ok(());
                }
                refresh = Instant::now() + delay;
            }
            let event = tokio::select! {
                _ = sleep_until(refresh), if dirty => continue,
                event = next() => event?,
            };
            match event {
                Event::Ready | Event::Resumed { .. } => {
                    live = true;
                    dirty = true;
                }
                Event::Disconnected { code } => {
                    events::disconnected(code)?;
                    live = false;
                    dirty = false;
                }
                Event::Raw(raw) | Event::Message { raw, .. } => {
                    if let WsEvent::Error { reason, .. } = raw.as_ref() {
                        let kind = reason.as_ref().map(|r| serde_json::json!(r.kind));
                        let kind = kind.as_ref().and_then(Value::as_str);
                        eprintln!(
                            "The live subscription was refused ({}).",
                            kind.unwrap_or("access denied")
                        );
                        return Err(rchat_cli_core::exit_for(403, kind));
                    }
                    if self.args.topic == Topic::Calls && matches!(*raw, WsEvent::Resync) {
                        // Reopen to get a complete roster, including removals.
                        return Err(Exit::Unreachable);
                    }
                    if self.changed(&raw) && live {
                        dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
}
