//! CLI preferences contain no credentials. The same keys drive completion,
//! validation, the manual and the human-readable listing.
use super::{Exit, LocalBook, Result};
use clap::builder::PossibleValuesParser;
use rchat_cli_core::account::config::{CONFIG, FILE, MAX_BYTES, Preferences};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
};
use zeroize::Zeroizing;
#[path = "config/transfer.rs"]
mod transfer;

fn keys() -> PossibleValuesParser {
    PossibleValuesParser::new(CONFIG.iter().map(|entry| entry.key))
}

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Show effective settings, including environment overrides.
    List,
    /// Print one effective value.
    Get {
        #[arg(value_parser = keys())]
        key: String,
    },
    /// Set one typed value in the private configuration file.
    Set {
        #[arg(value_parser = keys())]
        key: String,
        value: String,
    },
    /// Restore a setting to its default.
    Unset {
        #[arg(value_parser = keys())]
        key: String,
    },
    /// Print the path of the CLI preferences file.
    Path,
    /// Open the supported settings in VISUAL or EDITOR, then validate all changes.
    Edit,
    /// Print stored CLI preferences as TOML, excluding unknown fields and overrides.
    Export(transfer::Export),
    /// Merge TOML from stdin or review portable app settings before importing them.
    Import(transfer::Import),
}

impl Action {
    pub(super) async fn run(
        self,
        data_dir: Option<PathBuf>,
        instance: Option<String>,
        account: Option<String>,
        guest: bool,
    ) -> Result<()> {
        let root = super::directory(data_dir)?;
        match self {
            Self::Get { key } => println!("{}", Preferences::load(&root)?.get(&key)?),
            Self::List => {
                let prefs = Preferences::load(&root)?;
                for setting in CONFIG {
                    println!(
                        "{}\t{}\t{}",
                        setting.key,
                        prefs.get(setting.key)?,
                        setting.help
                    );
                }
            }
            Self::Path => println!("{}", super::name(&root.join(FILE).to_string_lossy())),
            Self::Edit => edit(root)?,
            Self::Set { key, value } => {
                LocalBook::open(&root)?.set_preference(&key, Some(&value))?
            }
            Self::Unset { key } => LocalBook::open(&root)?.set_preference(&key, None)?,
            Self::Export(args) => {
                return args
                    .run(&root, instance.as_deref(), account.as_deref(), guest)
                    .await;
            }
            Self::Import(args) if !args.is_stdin() => {
                return args.run(&root, instance.as_deref()).await;
            }
            Self::Import(_) => {
                let mut bytes = Zeroizing::new(Vec::new());
                io::stdin()
                    .lock()
                    .take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Exit::Error)?;
                LocalBook::open(&root)?.import_preferences(&bytes).inspect_err(|_| {
                    eprintln!("No preferences imported. Use config list to check supported keys and values.");
                })?;
            }
        }
        Ok(())
    }
}

fn edit(root: PathBuf) -> Result<()> {
    use std::{env, process::Command};
    if !super::interactive() {
        return Err(Exit::Cancelled);
    }
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|v| !v.is_empty())
        .ok_or_else(|| {
            eprintln!("Set VISUAL or EDITOR to the path of your text editor.");
            Exit::Usage
        })?;
    let original = LocalBook::open(&root)?.preferences()?.export()?;
    let mut draft = tempfile::Builder::new()
        .suffix(".toml")
        .tempfile_in(&root)
        .map_err(|_| Exit::Error)?;
    draft
        .write_all(original.as_bytes())
        .map_err(|_| Exit::Error)?;
    let draft = draft.into_temp_path();
    // Pass one path directly. Neither the editor name nor any preference is shell input.
    let status = Command::new(editor)
        .arg(&draft)
        .env_remove("RCHAT_TOKEN")
        .env_remove("RCHAT_TOKEN_FILE")
        .status()
        .map_err(|_| {
            eprintln!("Could not start the editor. Set VISUAL or EDITOR to a single executable.");
            Exit::Error
        })?;
    if !status.success() {
        return Err(Exit::Cancelled);
    }
    LocalBook::open(&root)?
        .apply_edited_preferences(&original, &draft)
        .inspect_err(|e| {
            if *e == Exit::Conflict {
                eprintln!("Preferences changed during editing. Reopen the editor to try again.");
            } else {
                eprintln!(
                    "The edited settings were invalid or unreadable. No changes were applied."
                );
            }
        })
}
