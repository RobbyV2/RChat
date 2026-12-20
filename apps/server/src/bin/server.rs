use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use rchat_server::api::admin_cli::{self, UserCommand};
use rchat_server::config::{AppConfig, CliOverrides};
use rchat_server::crypt::cli::{self as keys_cli, KeysCommand};
use rchat_server::db::cli::{self as db_cli, DbCommand};
use rchat_server::run::{self, RunOptions};
use std::io::Write;
use tracing::info;

/// The server's command line: with no command it runs the server.
#[derive(Debug, Parser)]
#[command(
    name = "server",
    about = "Runs the server, or manages its accounts and keys"
)]
struct Cli {
    #[command(flatten)]
    overrides: CliOverrides,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the widget bridge as a P2P member of published servers.
    Bridge,
    /// Check whether the local server is responding.
    Health {
        /// Also check the database, realtime connections and shutdown state.
        #[arg(long)]
        ready: bool,
    },
    /// Show the server version, source commit and database schema.
    Version {
        /// Print a JSON object.
        #[arg(long)]
        json: bool,
    },
    /// Print a completion script for Bash, Zsh or Fish.
    Completions {
        /// Shell that will load the generated script.
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Check configuration, database, keys, local ports, disk space and storage.
    Doctor {
        /// Print each check and its result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show settings and their sources. Secret values are redacted.
    Config {
        /// Print a JSON array.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<rchat_server::config::effective::ConfigCommand>,
    },
    /// Read the instance and server audit logs.
    Audit {
        #[command(subcommand)]
        action: admin_cli::audit::AuditCommand,
    },
    /// Set sign-up to open, closed or single sign-on only.
    Signup {
        #[arg(value_enum)]
        mode: rchat_server::api::features::Registration,
    },
    /// Manage accounts in the instance's database. Works while the server runs.
    User {
        #[command(subcommand)]
        action: UserCommand,
    },
    /// Manage the instance's encryption keys.
    Keys {
        #[command(subcommand)]
        action: KeysCommand,
    },
    /// Check uploaded files and remove expired uploads.
    Storage {
        #[command(subcommand)]
        action: rchat_server::api::media::cli::StorageCommand,
    },
    /// Maintain the instance's database.
    Db {
        #[command(subcommand)]
        action: DbCommand,
    },
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum Shell {
    Bash,
    Zsh,
    Fish,
}

fn completions(shell: Shell) -> Vec<u8> {
    let generator = match shell {
        Shell::Bash => clap_complete::Shell::Bash,
        Shell::Zsh => clap_complete::Shell::Zsh,
        Shell::Fish => clap_complete::Shell::Fish,
    };
    let mut script = Vec::new();
    clap_complete::generate(generator, &mut Cli::command(), "server", &mut script);
    script
}

fn version(json: bool) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let commit = env!("RCHAT_BUILD_COMMIT");
    let schema = rchat_server::db::SCHEMA_VERSION;
    match json {
        true => {
            serde_json::json!({"version": version, "commit": commit, "schema": schema}).to_string()
        }
        false => format!("RChat {version} (commit {commit}, database schema {schema})"),
    }
}

/// A variable read outside `AppConfig`: the log filter, which is set up before the
/// configuration loads so its errors are logged.
#[allow(clippy::disallowed_methods)]
fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn main() -> anyhow::Result<std::process::ExitCode> {
    rchat_server::install_tls_provider();
    let runtime = rchat_server::threads::runtime().build()?;
    rchat_server::threads::block_on(&runtime, "server", command_line)?
}

/// Does what the command line asks for: a command, or the server until it is told to stop.
async fn command_line() -> anyhow::Result<std::process::ExitCode> {
    let Cli { overrides, command } = Cli::parse();
    let config = || load_config(&overrides);
    match command {
        Some(Command::Bridge) => {
            use rchat_p2p_native::bridge;
            bridge::run(bridge::Config::read(process_env)?, shutdown_signal()).await?;
        }
        Some(Command::Health { ready }) => {
            rchat_server::server::probe::health(&config()?, ready).await?;
            println!("{}", if ready { "Ready" } else { "Healthy" });
        }
        Some(Command::Version { json }) => println!("{}", version(json)),
        Some(Command::Completions { shell }) => {
            std::io::stdout().lock().write_all(&completions(shell))?;
        }
        Some(Command::Doctor { json }) => {
            let (text, code) = rchat_server::config::doctor::report(&overrides, json).await?;
            println!("{text}");
            return Ok(std::process::ExitCode::from(code));
        }
        Some(Command::Config { json, action }) => {
            use rchat_server::config::effective::{self, ConfigCommand};
            let text = match action {
                Some(ConfigCommand::Explain { name }) => effective::explain(&name)?,
                None => effective::show(&overrides, json).await?,
            };
            println!("{text}");
        }
        Some(Command::Audit { action }) => {
            let out = std::io::BufWriter::new(std::io::stdout().lock());
            admin_cli::audit::run(&config()?, action, out).await?;
        }
        Some(Command::Signup { mode }) => {
            println!("{}", admin_cli::signup(&config()?, mode).await?)
        }
        Some(Command::User { action }) => println!("{}", admin_cli::run(&config()?, action).await?),
        Some(Command::Keys { action }) => println!("{}", keys_cli::run(&config()?, action).await?),
        Some(Command::Storage { action }) => {
            let out = std::io::BufWriter::new(std::io::stdout().lock());
            let code = rchat_server::api::media::cli::run(&config()?, action, out).await?;
            return Ok(std::process::ExitCode::from(code));
        }
        Some(Command::Db { action }) => {
            let (text, code) = db_cli::execute(&config()?, action).await?;
            println!("{text}");
            return Ok(std::process::ExitCode::from(code));
        }
        None => serve(config()?).await?,
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn load_config(overrides: &CliOverrides) -> anyhow::Result<AppConfig> {
    rchat_server::env_file::Sources::load()?;

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .event_format(rchat_server::log::security::Format)
        .with_env_filter(
            process_env(rchat_settings::items::RUST_LOG.env())
                .and_then(|filter| tracing_subscriber::EnvFilter::try_new(filter).ok())
                .unwrap_or_else(|| "info".into())
                .add_directive("rchat::security=info".parse()?),
        )
        .init();

    AppConfig::load(overrides)
}

async fn serve(config: AppConfig) -> anyhow::Result<()> {
    let running = run::start(config, RunOptions::default()).await?;
    shutdown_signal().await;
    running.shutdown().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("Received Ctrl+C, shutting down..."),
        _ = terminate => info!("Received SIGTERM, shutting down..."),
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use rchat_server::api::admin_cli::UserCommand;
    use serde_json::{Value, json};

    use rchat_server::crypt::cli::KeysCommand;
    use rchat_server::db::cli::DbCommand;

    use super::{Cli, Command};

    /// The commands, arguments and help texts of `cmd` and its subcommands.
    fn described(cmd: &clap::Command) -> Value {
        let args: Vec<Value> = cmd
            .get_arguments()
            .filter(|a| !a.is_hide_set() && a.get_id() != "help")
            .map(|a| {
                let value = a.get_action().takes_values().then(|| {
                    a.get_value_names()
                        .map(|names| names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
                        .unwrap_or_else(|| vec![a.get_id().as_str().to_uppercase()])
                        .join(" ")
                });
                json!({
                    "id": a.get_id().as_str(),
                    "long": a.get_long(),
                    "short": a.get_short().map(String::from),
                    "value": value,
                    "positional": a.is_positional(),
                    "required": a.is_required_set(),
                    "help": a.get_help().map(|h| h.to_string()),
                })
            })
            .collect();
        let commands: Vec<Value> = cmd
            .get_subcommands()
            .filter(|c| c.get_name() != "help")
            .map(described)
            .collect();
        json!({
            "name": cmd.get_name(),
            "about": cmd.get_about().map(|a| a.to_string()),
            "usage": cmd.clone().render_usage().to_string().trim_start_matches("Usage: ").to_string(),
            "args": args,
            "commands": commands,
        })
    }

    /// The command line reference of the docs site is built from `docs/generated/cli.json`,
    /// which must describe this command line. `RCHAT_DOCS_WRITE=1` writes it
    /// (`just src docs-refs`).
    #[test]
    fn the_docs_site_has_the_current_command_line() {
        let mut cmd = Cli::command();
        cmd.build();
        let json = format!(
            "{}\n",
            serde_json::to_string_pretty(&described(&cmd)).expect("json")
        );
        let file =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/generated/cli.json");
        let mut manual = Vec::new();
        let man = clap_mangen::Man::new(cmd.clone()).manual("RChat");
        man.render_title(&mut manual).unwrap();
        man.render_name_section(&mut manual).unwrap();
        man.render_synopsis_section(&mut manual).unwrap();
        man.render_options_section(&mut manual).unwrap();
        manual.extend_from_slice(b".SH COMMANDS\n");
        command_help(&cmd, &mut manual);
        let man_file = file.with_file_name("server.1");
        if super::process_env("RCHAT_DOCS_WRITE").is_some() {
            std::fs::write(&man_file, &manual).expect("write manual");
            std::fs::write(&file, &json).expect("write");
        }
        assert!(
            std::fs::read(man_file).unwrap_or_default() == manual,
            "docs/generated/server.1 is out of date: run `just src docs-refs`"
        );
        let committed = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            committed == json,
            "docs/generated/cli.json is out of date: run `just src docs-refs`"
        );
    }

    fn command_help(parent: &clap::Command, manual: &mut Vec<u8>) {
        use std::io::Write;
        for cmd in parent
            .get_subcommands()
            .filter(|cmd| cmd.get_name() != "help" && !cmd.is_hide_set())
        {
            let text = cmd.clone().render_help().to_string();
            let name = cmd.get_bin_name().unwrap_or(cmd.get_name());
            writeln!(manual, ".SS \"{name}\"\n.nf").unwrap();
            for line in text.lines() {
                writeln!(
                    manual,
                    "\\&{}",
                    line.trim_end().replace('\\', "\\e").replace('-', "\\-")
                )
                .unwrap();
            }
            writeln!(manual, ".fi").unwrap();
            command_help(cmd, manual);
        }
    }

    #[test]
    fn bridge_is_a_separate_process_command() {
        assert!(matches!(
            parsed(&["bridge"]).unwrap().command,
            Some(Command::Bridge)
        ));
        assert!(parsed(&["bridge", "--secret", "value"]).is_err());
    }

    #[test]
    fn the_default_health_probe_checks_only_liveness() {
        assert!(matches!(
            parsed(&["health"]).unwrap().command,
            Some(Command::Health { ready: false })
        ));
        assert!(matches!(
            parsed(&["health", "--ready"]).unwrap().command,
            Some(Command::Health { ready: true })
        ));
    }

    #[test]
    fn server_version_identifies_the_build_and_schema() {
        for (args, want_json) in [
            (&["version"][..], false),
            (&["version", "--json"][..], true),
        ] {
            let Some(Command::Version { json }) = parsed(args).expect("version").command else {
                panic!("version")
            };
            assert_eq!(json, want_json);
        }
        let info: Value = serde_json::from_str(&super::version(true)).unwrap();
        assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(info["commit"], env!("RCHAT_BUILD_COMMIT"));
        assert_eq!(info["schema"], rchat_server::db::SCHEMA_VERSION);
        let plain = super::version(false);
        assert!(plain.contains(env!("CARGO_PKG_VERSION")));
        assert!(plain.contains(env!("RCHAT_BUILD_COMMIT")));
        assert!(plain.contains(&info["schema"].to_string()));
    }

    #[test]
    fn shell_scripts_complete_nested_commands() {
        for name in ["bash", "zsh", "fish"] {
            let Some(Command::Completions { shell }) =
                parsed(&["completions", name]).unwrap().command
            else {
                panic!("completions")
            };
            let script = String::from_utf8(super::completions(shell)).unwrap();
            assert!(
                script.contains("server") && script.contains("migrate"),
                "{name}"
            );
        }
        assert!(parsed(&["completions", "missing"]).is_err());
    }

    fn parsed(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("server").chain(args.iter().copied()))
    }

    #[test]
    fn no_command_runs_the_server_with_its_flags() {
        let cli = parsed(&["--port", "4500", "--mode", "api-only"]).expect("flags");
        assert!(cli.command.is_none());
        assert_eq!(cli.overrides.port, Some(4500));
        assert_eq!(cli.overrides.mode.as_deref(), Some("api-only"));
        assert!(parsed(&[]).expect("bare").command.is_none());
    }

    #[test]
    fn doctor_takes_an_optional_json_flag() {
        assert!(matches!(
            parsed(&["doctor"]).unwrap().command,
            Some(Command::Doctor { json: false })
        ));
        assert!(matches!(
            parsed(&["doctor", "--json"]).unwrap().command,
            Some(Command::Doctor { json: true })
        ));
    }

    #[test]
    fn config_prints_all_settings_or_describes_one() {
        assert!(parsed(&["config"]).is_ok());
        assert!(parsed(&["config", "--json"]).is_ok());
        assert!(parsed(&["config", "explain", "DATABASE_URL"]).is_ok());
        assert!(parsed(&["config", "explain"]).is_err());
    }

    #[test]
    fn audit_export_requires_both_dates() {
        assert!(
            parsed(&[
                "audit",
                "export",
                "--since",
                "2026-01-01",
                "--until",
                "2026-01-02",
                "--server",
                "chat"
            ])
            .is_ok()
        );
        assert!(parsed(&["audit", "export", "--since", "2026-01-01"]).is_err());
        assert!(parsed(&["audit", "export", "--since", "bad", "--until", "2026-01-02"]).is_err());
    }

    #[test]
    fn signup_accepts_the_registration_modes() {
        for mode in ["open", "closed", "sso"] {
            let Some(Command::Signup { mode: chosen }) = parsed(&["signup", mode]).unwrap().command
            else {
                panic!("no signup command");
            };
            assert_eq!(chosen.as_str(), mode);
        }
        assert!(parsed(&["signup", "off"]).is_err());
    }

    #[test]
    fn user_commands_take_a_name() {
        let Some(Command::User { action }) =
            parsed(&["user", "create", "Dana"]).expect("create").command
        else {
            panic!("no user command");
        };
        assert_eq!(
            action,
            UserCommand::Create {
                name: "Dana".to_string(),
                display_name: None
            }
        );
        let Some(Command::User { action }) =
            parsed(&["user", "create", "dana", "--display-name", "Dana R."])
                .expect("display name")
                .command
        else {
            panic!("no user command");
        };
        assert_eq!(
            action,
            UserCommand::Create {
                name: "dana".to_string(),
                display_name: Some("Dana R.".to_string())
            }
        );
        let Some(Command::User { action }) = parsed(&["user", "reset-password", "dana"])
            .expect("reset")
            .command
        else {
            panic!("no user command");
        };
        assert_eq!(
            action,
            UserCommand::ResetPassword {
                name: "dana".to_string()
            }
        );
        assert!(parsed(&["user", "create"]).is_err(), "a name is required");
        for action in ["delete", "unlock", "suspend", "unsuspend"] {
            assert!(parsed(&["user", action, "dana"]).is_ok());
            assert!(parsed(&["user", action]).is_err());
        }
        assert!(parsed(&["user", "sessions", "revoke", "dana"]).is_ok());
        assert!(parsed(&["user", "sessions", "dana"]).is_err());
        assert!(parsed(&["user", "list", "--after", "dana"]).is_ok());
        assert!(parsed(&["user"]).is_err());
    }

    #[test]
    fn clearing_a_phrase_or_keeping_sessions_requires_an_explicit_flag() {
        for (args, all, keep_sessions) in [
            (vec!["user", "clear-protections", "dana"], false, false),
            (
                vec!["user", "clear-protections", "dana", "--all"],
                true,
                false,
            ),
            (
                vec!["user", "clear-protections", "dana", "--keep-sessions"],
                false,
                true,
            ),
        ] {
            let Some(Command::User { action }) = parsed(&args).unwrap().command else {
                panic!("no user command");
            };
            assert_eq!(
                action,
                UserCommand::ClearProtections {
                    name: "dana".into(),
                    all,
                    keep_sessions
                }
            );
        }
        assert!(parsed(&["user", "protections", "dana"]).is_ok());
        assert!(parsed(&["user", "clear-protections", "dana", "--only", "totp"]).is_err());
    }

    #[test]
    fn keys_commands_parse() {
        let action = |args: &[&str]| match parsed(args).map(|cli| cli.command) {
            Ok(Some(Command::Keys { action })) => Some(action),
            Ok(Some(
                Command::Bridge
                | Command::Health { .. }
                | Command::Version { .. }
                | Command::Completions { .. }
                | Command::Signup { .. }
                | Command::Audit { .. }
                | Command::Config { .. }
                | Command::Storage { .. }
                | Command::Doctor { .. },
            ))
            | Ok(Some(Command::User { action: _ }))
            | Ok(Some(Command::Db { action: _ }))
            | Ok(None)
            | Err(_) => None,
        };
        assert_eq!(
            action(&["keys", "new"]),
            Some(KeysCommand::New {
                id: "k1".to_string()
            })
        );
        assert_eq!(
            action(&["keys", "new", "--id", "k2"]),
            Some(KeysCommand::New {
                id: "k2".to_string()
            })
        );
        assert_eq!(action(&["keys", "status"]), Some(KeysCommand::Status));
        assert_eq!(
            action(&["keys", "show-pairwise"]),
            Some(KeysCommand::ShowPairwise)
        );
        assert_eq!(
            action(&["keys", "export", "--out", "keys.json"]),
            Some(KeysCommand::Export {
                out: "keys.json".into(),
                passphrase_file: None
            })
        );
        assert_eq!(action(&["keys", "export"]), None, "a file is required");
        assert_eq!(
            action(&["keys", "import", "--in", "keys.json"]),
            Some(KeysCommand::Import {
                input: "keys.json".into(),
                passphrase_file: None,
                out: None
            })
        );
        assert_eq!(
            action(&[
                "keys",
                "import",
                "--in",
                "keys.json",
                "--passphrase-file",
                "phrase",
                "--out",
                "site.keys"
            ]),
            Some(KeysCommand::Import {
                input: "keys.json".into(),
                passphrase_file: Some("phrase".into()),
                out: Some("site.keys".into())
            })
        );
        assert_eq!(action(&["keys", "import"]), None, "a file is required");
        assert_eq!(action(&["keys"]), None);
        assert_eq!(
            action(&["keys", "unseal"]),
            Some(KeysCommand::Unseal {
                server: None,
                dm: None
            })
        );
        assert_eq!(
            action(&["keys", "unseal", "--server", "Club"]),
            Some(KeysCommand::Unseal {
                server: Some("Club".into()),
                dm: None
            })
        );
        assert_eq!(
            action(&["keys", "unseal", "--dm", "7"]),
            Some(KeysCommand::Unseal {
                server: None,
                dm: Some(7)
            })
        );
        assert_eq!(
            action(&["keys", "unseal", "--server", "Club", "--dm", "7"]),
            None,
            "one place at most"
        );
        assert_eq!(action(&["keys", "rewrap"]), Some(KeysCommand::Rewrap));
        assert_eq!(
            action(&["keys", "rotate"]),
            Some(KeysCommand::Rotate { purpose: None })
        );
        assert_eq!(
            action(&["keys", "rotate", "--purpose", "media"]),
            Some(KeysCommand::Rotate {
                purpose: Some("media".into())
            })
        );
    }

    #[test]
    fn storage_commands_require_a_destination_and_a_nonnegative_age() {
        use rchat_server::api::media::cli::{Destination, StorageCommand};
        assert!(matches!(
            parsed(&["storage", "move", "--to", "s3"]).unwrap().command,
            Some(Command::Storage {
                action: StorageCommand::Move {
                    to: Destination::S3
                }
            })
        ));
        assert!(parsed(&["storage", "move"]).is_err());
        assert!(parsed(&["storage", "verify"]).is_ok());
        assert!(parsed(&["storage", "gc", "--dry-run", "--older-than", "60"]).is_ok());
        assert!(parsed(&["storage", "gc", "--older-than", "-1"]).is_err());
    }

    #[test]
    fn db_commands_parse() {
        let action = |args: &[&str]| match parsed(args).map(|cli| cli.command) {
            Ok(Some(Command::Db { action })) => Some(action),
            Ok(Some(
                Command::Bridge
                | Command::Health { .. }
                | Command::Version { .. }
                | Command::Completions { .. }
                | Command::Signup { .. }
                | Command::Audit { .. }
                | Command::Config { .. }
                | Command::Storage { .. }
                | Command::Doctor { .. },
            ))
            | Ok(Some(Command::User { action: _ }))
            | Ok(Some(Command::Keys { action: _ }))
            | Ok(None)
            | Err(_) => None,
        };
        assert_eq!(
            action(&["db", "migrate"]),
            Some(DbCommand::Migrate { check: false })
        );
        assert_eq!(
            action(&["db", "migrate", "--check"]),
            Some(DbCommand::Migrate { check: true })
        );
        assert_eq!(action(&["db", "status"]), Some(DbCommand::Status));
        assert_eq!(
            action(&["db", "move", "--to", "data.db"]),
            Some(DbCommand::Move {
                to: "data.db".into()
            })
        );
        assert!(parsed(&["db", "move"]).is_err());
        assert_eq!(action(&["db", "compact"]), Some(DbCommand::Compact));
        assert_eq!(
            action(&[
                "db",
                "backup",
                "site.backup",
                "--recipient",
                "age1a",
                "--recipient",
                "age1b",
                "--with-keys"
            ]),
            Some(DbCommand::Backup {
                path: "site.backup".into(),
                recipients: vec!["age1a".into(), "age1b".into()],
                with_keys: true
            })
        );
        assert_eq!(
            action(&["db", "verify", "site.backup"]),
            Some(DbCommand::Verify {
                path: "site.backup".into(),
                identity: None
            })
        );
        assert_eq!(
            action(&[
                "db",
                "restore",
                "site.backup",
                "--identity",
                "id.txt",
                "--to",
                "out"
            ]),
            Some(DbCommand::Restore {
                path: "site.backup".into(),
                identity: "id.txt".into(),
                to: "out".into()
            })
        );
        assert_eq!(
            action(&["db", "restore", "site.backup", "--to", "out"]),
            None,
            "an identity is needed"
        );
        assert_eq!(action(&["db"]), None);
    }
}
