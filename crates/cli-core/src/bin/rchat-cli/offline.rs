//! Sealed conversation copies. Reads, listings and releases are entirely local.
use super::{
    Client, Exit, Instance, LocalAccount, LocalBook, Origin, Result, api, directory, input,
    interactive,
    messages::{Address, Destination, Place},
    name, requests, restore_checked, unlock,
};
use rchat_cli_core::output::{Fields, Reveal, Sink};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{env, net::IpAddr, path::PathBuf};
use zeroize::Zeroizing;

#[path = "offline/backup.rs"]
pub(crate) mod backup;
#[path = "offline/bulk.rs"]
mod bulk;
#[path = "offline/media.rs"]
mod media;
#[path = "offline/peer.rs"]
mod peer;
#[cfg(any(unix, windows))]
#[path = "offline/retention.rs"]
mod retention;
#[cfg(any(unix, windows))]
pub(crate) use retention::Retention;
#[path = "offline/store.rs"]
mod store;
#[cfg(test)]
#[path = "offline/tests.rs"]
mod tests;

use store::{CopyInfo, Store};

#[derive(clap::Args)]
pub(super) struct Args {
    #[command(subcommand)]
    action: Action,
}

impl Args {
    pub(super) fn list() -> Self {
        Self {
            action: Action::List,
        }
    }
}

impl From<Download> for Args {
    fn from(download: Download) -> Self {
        Self {
            action: Action::Set(download),
        }
    }
}

impl From<backup::Command> for Args {
    fn from(command: backup::Command) -> Self {
        Self {
            action: Action::Backup(command),
        }
    }
}

#[derive(clap::Subcommand)]
pub(super) enum Download {
    /// Keep permanent channel messages and their thread replies.
    Channel {
        /// Channel id, server#channel or local channel link.
        place: String,
        #[command(flatten)]
        progress: Progress,
    },
    /// Keep one existing direct conversation.
    Dm {
        /// DM id, @username or local DM link.
        place: String,
        #[command(flatten)]
        progress: Progress,
    },
    /// Save the server's text and forum channels as individual copies.
    Server {
        server: String,
        #[command(flatten)]
        progress: Progress,
    },
    /// Save all open, unblocked direct conversations as individual copies.
    Dms(Progress),
    /// Save the verified history available to an existing peer identity.
    P2p(peer::Args),
}

#[derive(clap::Subcommand)]
enum Action {
    #[command(flatten)]
    Backup(backup::Command),
    /// Save permanent history. Encrypted DM text requires an approved local device.
    #[command(alias = "keep")]
    Download {
        /// Channel id, channel:ID, server#channel, dm:ID, @username or local link.
        place: String,
        #[command(flatten)]
        progress: Progress,
    },
    #[command(flatten)]
    Set(Download),
    /// List local copies, their origins, sizes, message counts and last refresh times.
    List,
    /// Read the most recent saved messages in chronological order, without connecting.
    Read {
        /// Saved conversation id or label from offline list.
        place: String,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        before: Option<i64>,
        /// Only show this thread's root and replies.
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        thread: Option<i64>,
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=500))]
        limit: u32,
    },
    /// Save one downloaded, permanent hosted attachment to a directory you own.
    #[cfg(any(unix, windows))]
    File {
        place: String,
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        message: i64,
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
    },
    /// Refresh one saved conversation, or all copies for this account.
    Refresh {
        place: Option<String>,
        /// Print progress to stderr.
        #[arg(long)]
        wait: bool,
        /// Allow peer refreshes using this local IP. Peers can see the address.
        #[arg(long, value_name = "IP")]
        interface: Option<IpAddr>,
    },
    /// Delete one local copy. The conversation stays on the server.
    Release {
        place: String,
        /// Confirm removal without a prompt.
        #[arg(long)]
        yes: bool,
    },
}

impl Action {
    fn account(
        &self,
        book: &LocalBook,
        instance: Option<&str>,
        account: Option<&str>,
    ) -> Result<LocalAccount> {
        let write = !matches!(self, Self::List | Self::Read { .. });
        // Resolve the origin before opening any account or fetching bulk limits.
        // The live destination check still verifies channel and message IDs.
        let place = match self {
            Self::Download { place, .. }
            | Self::Set(Download::Channel { place, .. } | Download::Dm { place, .. }) => {
                Some(place)
            }
            _ => None,
        };
        let destination = place.map(|s| Destination::parse(s)).transpose()?;
        requests::local_account(
            book,
            instance,
            account,
            write,
            destination.as_ref().and_then(Destination::url),
        )
    }
}

#[derive(clap::Args, Default)]
pub(super) struct Progress {
    /// Print progress to stderr as each page arrives. Downloads always run in the foreground.
    #[arg(long)]
    wait: bool,
    /// Maximum size per hosted attachment, in MiB. Use 0 for text only. Defaults to 4.
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=16), conflicts_with = "automatic")]
    file_limit_mib: Option<u8>,
    /// Keep a rolling window of recent messages and small images while the daemon runs.
    #[arg(long)]
    automatic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Scope {
    Channel(i64),
    Dm(i64),
    Peer([u8; 32]),
}

impl Scope {
    fn from_place(place: Place) -> Result<Self> {
        match place {
            Place::Channel(id) if id > 0 => Ok(Self::Channel(id)),
            Place::Dm(id) if id > 0 => Ok(Self::Dm(id)),
            _ => {
                eprintln!("Choose a channel or DM. Its copy includes thread replies.");
                Err(Exit::Usage)
            }
        }
    }

    fn wire(self) -> String {
        match self {
            Self::Channel(id) => format!("c:{id}"),
            Self::Dm(id) => format!("d:{id}"),
            Self::Peer(_) => self.place(),
        }
    }

    fn place(self) -> String {
        match self {
            Self::Channel(id) => format!("channel:{id}"),
            Self::Dm(id) => format!("dm:{id}"),
            Self::Peer(id) => peer::key(id),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Target {
    scope: Scope,
    label: String,
}

impl Target {
    fn server(&self) -> Option<&str> {
        match self.scope {
            Scope::Channel(_) => self.label.split_once('#').map(|(name, _)| name),
            _ => None,
        }
    }

    fn matches(&self, address: &Address<'_>) -> bool {
        match address {
            Address::Id(id) => Scope::from_place(*id).ok() == Some(self.scope),
            Address::Name(server, channel) => {
                matches!(self.scope, Scope::Channel(_))
                    && self.label.to_lowercase() == format!("{server}#{channel}").to_lowercase()
            }
            Address::User(user) => {
                matches!(self.scope, Scope::Dm(_))
                    && self.label.to_lowercase() == format!("@{user}").to_lowercase()
            }
        }
    }
}

fn find<'a>(copies: &'a [CopyInfo], place: &str) -> Result<&'a CopyInfo> {
    let missing = || {
        eprintln!("No saved copy found. Run rchat-cli offline list to see saved conversations.");
        Exit::Missing
    };
    if place.starts_with("p2p:") {
        return copies
            .iter()
            .find(|c| c.target().scope.place() == place)
            .ok_or_else(missing);
    }
    let address = Address::parse(place)?;
    if matches!(address, Address::Id(Place::Thread(_))) {
        eprintln!("Choose the saved channel or DM and use --thread ID.");
        return Err(Exit::Usage);
    }
    let mut selected = copies.iter().filter(|c| c.target().matches(&address));
    let copy = selected.next().ok_or_else(missing)?;
    if selected.next().is_some() {
        eprintln!("More than one copy has that name. Use a channel or DM id.");
        return Err(Exit::Usage);
    }
    Ok(copy)
}

fn display(value: &impl Serialize) -> Result<()> {
    let raw = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Exit::Error)?);
    Sink::new(false, None)?.write(Fields::default().render(&raw, Reveal::Withhold)?)
}

fn list(local: &LocalAccount, copies: &[CopyInfo]) -> Result<()> {
    let rows = copies.iter().map(CopyInfo::describe).collect::<Vec<_>>();
    display(&json!({
        "account": local.id, "origin": local.origin, "instance_id": local.instance_id,
        "copies": rows
    }))
}

// Called while the account book is locked, after the session has been revoked.
pub(super) fn purge(local: &LocalAccount) -> Result<()> {
    if local.id.is_some() {
        store::purge(local)?;
    }
    Ok(())
}

pub(crate) fn remove_peer(
    local: &LocalAccount,
    vault: &dyn rchat_client::StorageVault,
    slot: &str,
) -> Result<()> {
    if store::folder(local)?
        .0
        .try_exists()
        .map_err(|_| Exit::Error)?
    {
        Store::open(local, vault)?.remove_peer(slot)?;
    }
    Ok(())
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    if guest || env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some() {
        eprintln!(
            "Offline copies belong to a saved local account. Guests and script tokens cannot use them."
        );
        return Err(Exit::Refused);
    }
    if !interactive() {
        eprintln!("Unlocking an account's offline copies requires an interactive terminal.");
        return Err(Exit::SignIn);
    }
    let book = LocalBook::open(&directory(data_dir)?)?;
    let local = args
        .action
        .account(&book, instance.as_deref(), account.as_deref())?;
    let Some(account) = local.id.as_deref() else {
        eprintln!("Sign in to a saved account before using offline copies.");
        return Err(Exit::SignIn);
    };
    let vault = unlock(&book, &local)?;
    let mut store = Store::open(&local, vault.as_ref())?;
    drop(book);
    match args.action {
        Action::Backup(command) => backup::run(command, &local, &mut store, vault.clone()).await,
        Action::List => list(&local, &store.copies),
        Action::Read {
            place,
            before,
            thread,
            limit,
        } => {
            let copy = find(&store.copies, &place)?.clone();
            let scope = copy.target().scope;
            match scope {
                Scope::Peer(_) => {
                    display(&store.read_peer(&copy, before, thread, limit as usize)?)?
                }
                _ => display(&store.read(&copy, before, thread, limit as usize)?)?,
            }
            store.viewed(scope)
        }
        #[cfg(any(unix, windows))]
        Action::File {
            place,
            message,
            out,
        } => {
            let copy = find(&store.copies, &place)?;
            media::extract(&store, copy, message, &out)
        }
        Action::Release { place, yes } => {
            let scope = find(&store.copies, &place)?.target().scope;
            let place = scope.place();
            if !yes
                && input(&format!(
                    "Delete the offline copy of {place} for {}? Type release to confirm.",
                    name(account)
                ))? != "release"
            {
                return Err(Exit::Cancelled);
            }
            store.release(scope)?;
            display(&json!({"account":account, "released":place}))
        }
        action => {
            tokio::select! {
                result = sync(&local, vault.clone(), &mut store, action) => {
                    let (updated, partial) = result?;
                    list(&local, &updated)?;
                    if partial { Err(Exit::Partial) } else { Ok(()) }
                }
                _ = crate::stop_signal()? => Err(Exit::Cancelled),
            }
        }
    }
}

pub(super) async fn connect(
    local: &LocalAccount,
    vault: std::sync::Arc<dyn rchat_client::StorageVault>,
) -> Result<(Client, bool, Option<api::BulkLimits>)> {
    let base = Client::builder(&local.origin)
        .data_dir(&local.data_dir)
        .storage_vault(vault)
        .build()
        .map_err(requests::failure)?;
    // Validate the same discovery response that supplies the pacing limits
    // before loading the session or sending any account credential.
    let doc = base
        .api()
        .instance()
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    let origin = Origin::parse(base.origin()).ok_or(Exit::Usage)?;
    Instance::discover(
        &origin,
        local.instance_id.as_deref(),
        &serde_json::to_vec(&doc).map_err(|_| Exit::Error)?,
    )
    .map_err(|_| Exit::Refused)?;
    let client = restore_checked(base, local).await?;
    Ok((client, doc.features.bulk == Some(true), doc.limits.bulk))
}

async fn sync(
    local: &LocalAccount,
    vault: std::sync::Arc<dyn rchat_client::StorageVault>,
    store: &mut Store<'_>,
    action: Action,
) -> Result<(Vec<CopyInfo>, bool)> {
    if let Action::Set(Download::P2p(args)) = &action {
        let ip = crate::p2p::interface_ip(args.interface)?;
        let (client, _, _) = connect(local, vault).await?;
        return peer::download(&client, store, args, ip).await;
    }
    let mut saved = Vec::new();
    let mut partial = false;
    // Missing scopes and empty refreshes can be resolved entirely locally.
    // Copy only peer origins, not the full set of withdrawal and edit records.
    let mut peer_work = None;
    if let Action::Refresh {
        place,
        wait,
        interface,
    } = &action
    {
        let copies = match place {
            Some(place) => std::slice::from_ref(find(&store.copies, place)?),
            None => store.copies.as_slice(),
        };
        if copies.is_empty() {
            return Ok((saved, false));
        }
        let peers: Vec<_> = copies.iter().filter_map(|c| c.peer.clone()).collect();
        if !peers.is_empty() {
            let only_peers = peers.len() == copies.len();
            match crate::p2p::interface_ip(*interface) {
                Ok(ip) => peer_work = Some((peers, only_peers, ip, *wait)),
                Err(exit) if only_peers => return Err(exit),
                Err(_) => partial = true,
            }
        }
    }
    let (client, hosted, limits) = connect(local, vault).await?;
    if let Some((peers, only_peers, interface, wait)) = peer_work {
        let result = peer::refresh(&client, store, &peers, interface, wait).await;
        if only_peers {
            return result;
        }
        match result {
            Ok((rows, missed)) => {
                saved = rows;
                partial = missed;
            }
            Err(_) => partial = true,
        }
    }
    let result = if hosted {
        bulk::download(&client, store, action, limits).await
    } else {
        eprintln!("This instance does not offer hosted offline downloads.");
        store.disable_hosted()?;
        Err(Exit::Disabled)
    };
    match result {
        Ok((rows, missed)) => {
            saved.extend(rows);
            Ok((saved, partial || missed))
        }
        Err(_) if !saved.is_empty() => Ok((saved, true)),
        Err(exit) => Err(exit),
    }
}
