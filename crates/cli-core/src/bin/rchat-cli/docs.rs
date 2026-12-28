//! Offline documentation uses the same tree and operation descriptions as execution.
use super::{Exit, Options, Result};
use clap::{Arg, Command, CommandFactory, Parser};
use rchat_cli_core::api;
use std::{
    io::{self, Write},
    path::Path,
};

pub(super) fn version(verbose: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    let mut write = || -> io::Result<()> {
        writeln!(out, "rchat-cli {}", env!("CARGO_PKG_VERSION"))?;
        if !verbose {
            return Ok(());
        }
        let commit = option_env!("GITHUB_SHA")
            .filter(|id| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or("unavailable");
        let toolchain = option_env!("RUSTUP_TOOLCHAIN")
            .filter(|id| {
                id.len() <= 120
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
            .unwrap_or("unavailable");
        let state = |enabled| if enabled { "on" } else { "off" };
        writeln!(
            out,
            "Platform: {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        )?;
        writeln!(out, "Commit: {commit}")?;
        writeln!(out, "Toolchain: {toolchain}")?;
        writeln!(out, "Server: {}", state(cfg!(feature = "serve")))?;
        writeln!(
            out,
            "Embedded web client: {}",
            state(super::web::embedded())
        )?;
        writeln!(
            out,
            "WebAssembly: {}",
            state(super::plugin::wasm_available())
        )?;
        write!(out, "Bundled API SHA-256: ")?;
        for byte in api::document_sha256() {
            write!(out, "{byte:02x}")?;
        }
        writeln!(out)
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(_) => Err(Exit::Error),
    }
}

fn tree() -> Result<Command> {
    let mut root = Options::command().bin_name("rchat-cli");
    for (group, admin) in [("api", false), ("admin", true)] {
        let operations = api::entries(admin)
            .filter(|entry| entry.skipped().is_none())
            .map(|entry| Ok(entry.command()?.about(entry.summary)))
            .collect::<Result<Vec<_>>>()?;
        root = root.mut_subcommand(group, |parent| parent.subcommands(operations));
    }
    for &group in super::actions::GROUPS {
        let operations = super::actions::operations(group)?
            .into_iter()
            .map(|(verb, entry)| {
                Ok(entry
                    .command()?
                    .bin_name(format!("rchat-cli {group} {verb}"))
                    .name(verb)
                    .about(entry.summary))
            })
            .collect::<Result<Vec<_>>>()?;
        root = root.mut_subcommand(group, |parent| parent.subcommands(operations));
    }
    if let Some(call) = root
        .find_subcommand("voice")
        .and_then(|cmd| cmd.find_subcommand("call"))
        .cloned()
    {
        root = root.mut_subcommand("dm", |dm| dm.subcommand(call));
    }
    Ok(root)
}

pub(super) fn completion(shell: clap_complete::Shell) -> Result<()> {
    let mut bytes = Vec::new();
    clap_complete::generate(shell, &mut tree()?, "rchat-cli", &mut bytes);
    io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|_| Exit::Error)
}

fn manual(command: &Command) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    clap_mangen::Man::new(command.clone())
        .manual("RChat")
        .render(&mut bytes)
        .map_err(|_| Exit::Error)?;
    bytes.extend_from_slice(b".SH ENVIRONMENT\nRCHAT_CLI_INSTANCE selects the site. RCHAT_ACCOUNT selects a saved account. RCHAT_TOKEN_FILE selects a private file containing a scoped personal token for scripts.\n.SH FILES\nRCHAT_DATA_DIR defaults to ~/.rchat-cli. Interactive accounts use the system keychain or a local passphrase. Use rchat-cli config path to find config.toml.\n");
    for setting in rchat_cli_core::account::config::CONFIG {
        writeln!(
            bytes,
            ".TP\n{} (default {})\n{}",
            setting.key, setting.default, setting.help
        )
        .map_err(|_| Exit::Error)?;
    }
    bytes.extend_from_slice(
        b".SH EXIT STATUS\nZero means success. See rchat-cli help exit-codes for the full list.\n",
    );
    Ok(bytes)
}

pub(super) fn man(out: Option<&Path>) -> Result<()> {
    let mut root = tree()?;
    root.build();
    let Some(dir) = out else {
        return io::stdout()
            .lock()
            .write_all(&manual(&root)?)
            .map_err(|_| Exit::Error);
    };
    std::fs::create_dir_all(dir).map_err(|_| Exit::Error)?;
    let commands = std::iter::once(&root)
        .chain(root.get_subcommands().filter(|c| {
            (c.has_subcommands() && c.get_name() != "help") || c.get_name() == "serve"
        }));
    let mut files = vec![];
    for cmd in commands {
        let name = cmd.get_bin_name().ok_or(Exit::Error)?.replace(' ', "-");
        let dest = dir.join(format!("{name}.1"));
        if dest.try_exists().map_err(|_| Exit::Error)? {
            eprintln!("A manual page already exists. Choose a different directory.");
            return Err(Exit::Conflict);
        }
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| Exit::Error)?;
        file.write_all(&manual(cmd)?).map_err(|_| Exit::Error)?;
        files.push((file, dest));
    }
    for (file, path) in files {
        file.persist_noclobber(path).map_err(|_| Exit::Error)?;
    }
    Ok(())
}

// Clap's built-in help knows only the static command tree. Parse our extra
// forms with the same global options, then leave all other help to Clap.
pub(super) fn parse() -> clap::error::Result<Option<Options>> {
    if std::env::args_os().any(|arg| arg == "help")
        && let Ok(matches) = Options::command()
            .disable_help_subcommand(true)
            .subcommand(
                Command::new("help")
                    .arg(Arg::new("name").required(true))
                    .arg(Arg::new("operation")),
            )
            .try_get_matches()
        && let Some(help) = matches.subcommand_matches("help")
        && let Some(name) = help.get_one::<String>("name")
    {
        match (help.get_one::<String>("operation"), topic(name)) {
            (None, Some(text)) => {
                println!("{text}");
                return Ok(None);
            }
            (Some(op), _)
                if !op.starts_with('-')
                    && (matches!(name.as_str(), "api" | "admin")
                        || super::actions::GROUPS.contains(&name.as_str())) =>
            {
                return Options::try_parse_from(["rchat-cli", name, op, "--help"]).map(Some);
            }
            _ => {}
        }
    }
    Options::try_parse().map(Some)
}

fn topic(name: &str) -> Option<&'static str> {
    Some(match name {
        "places" => {
            "Use a channel ID, channel:5, dm:5, thread:123, lobby#general or @bob. For read, pins, send, chat and tui you can also use a channel, DM, thread or message link such as https://chat.example/s/lobby/5/123/. A message link selects its conversation. A saved account must match the link's instance. Guests and scripts must set --instance HOST. Select --account name@host when several accounts match."
        }
        "backups" => {
            "For saved text, run rchat-cli downloads, then rchat-cli export --out saved.zip. The ZIP is unencrypted and excludes attachments, encrypted messages and peer history. Keep it private. Use rchat-cli import saved.zip --check to check the file and count conflicts locally. Import without --check verifies messages online and never replaces an existing copy.\n\nFor encrypted history keys and trust, run rchat-cli device backup on an approved device. On the destination, enroll the device and run rchat-cli device restore. Enter the twelve words only at the private prompt. Use device backup-check to count items without opening keys. Keep another approved device until you have checked your history."
        }
        "secrets" => {
            "Commands and arguments can appear in shell history or the process list. Send private text with - on stdin. Use --body - or an individual --FIELD-stdin or --FIELD-env NAME for secrets. Use --out FILE to save a private response or --show-secret to reveal one. Keep the data folder private. Admin commands can remain in shell history. Local API history omits arguments and responses. Use history --admin to include admin operations."
        }
        "plugins" => {
            "Use plugin inspect FILE or plugin verify FILE before installing a package. Use plugin list, plugin grants ID, plugin enable ID, then plugin run ID. Each run takes one visible line. A plugin has no file, network or account access. Never enter passwords, tokens or recovery words."
        }
        "daemon" => {
            "Run daemon start with a saved account, or daemon run for a foreground process. Use daemon accounts to inspect workers, daemon status for connection state, and daemon stop to exit. Desktop alerts show no message text."
        }
        "accounts" => {
            "Sign in with --instance HOST account login NAME. Select an account with account use NAME@HOST or --account NAME@HOST. Scripts use a scoped personal token in RCHAT_TOKEN_FILE. For SSO, use account login NAME --sso PROVIDER. Over SSH, forward a local port with ssh -L 8765:127.0.0.1:8765 HOST and use --sso-port 8765 --no-browser. Open the printed URL in your own browser. Use account recover NAME to reset a password with a backup phrase and sign out your other sessions. Set RCHAT_CLI_KEYSTORE=passphrase before signing in to a new data folder to choose a local passphrase."
        }
        "output" => {
            "API and view results default to JSON. Use -o table, -o plain or -o ndjson to print public rows. Private output keeps its original format. Events and follow mode use one JSON record per line. Control characters are escaped. Private fields are withheld unless you request a reveal or a private output file."
        }
        "exit-codes" => {
            "0 Success\n1 Error\n2 Usage\n3 Not found\n4 Sign in\n5 Refused\n6 Busy\n7 Conflict\n8 Unreachable\n9 Server error\n10 Cancelled\n11 Disabled\n12 Needs the app\n13 Partial result\n14 Unknown outcome\n15 Limit"
        }
        _ => return None,
    })
}
