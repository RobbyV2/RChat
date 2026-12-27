use super::{Exit, Result, display, failure, input, name, read_file, secret};
use console::Term;
use rchat_cli_core::output::{Fields, Output, Reveal, Secret as Private, Sink};
use rchat_client::{Client, Error, Identity, PeerOptions};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

// Match p2pTrustText(null) in the native app's enrollment flow.
const TRUST: &str = "Your P2P identity key will be stored by this app on this device. Anyone who controls the app can read your P2P messages and act as you. Continue only if you trust this app.";
const TRANSFER_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(clap::Subcommand)]
pub(super) enum Operation {
    /// Create a new slot. Enter the public display name privately when prompted.
    Create,
    /// Move an encrypted P2P identity to a new slot, rotating its signing device.
    Import {
        /// Encrypted P2P section in JSON, up to 64 MiB.
        #[arg(long)]
        file: PathBuf,
    },
    /// Export a passphrase-protected P2P section without attachment bytes.
    Export {
        /// New private JSON file. Existing paths are refused.
        #[arg(long)]
        out: PathBuf,
    },
    /// List the selected account's local P2P slots.
    List,
    /// Show the selected identity's public identity and device IDs.
    Show,
    /// Share your contact card. The recipient must also send you their card.
    Card {
        /// Reveal the contact card on an alternate screen or to a pipe.
        #[arg(long, conflicts_with = "out")]
        show_secret: bool,
        /// Write the contact card to a new private file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Permanently remove the local identity after typing its exact slot.
    Remove,
}

pub(super) fn confirm(target: &str) -> Result<()> {
    // Keep whitespace and case significant for an irreversible action.
    let term = Term::stderr();
    term.write_str(&format!(
        "Type {} to confirm, or press Enter to cancel. ",
        name(target)
    ))
    .map_err(|_| Exit::Error)?;
    let typed = term.read_line().map_err(|_| Exit::Cancelled)?;
    (typed == target).then_some(()).ok_or(Exit::Cancelled)
}

pub(super) async fn remove(
    client: &Client,
    slot: &str,
    release: impl FnOnce() -> Result<()>,
) -> Result<()> {
    eprintln!(
        "Back up this identity first with p2p identity export --out FILE. Removing its local keys, offline copies, files and history cannot be undone. Other devices may retain copies."
    );
    confirm(slot)?;
    // A failed cleanup leaves the slot available for another attempt.
    release()?;
    Identity::remove(client, slot).await.map_err(failure)?;
    display(&json!({"removed":slot}))
}

// Native enrollment persists the device before connecting to signaling.
// An error during startup is not evidence that the slot is unused.
fn enrollment_error(error: Error) -> Exit {
    if matches!(error, Error::Transport | Error::Peer | Error::Storage) {
        eprintln!("The slot may already be saved. Check p2p identity list before trying again.");
    }
    failure(error)
}

pub(super) async fn create(client: &Client, options: PeerOptions) -> Result<Identity> {
    eprintln!("{TRUST}");
    if !input("Trust this app and create the identity? [y/N]")?.eq_ignore_ascii_case("y") {
        return Err(Exit::Cancelled);
    }
    let public = secret("Public P2P display name  ")?;
    let value = public.expose().trim();
    if value.is_empty()
        || value.chars().count() > 32
        || value.chars().any(char::is_control)
        || !Fields::default().allow_argument("name", &json!(value).to_string())
    {
        eprintln!("Choose a public name of 1 to 32 characters without credentials.");
        return Err(Exit::Usage);
    }
    Identity::create(client, options, value)
        .await
        .map_err(enrollment_error)
}

pub(super) async fn import(client: &Client, options: PeerOptions, path: &Path) -> Result<Identity> {
    let raw = read_file(path, TRANSFER_LIMIT)?;
    let section: Value = serde_json::from_slice(&raw).map_err(|_| {
        eprintln!("Supply the encrypted P2P JSON section from an identity export.");
        Exit::Usage
    })?;
    eprintln!("{TRUST}");
    eprintln!(
        "This imports an identity, contacts and history into a new slot. The move creates a new signing device and revokes the previous one. Use only your own trusted export."
    );
    confirm(&options.slot)?;
    let passphrase = secret("Transfer passphrase  ")?;
    Identity::import(client, options, section, passphrase)
        .await
        .map_err(enrollment_error)
}

async fn export(peer: &Identity, path: &Path) -> Result<()> {
    let sink = Sink::new(false, Some(path))?;
    let passphrase = secret("New transfer passphrase (at least 10 characters)  ")?;
    if passphrase.expose().trim().chars().count() < 10
        || passphrase.expose() != secret("Repeat transfer passphrase  ")?.expose()
    {
        eprintln!("Use at least 10 characters and enter the same passphrase twice.");
        return Err(Exit::Usage);
    }
    let section = peer.export(passphrase).await.map_err(failure)?;
    let data = Private::new(serde_json::to_string(&section).map_err(|_| Exit::Error)?);
    // The sink appends a newline. Never produce a file we cannot import.
    if data.expose().len() as u64 >= TRANSFER_LIMIT {
        eprintln!("This export exceeds the CLI's 64 MiB transfer limit.");
        return Err(Exit::Limit);
    }
    sink.write(Output::PrivateFile(data))?;
    eprintln!("Saved the encrypted identity and history. Attachment files are excluded.");
    Ok(())
}

pub(super) fn share_code(value: &str, reveal: Reveal) -> Output {
    // Preserve the pasteable contact or verification code, including in a file.
    let code = || Private::new(value.to_owned());
    match reveal {
        Reveal::Withhold => Output::Withheld,
        Reveal::PrivateFile => Output::PrivateFile(code()),
        Reveal::AlternateScreen => Output::AlternateScreen(code()),
        Reveal::Pipe => Output::Pipe(code()),
    }
}

impl Operation {
    pub(super) async fn run(self, peer: &Identity, slot: &str) -> Result<()> {
        match self {
            Self::Export { out } => export(peer, &out).await,
            Self::Card { show_secret, out } => {
                let sink = Sink::new(show_secret, out.as_deref())?;
                let reveal = sink.reveal();
                if reveal == Reveal::Withhold {
                    eprintln!("Contact card withheld. Use --show-secret or --out FILE.");
                }
                sink.write(share_code(peer.card(), reveal))
            }
            Self::Create | Self::Import { .. } | Self::Show => {
                if !matches!(self, Self::Show) {
                    eprintln!(
                        "Keep an encrypted backup with p2p identity export --out FILE. Copying the data folder alone may not restore this identity on another computer."
                    );
                }
                display(&json!({"slot":slot,"id":peer.id(),"device_id":peer.device_id()}))
            }
            Self::List | Self::Remove => Err(Exit::Usage),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_cards_are_withheld_by_default_and_private_exports_are_pasteable() {
        let code = "rcp1.example";
        assert!(matches!(
            share_code(code, Reveal::Withhold),
            Output::Withheld
        ));
        for reveal in [Reveal::Pipe, Reveal::PrivateFile, Reveal::AlternateScreen] {
            let out = share_code(code, reveal);
            assert!(out.public_json().is_none());
            assert!(!format!("{out:?}").contains(code));
        }
        let Output::PrivateFile(file) = share_code(code, Reveal::PrivateFile) else {
            panic!()
        };
        assert_eq!(file.expose(), code);
    }
}
