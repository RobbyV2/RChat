//! The notification owner controls its existing sessions. It does not run
//! arbitrary client commands, open forwarded paths or export credentials.

use super::{Exit, Result};
use std::path::PathBuf;

#[cfg(any(unix, windows))]
#[path = "daemon/control.rs"]
mod control;
#[cfg(any(unix, windows))]
#[path = "daemon/local.rs"]
mod local;
#[cfg(any(unix, windows))]
#[path = "daemon/notifications.rs"]
mod notifications;
#[cfg(any(unix, windows))]
#[path = "daemon/owner.rs"]
mod owner;
#[cfg(unix)]
#[path = "daemon/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "daemon/pipe.rs"]
mod platform;
#[cfg(any(unix, windows))]
#[path = "daemon/sessions.rs"]
mod sessions;
#[cfg(any(unix, windows))]
#[path = "daemon/unlock.rs"]
mod unlock;

#[derive(clap::Args)]
#[command(
    after_help = "Use a private data folder. The daemon trusts programs running as this user with access to that folder. Desktop history can retain account names, but no message text. Use --no-desktop to disable popups. For a passphrase, use a terminal or set RCHAT_CLI_PASSPHRASE_FILE to a private file outside the data folder."
)]
pub(super) struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Connect the selected saved account in the background.
    Start(Settings),
    /// Stay in the foreground for a service manager.
    Run(Settings),
    /// Show connection state for this data folder.
    Status {
        /// Emit a single JSON document.
        #[arg(long)]
        json: bool,
    },
    /// List accounts managed by the running daemon.
    Accounts {
        /// Emit a single JSON document.
        #[arg(long)]
        json: bool,
    },
    /// Show the authenticated control methods offered by the running daemon.
    Discover,
    /// Manage an existing connection. Specify the full --account USER@HOST.
    Session {
        #[arg(value_enum)]
        operation: SessionAction,
        /// Emit a single JSON document.
        #[arg(long)]
        json: bool,
    },
    /// Stop the notification daemon for this data folder.
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum SessionAction {
    /// Show this account's connection state.
    Show,
    /// Suspend the gateway, desktop notifications and automatic refresh until resumed.
    /// The daemon keeps the local vault unlocked. Stop it to release the vault.
    Park,
    /// Resume a parked account. A live session remains connected.
    Start,
    /// Reconnect immediately, including when parked or waiting to retry.
    Reconnect,
}

#[derive(clap::Args)]
struct Settings {
    #[arg(long, hide = true)]
    detached: bool,
    /// Keep all saved accounts connected (up to eight).
    #[arg(long)]
    all: bool,
    /// Listen for events without displaying desktop notifications.
    #[arg(long)]
    no_desktop: bool,
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    if guest
        || std::env::var_os("RCHAT_TOKEN").is_some()
        || std::env::var_os("RCHAT_TOKEN_FILE").is_some()
    {
        eprintln!("Use saved accounts for background notifications.");
        return Err(Exit::Refused);
    }
    #[cfg(any(unix, windows))]
    {
        let root = super::directory(data_dir)?;
        owner::command(args.action, instance, account, root)
            .await
            .inspect_err(|e| {
                eprintln!("{}", match e {
                    Exit::Busy => "The daemon or account folder is busy.",
                    Exit::Refused => "Use a private data folder owned by your user. Check the daemon's local credentials.",
                    Exit::Disabled => "Unlock the keychain, use a terminal, or set RCHAT_CLI_PASSPHRASE_FILE to a private file outside the data folder.",
                    Exit::Usage => "Use --account USER@HOST for session commands. Do not combine --all with an account or instance.",
                    Exit::Missing => "The daemon is stopped or is not managing this account. Check daemon status.",
                    Exit::Limit => "The daemon supports up to eight accounts. Choose an account with --account.",
                    Exit::Unreachable => "No response from the daemon. Check daemon status.",
                    Exit::UnknownOutcome => "Could not confirm the change. Check daemon status before retrying.",
                    Exit::SignIn => "Sign in to the selected account before starting the daemon.",
                    _ => "Could not run the daemon.",
                });
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (args, instance, account, data_dir);
        eprintln!("Daemon control needs a platform with authenticated local sockets.");
        Err(Exit::Disabled)
    }
}
