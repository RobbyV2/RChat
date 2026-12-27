//! Hosted voice sessions belong to a foreground terminal. Browser handoff
//! and read-only watching never claim a seat or open an audio device.
use super::{
    Client, Exit, LocalBook, Origin, Result, api, directory,
    messages::{Address, Place, display},
    name, requests, restored,
};
use rchat_cli_core::api as catalog;
use serde_json::{Value, json};
use std::{env, path::PathBuf};
use url::Url;

#[path = "voice/audio.rs"]
mod audio;
#[path = "voice/control.rs"]
mod control;
#[path = "voice/live.rs"]
mod live;
#[path = "voice/media.rs"]
mod media;
#[path = "voice/peer.rs"]
mod peer;
pub(super) use peer::p2p_call;
#[path = "voice/watch.rs"]
mod watch;

#[derive(clap::Args)]
#[command(
    after_help = "Calls stay in this terminal. M mutes, D deafens, P toggles push to talk, Space talks, Q or Ctrl+C leaves. On a live stage H raises or lowers your hand and S steps down. Use --listen-only to keep the microphone disabled for the entire call. After 60 minutes without a key press the call ends, including in detached sessions. Configure voice.idle_leave or pass --idle-leave 0 to stay connected. Direct WebRTC may expose your network address to participants. Use --relay-only to require TURN. The terminal has no end-to-end media transforms. Use --open for encrypted or P2P calls in a hosted DM."
)]
pub(super) struct Args {
    #[command(subcommand)]
    action: Action,
}

/// Share the exact parser and controls between `dm call` and `voice call`.
pub(super) fn dm_call(words: Vec<String>) -> Result<Option<super::Command>> {
    use clap::{Args as _, FromArgMatches};
    let command = Args::augment_args(clap::Command::new("dm").bin_name("rchat-cli dm"));
    match command.try_get_matches_from(std::iter::once("dm".to_owned()).chain(words)) {
        Ok(matches) => Ok(Some(super::Command::Voice(
            Args::from_arg_matches(&matches).map_err(|_| Exit::Usage)?,
        ))),
        Err(e) if !e.use_stderr() => {
            e.print().map_err(|_| Exit::Error)?;
            Ok(None)
        }
        Err(_) => {
            eprintln!("Use rchat-cli dm call DM --help to see audio and browser options.");
            Err(Exit::Usage)
        }
    }
}

#[derive(clap::Subcommand)]
enum Action {
    /// List visible voice channels and their configured user limits.
    List { server: String },
    /// Follow voice rosters and call state as JSON lines without joining.
    Watch {
        /// Limit updates to one channel or DM, such as club#lounge or dm:4.
        place: Option<String>,
    },
    /// Join a hosted voice channel in the foreground.
    Join {
        /// Channel ID, channel:5 or club#lounge.
        channel: String,
        /// Require a TURN relay. Never advertise a direct address.
        #[arg(long, conflicts_with_all = ["open", "watch"])]
        relay_only: bool,
        #[command(flatten)]
        browser: Browser,
        #[command(flatten)]
        sound: Options,
    },
    /// Call or answer an existing hosted DM in the foreground.
    Call {
        /// DM ID, dm:5 or @username.
        dm: String,
        /// Require a TURN relay. Never advertise a direct address.
        #[arg(long, conflicts_with_all = ["open", "watch"])]
        relay_only: bool,
        /// Answer an incoming call only. Never start an outgoing call.
        #[arg(long, conflicts_with_all = ["open", "watch"])]
        answer_only: bool,
        #[command(flatten)]
        browser: Browser,
        #[command(flatten)]
        sound: Options,
    },
    /// Toggle the mic in a foreground call from another terminal.
    MuteMic,
    /// Toggle listening and mute the microphone while deafened.
    Deafen,
    /// Toggle push to talk in the foreground call.
    Ptt,
    /// Leave the foreground voice channel.
    Leave {
        /// Confirm leaving this channel without a prompt.
        #[arg(long)]
        yes: bool,
    },
    /// End the foreground DM call.
    Hangup {
        /// Confirm ending this DM call without a prompt.
        #[arg(long)]
        yes: bool,
    },
    /// Show the foreground call and its microphone state.
    Status,
    /// List local microphone and output device names without starting capture.
    Devices {
        /// Launch the default browser as well as showing the link.
        #[arg(long)]
        open: bool,
    },
}

#[derive(clap::Args)]
struct Browser {
    /// Continue in the browser without starting terminal audio.
    #[arg(long, conflicts_with = "native_audio")]
    open: bool,
    /// Show a browser link and watch events only until Ctrl+C.
    #[arg(long, conflicts_with = "native_audio")]
    watch: bool,
}

#[derive(clap::Args)]
#[command(
    after_help = "Both people must have saved each other's contact cards. The recipient runs rchat-cli p2p call ROOM --interface IP --answer-only first. The caller runs rchat-cli p2p call ROOM --interface IP. Use your own local IP address. Press Y to answer, Q or Ctrl+C to leave. Direct connections can reveal your network address. Use --relay-only to require TURN."
)]
pub(super) struct PeerCallArgs {
    /// Direct conversation ID from p2p contacts.
    room: String,
    /// Wait for this contact to ring and ask before accepting.
    #[arg(long)]
    answer_only: bool,
    #[command(flatten)]
    sound: Options,
}

#[derive(clap::Args, Default)]
#[group(id = "native_audio", multiple = true)]
struct Options {
    /// Microphone name from voice devices. Overrides voice.input.
    #[arg(long)]
    input: Option<String>,
    /// Speaker name from voice devices. Overrides voice.output.
    #[arg(long)]
    output_device: Option<String>,
    /// Listen without a microphone. Unmuting requires leaving and joining again.
    #[arg(long, conflicts_with_all = ["input", "muted", "ptt"])]
    listen_only: bool,
    /// Start with the mic off.
    #[arg(long)]
    muted: bool,
    /// Start in push-to-talk mode. Hold Space if supported, else tap to toggle.
    #[arg(long)]
    ptt: bool,
    /// Leave after this many minutes without keyboard input. Zero disables the timer.
    #[arg(long)]
    idle_leave: Option<u16>,
}

enum Target {
    Channel {
        server: String,
        id: i64,
        name: String,
        can_speak: bool,
    },
    Dm {
        id: i64,
        peer: String,
    },
}

async fn server(client: &Client, key: &str) -> Result<api::ServerDetail> {
    let room = client
        .api()
        .get_server(key)
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    if room.name != key.to_lowercase() {
        eprintln!("The instance returned a different server.");
        return Err(Exit::Refused);
    }
    Ok(room)
}

async fn list(client: &Client, key: &str) -> Result<()> {
    let room = server(client, key).await?;
    let channels: Vec<_> = room
        .channels
        .iter()
        .filter(|c| c.kind == api::ChannelKind::Voice)
        .map(|c| json!({"id":c.id, "name":c.name, "server":room.name, "user_limit":c.user_limit}))
        .collect();
    display(&Value::Array(channels))
}

impl Action {
    fn address(&self) -> Result<Option<Address<'_>>> {
        match self {
            Self::Join { channel, .. } => match Address::parse(channel)? {
                address @ (Address::Id(Place::Channel(_)) | Address::Name(..)) => Ok(Some(address)),
                _ => Err(Exit::Usage),
            },
            Self::Call { dm, .. } => match Address::parse(dm)? {
                Address::Id(Place::Channel(id)) if !dm.contains(':') => {
                    Ok(Some(Address::Id(Place::Dm(id))))
                }
                address @ (Address::Id(Place::Dm(_)) | Address::User(_)) => Ok(Some(address)),
                _ => Err(Exit::Usage),
            },
            Self::Watch { place: Some(place) } => match Address::parse(place)? {
                Address::Id(Place::Thread(_)) => Err(Exit::Usage),
                address => Ok(Some(address)),
            },
            _ => Ok(None),
        }
    }
}

fn encryption_guard(seal: api::SealView, native: bool) -> Result<()> {
    if native && (seal.on || seal.forced || seal.server_forced || seal.own) {
        eprintln!(
            "This conversation uses encryption. Add --open to call from an app with encrypted media support."
        );
        return Err(Exit::NeedsApp);
    }
    Ok(())
}

async fn resolve(client: &Client, address: Address<'_>, native: bool) -> Result<Target> {
    match address {
        Address::Name(key, channel) => {
            let room = server(client, key).await?;
            encryption_guard(room.seal, native)?;
            let wanted = channel.to_lowercase();
            let mut found = room
                .channels
                .into_iter()
                .filter(|c| c.name.to_lowercase() == wanted);
            let first = found.next();
            if found.next().is_some() {
                eprintln!("Several channels match. Use the channel ID.");
                return Err(Exit::Usage);
            }
            voice_channel(room.name, first)
        }
        Address::Id(Place::Channel(id)) => {
            let location = client
                .api()
                .channel_location(id)
                .send()
                .await
                .map_err(requests::failure)?
                .value;
            let api::LocatedRoom::Channel {
                channel_id,
                server: site,
                ..
            } = location
            else {
                return Err(Exit::Refused);
            };
            if id != channel_id {
                return Err(Exit::Refused);
            }
            let room = server(client, &site.name).await?;
            encryption_guard(room.seal, native)?;
            voice_channel(room.name, room.channels.into_iter().find(|c| c.id == id))
        }
        Address::User(_) | Address::Id(Place::Dm(_)) => {
            // Resolving a name must not create or reopen a DM.
            let expected = if let Address::User(peer) = &address {
                Some(peer.to_lowercase())
            } else {
                None
            };
            let Place::Dm(id) = address.resolve(client, false).await? else {
                return Err(Exit::Usage);
            };
            let rows = client
                .api()
                .list_dms(&api::ListDmsParams {
                    ids: Some(id.to_string()),
                    ..Default::default()
                })
                .send()
                .await
                .map_err(requests::failure)?
                .value;
            let [dm] = rows.as_slice() else {
                eprintln!("No matching DM. Check rchat-cli dms.");
                return Err(Exit::Missing);
            };
            if dm.id != id || expected.is_some_and(|peer| peer != dm.other.username.to_lowercase())
            {
                eprintln!("The instance returned a different conversation.");
                return Err(Exit::Refused);
            }
            if dm.is_self {
                eprintln!("You cannot call yourself.");
                return Err(Exit::Usage);
            }
            encryption_guard(dm.seal, native)?;
            Ok(Target::Dm {
                id,
                peer: dm.other.username.clone(),
            })
        }
        Address::Id(Place::Thread(_)) => Err(Exit::Usage),
    }
}

fn voice_channel(server: String, channel: Option<api::Channel>) -> Result<Target> {
    let channel = channel.ok_or_else(|| {
        eprintln!("No matching channel. Run rchat-cli voice list <server>.");
        Exit::Missing
    })?;
    if channel.kind != api::ChannelKind::Voice {
        eprintln!("Choose a voice channel.");
        return Err(Exit::Usage);
    }
    Ok(Target::Channel {
        server,
        id: channel.id,
        can_speak: channel
            .my_perms
            .and_then(|mask| u64::try_from(mask).ok())
            .is_some_and(|mask| mask & rchat_perms::registry::value("Speak") != 0),
        name: channel.name,
    })
}

// Mirror the web client's accountPath and viewPath. Never use an unqualified
// URL which can silently select another account in the browser profile.
fn link(origin: &Origin, user: &str, target: Option<&Target>) -> Result<Url> {
    if user.is_empty()
        || user.chars().count() > 100
        || user.contains('@')
        || user.trim() != user
        || user.chars().any(char::is_control)
    {
        return Err(Exit::Refused);
    }
    let owner = format!("@{user}@{}", origin.authority());
    // The web router parses these IDs as JavaScript numbers.
    let number = |id: i64| {
        (1..=9_007_199_254_740_991)
            .contains(&id)
            .then(|| id.to_string())
            .ok_or(Exit::Refused)
    };
    let mut url = match target {
        Some(Target::Channel { server, id, .. }) => {
            origin.path([owner.as_str(), "s", server, &number(*id)?])
        }
        Some(Target::Dm { id, .. }) => origin.path([owner.as_str(), "dm", &number(*id)?]),
        None => origin.path([owner.as_str()]),
    }
    .ok_or(Exit::Refused)?;
    url.path_segments_mut().map_err(|_| Exit::Refused)?.push("");
    Ok(url)
}

fn handoff(origin: &Origin, user: &str, target: Option<&Target>, open: bool) -> Result<()> {
    let url = link(origin, user, target).inspect_err(|_| {
        eprintln!("Cannot safely open this account or conversation in the browser.");
    })?;
    eprintln!(
        "Sign in as {} at {} in your browser, then open\n{url}",
        name(user),
        origin.as_str()
    );
    match target {
        Some(Target::Channel {
            server,
            name: channel,
            ..
        }) => {
            eprintln!(
                "Check {}#{} and choose Join voice. Use Leave voice to disconnect.",
                name(server),
                name(channel)
            );
        }
        Some(Target::Dm { peer, .. }) => {
            eprintln!(
                "Check the DM with {} and choose Call or answer there. Use Leave call to disconnect.",
                name(peer)
            );
        }
        None => eprintln!(
            "In Settings → General → Voice and video, choose Microphone input and Speaker output. Set Input mode for push to talk."
        ),
    }
    if target.is_some() {
        eprintln!(
            "Check encryption and microphone permissions there. The CLI never opens the mic or ends a browser call."
        );
    }
    if open && !launch(&url) {
        eprintln!("Could not launch the browser. Open the link above manually.");
        return Err(Exit::NeedsApp);
    }
    Ok(())
}

fn launch(url: &Url) -> bool {
    use std::process::Stdio;
    for mut command in open::commands(url.as_str()) {
        // Preserve the launcher's target on Windows/WSL, where it passes
        // the URL as data through the environment, never as script text.
        let env_target = command.get_envs().any(|(key, _)| key == "OPEN_RS_TARGET");
        command
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if env_target {
            command
                .env("OPEN_RS_TARGET", url.as_str())
                .env("WSLENV", "OPEN_RS_TARGET");
        }
        for key in [
            "PATH",
            "HOME",
            "USER",
            "LANG",
            "DISPLAY",
            "XAUTHORITY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XDG_CURRENT_DESKTOP",
            "DBUS_SESSION_BUS_ADDRESS",
            "USERPROFILE",
            "SystemRoot",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Ok(mut child) = command.spawn() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return true;
        }
    }
    false
}

// An omitted selector targets the one foreground call. An explicit unknown
// instance has no saved id and must never turn into that wildcard.
fn call_account(
    book: &LocalBook,
    instance: Option<&str>,
    account: Option<&str>,
) -> Result<Option<String>> {
    if instance.is_none() && account.is_none() {
        return Ok(None);
    }
    let local = requests::local_account(book, instance, account, true, None)?;
    local.id.map(Some).ok_or_else(|| {
        eprintln!("No saved account for this instance. Check rchat-cli account list.");
        Exit::Usage
    })
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    let address = args.action.address().inspect_err(|_| {
        eprintln!(
            "Use a channel ID or server#channel for voice, and dm:ID or @username for a call."
        );
    })?;
    let instance = instance.as_deref();
    let account = account.as_deref();
    let native = matches!(&args.action,
        Action::Join { browser, .. } | Action::Call { browser, .. }
            if !browser.open && !browser.watch);
    let answer_only = matches!(
        &args.action,
        Action::Call {
            answer_only: true,
            ..
        }
    );
    let client = match &args.action {
        Action::Devices { open: false } => return audio::devices(),
        Action::Status => {
            let root = directory(data_dir)?;
            let book = LocalBook::open(&root)?;
            let selected = call_account(&book, instance, account)?;
            return display(&control::status(&root, selected.as_deref()).unwrap_or(Value::Null));
        }
        Action::List { server } => {
            let entry = catalog::entry(false, "get-server").ok_or(Exit::Error)?;
            let client =
                requests::connect(&entry, instance, account, data_dir.clone(), guest).await?;
            return list(&client, server).await;
        }
        Action::Watch { .. } => {
            let entry = catalog::entry(false, "me").ok_or(Exit::Error)?;
            requests::connect(&entry, instance, account, data_dir.clone(), guest).await?
        }
        _ => {
            if !control::foreground()
                || guest
                || env::var_os("RCHAT_TOKEN").is_some()
                || env::var_os("RCHAT_TOKEN_FILE").is_some()
            {
                eprintln!("Use a foreground terminal and a saved account for voice calls.");
                return Err(Exit::Refused);
            }
            let root = directory(data_dir.clone())?;
            let book = LocalBook::open(&root)?;
            if let Some(op) = control::Operation::from_action(&args.action) {
                let selected = call_account(&book, instance, account)?;
                drop(book);
                let yes = matches!(
                    args.action,
                    Action::Leave { yes: true } | Action::Hangup { yes: true }
                );
                return control::request(&root, selected, op, yes).await;
            }
            let local = requests::local_account(&book, instance, account, true, None)?;
            restored(&book, &local).await?
        }
    };
    let target = match address {
        Some(address) => Some(resolve(&client, address, native).await?),
        None => None,
    };
    let user = client.account().await.map_err(requests::failure)?;
    let origin = Origin::parse(client.origin()).ok_or(Exit::Refused)?;
    match args.action {
        Action::Devices { open } => return handoff(&origin, &user.username, None, open),
        Action::Join {
            sound, relay_only, ..
        }
        | Action::Call {
            sound, relay_only, ..
        } if native => {
            let root = directory(data_dir)?;
            return live::run(
                &client,
                &user.username,
                target.ok_or(Exit::Usage)?,
                sound,
                answer_only,
                relay_only,
                &root,
            )
            .await;
        }
        Action::Join { browser, .. } | Action::Call { browser, .. } => {
            handoff(&origin, &user.username, target.as_ref(), browser.open)?;
            if !browser.watch {
                return Ok(());
            }
        }
        Action::Watch { .. } => {}
        _ => unreachable!(),
    }
    watch::run(&client, target.as_ref()).await
}

pub(super) fn status(root: &std::path::Path) -> Option<Value> {
    control::status(root, None)
}

#[cfg(test)]
#[path = "voice/tests.rs"]
mod tests;
