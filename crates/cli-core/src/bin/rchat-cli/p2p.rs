//! One authenticated account and one native identity per invocation. A peer
//! place always comes from that identity, never from the hosted chat resolver.
#[path = "p2p/contacts.rs"]
mod contacts;
#[path = "p2p/identity.rs"]
mod identity;
#[path = "p2p/posts.rs"]
mod posts;
#[path = "p2p/rooms.rs"]
mod rooms;

use super::{
    Exit, LocalBook, Result, directory, discover, input, interactive, name, requests,
    restore_checked, secret, unlock,
};
use clap::Subcommand;
use identity::Operation;
use rchat_cli_core::{
    files::read_regular as read_file,
    output::{Fields, Reveal, Sink},
};
use rchat_client::{Client, Error, Identity, PeerOptions};
use serde_json::{Value, json};
use std::{env, net::IpAddr, path::PathBuf};
use zeroize::Zeroizing;

#[derive(clap::Args)]
#[command(
    after_help = "Use a saved interactive account. Peers can see the IP chosen with --interface unless you use --relay-only. Opening a device retries queued messages.\nOnly send queues offline. Replies and changes need a live peer. Edits, deletions and reactions have no storage receipt and return exit 13 after local save.\nUse the app to create or leave servers, issue invites, join public links and manage servers."
)]
pub(super) struct Args {
    /// Local identity slot in this account. The first new slot defaults to main.
    #[arg(long, global = true, value_name = "SLOT", value_parser = slot)]
    identity: Option<String>,
    /// Local IP to bind. Required when opening or creating a device.
    #[arg(long, global = true, value_name = "IP")]
    interface: Option<IpAddr>,
    /// Use only the instance's authenticated UDP TURN relay. Never connect directly.
    #[arg(long, global = true, conflicts_with = "allow_relay")]
    relay_only: bool,
    /// Allow incoming offers using this additional relay host to learn the IP.
    #[arg(long, global = true, value_name = "HOST")]
    allow_relay: Vec<String>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Manage a P2P identity attached to the selected account.
    #[command(subcommand)]
    Identity(Operation),
    /// Place or answer a direct voice call over an authenticated contact session.
    Call(super::voice::PeerCallArgs),
    #[command(flatten)]
    Room(rooms::Action),
    #[command(flatten)]
    Post(posts::Action),
}

fn slot(value: &str) -> std::result::Result<String, &'static str> {
    if !(1..=64).contains(&value.len())
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        || rchat_identity::codes::secret_kind_of(value).is_some()
    {
        return Err("Use 1 to 64 letters, digits, dashes or underscores.");
    }
    Ok(value.to_owned())
}

pub(super) fn select(slots: &[String], requested: Option<String>, new: bool) -> Result<String> {
    if new {
        if slots.len() >= 8 {
            eprintln!("This account already has eight P2P identities.");
            return Err(Exit::Limit);
        }
        let selected = match requested {
            Some(value) => value,
            None if slots.is_empty() => "main".into(),
            None => {
                eprintln!("Choose a new local name with --identity SLOT.");
                return Err(Exit::Usage);
            }
        };
        if slots.iter().any(|s| s.eq_ignore_ascii_case(&selected)) {
            eprintln!("That P2P identity already exists. Choose a different slot.");
            return Err(Exit::Conflict);
        }
        return Ok(selected);
    }
    let selected = match (requested, slots) {
        (Some(value), _) => value,
        (None, [only]) => only.clone(),
        (None, []) => {
            eprintln!("This account has no P2P identity. Use p2p identity create or import.");
            return Err(Exit::Missing);
        }
        (None, _) => {
            for local in slots.iter().filter(|s| slot(s).is_ok()) {
                eprintln!("  {}", name(local));
            }
            input("Enter the P2P identity slot to use.")?
        }
    };
    if !slots.contains(&selected) || slot(&selected).is_err() {
        eprintln!("No matching P2P identity in this account. Check p2p identity list.");
        return Err(Exit::Missing);
    }
    Ok(selected)
}

pub(super) fn interface_ip(interface: Option<IpAddr>) -> Result<IpAddr> {
    interface
        .map(|ip| ip.to_canonical())
        .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
        .ok_or_else(|| {
            eprintln!("Choose a local IP address with --interface IP. Use --relay-only to hide it from peers.");
            Exit::Usage
        })
}

fn options(slot: String, interface: Option<IpAddr>, relays: Vec<String>) -> Result<PeerOptions> {
    let ip = interface_ip(interface)?;
    // Reject credentials, ports and URLs before enrollment can create a
    // slot. The native transport applies the protocol's relay policy too.
    if relays.len() > 4
        || relays.iter().any(|host| {
            host.len() > 253
                || !host.is_ascii()
                || !url::Host::parse(host).is_ok_and(|h| h.to_string().eq_ignore_ascii_case(host))
        })
    {
        eprintln!("Use at most four relay host names without ports or credentials.");
        return Err(Exit::Usage);
    }
    let mut options = PeerOptions::new(slot, ip);
    options.allowed_relays = relays;
    Ok(options)
}

fn failure(error: Error) -> Exit {
    match error {
        Error::Peer => {
            eprintln!(
                "The P2P operation was unavailable. Check this identity, its room access and the peer connection."
            );
            Exit::Unreachable
        }
        Error::Transport => {
            eprintln!("Could not complete the connection to the P2P service or peer.");
            Exit::Unreachable
        }
        Error::Content => {
            eprintln!("The P2P input was rejected. Check the data and any transfer passphrase.");
            Exit::Usage
        }
        Error::Storage => {
            eprintln!(
                "Cannot use the private P2P store. Check the selected slot and close any process using it."
            );
            Exit::Refused
        }
        Error::Attachment => {
            eprintln!("That P2P file is unavailable or could not be verified.");
            Exit::Refused
        }
        Error::TooLarge => {
            eprintln!("The file, message history or pending queue exceeds this device's limit.");
            Exit::Limit
        }
        _ => requests::failure(error),
    }
}

fn display(value: &Value) -> Result<()> {
    let raw = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Exit::Error)?);
    Sink::new(false, None)?.write(Fields::default().render(&raw, Reveal::Withhold)?)
}

fn check_account(guest: bool, token: bool, terminal: bool) -> Result<()> {
    if guest || token {
        eprintln!("P2P requires a saved account. Guests and personal tokens cannot open a device.");
        return Err(Exit::Refused);
    }
    if !terminal {
        eprintln!("P2P requires an interactive terminal for the saved account.");
        return Err(Exit::SignIn);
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
    check_account(
        guest,
        env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some(),
        interactive(),
    )?;
    let root = directory(data_dir)?;
    let book = LocalBook::open(&root)?;
    let mut args = args;
    let wait = match &mut args.action {
        Action::Room(rooms::Action::Send { wait, .. }) => Some(wait),
        Action::Post(action) => Some(action.wait()),
        _ => None,
    };
    if let Some(wait) = wait
        && wait.is_none()
    {
        *wait = Some(
            book.preferences()?
                .get("wait.p2p")?
                .parse()
                .map_err(|_| Exit::Usage)?,
        );
    }
    // Even opening for history can accept incoming signed records. Never
    // choose the most recently read account as an implicit writer.
    let local =
        requests::local_account(&book, instance.as_deref(), account.as_deref(), true, None)?;
    let account = local.id.as_deref().ok_or_else(|| {
        eprintln!("Sign in with rchat-cli account login before using P2P.");
        Exit::SignIn
    })?;
    let vault = unlock(&book, &local)?;
    let base = Client::builder(&local.origin)
        .data_dir(&local.data_dir)
        .storage_vault(vault.clone())
        .build()
        .map_err(requests::failure)?;
    discover(&base, local.instance_id.as_deref()).await?;
    let client = restore_checked(base, &local).await?;
    let slots = Identity::list(&client).await.map_err(failure)?;
    if matches!(args.action, Action::Identity(Operation::List)) {
        if args.identity.is_some() {
            eprintln!("Omit --identity to list the account's slots.");
            return Err(Exit::Usage);
        }
        return display(&json!({"account":account,"identities":slots}));
    }
    let new = matches!(
        args.action,
        Action::Identity(Operation::Create | Operation::Import { .. })
    );
    let local_slot = select(&slots, args.identity, new)?;
    eprintln!(
        "Using P2P identity {}/{}.",
        name(account),
        name(&local_slot)
    );
    if matches!(args.action, Action::Identity(Operation::Remove)) {
        return identity::remove(&client, &local_slot, || {
            crate::offline::remove_peer(&local, vault.as_ref(), &local_slot)
        })
        .await;
    }
    let mut options = options(local_slot.clone(), args.interface, args.allow_relay)?;
    options.relay_only = args.relay_only;
    let settings = client
        .api()
        .get_settings()
        .send()
        .await
        .map_err(requests::failure)?
        .value
        .settings;
    let policy = client
        .api()
        .account_policy()
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    let allowed = |key: &str| policy.values.get(key).and_then(Value::as_bool) == Some(true);
    // Direct calls follow P2P policy. The calls control applies only to
    // voice and calls hosted by the instance (wire::Settings::calls).
    if !settings.p2p || !allowed("p2p") {
        eprintln!("P2P is unavailable for this account or instance.");
        return Err(Exit::Disabled);
    }
    options.attachments = settings.p2p_attachments && allowed("p2p_attachments");
    if matches!(
        &args.action,
        Action::Room(rooms::Action::Send { file: Some(_), .. } | rooms::Action::Download { .. })
    ) && !options.attachments
    {
        eprintln!("P2P attachments are unavailable for this account or instance.");
        return Err(Exit::Disabled);
    }
    if options.relay_only {
        eprintln!(
            "This mode requires the instance's UDP TURN relay. Direct connections are disabled."
        );
    } else {
        eprintln!(
            "Direct P2P connections can reveal {} to peers.",
            options.interface
        );
    }
    let peer = match &args.action {
        Action::Identity(Operation::Create) => identity::create(&client, options).await?,
        Action::Identity(Operation::Import { file }) => {
            identity::import(&client, options, file).await?
        }
        _ => Identity::open(&client, options).await.map_err(failure)?,
    };
    // The native identity holds its own exclusive lease while listening.
    drop(book);
    let result = match args.action {
        Action::Identity(action) => action.run(&peer, &local_slot).await,
        Action::Room(action) => action.run(&peer).await,
        Action::Call(args) => super::voice::p2p_call(&peer, &root, account, args).await,
        Action::Post(action) => action.run(&peer).await,
    };
    peer.close().await;
    result
}

#[cfg(test)]
#[path = "p2p/tests.rs"]
mod tests;
