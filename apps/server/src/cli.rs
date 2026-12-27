use crate::api::admin_cli::{self, UserCommand};
use crate::config::{AppConfig, CliOverrides};
use crate::crypt::cli::{self as keys_cli, KeysCommand};
use crate::db::cli::{self as db_cli, DbCommand};
use crate::run::{Frontend, RunOptions, start};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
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
    /// List the server plugins compiled into this binary without starting it.
    #[arg(long, conflicts_with_all = ["host", "port", "mode", "roles"])]
    plugins: bool,
    /// Print the compiled plugin list as JSON.
    #[arg(long = "json", requires = "plugins")]
    plugins_json: bool,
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
        action: Option<crate::config::effective::ConfigCommand>,
    },
    /// Read the instance and server audit logs.
    Audit {
        #[command(subcommand)]
        action: admin_cli::audit::AuditCommand,
    },
    /// Set sign-up to open, code required, closed or single sign-on only.
    Signup {
        #[arg(value_enum)]
        mode: crate::api::features::Registration,
    },
    /// Manage registration codes on the host.
    Code {
        #[command(subcommand)]
        action: crate::api::registration::cli::CodeCommand,
    },
    /// Manage accounts in the instance's database. Works while the server runs.
    User {
        #[command(subcommand)]
        action: UserCommand,
    },
    /// Manage site administrators locally, including recovery on a site without administrators.
    Admin {
        #[command(subcommand)]
        action: crate::api::site_admins::AdminCommand,
    },
    /// Manage the instance's encryption keys.
    Keys {
        #[command(subcommand)]
        action: KeysCommand,
    },
    /// Check uploaded files and remove expired uploads.
    Storage {
        #[command(subcommand)]
        action: crate::api::media::cli::StorageCommand,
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
    let schema = crate::db::SCHEMA_VERSION;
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

/// Execute the server command with the program name as the first argument.
/// Both the standalone server and the client's `serve` command use this path.
pub fn run(args: Vec<std::ffi::OsString>) -> anyhow::Result<std::process::ExitCode> {
    run_with(args, None)
}

type Embedded = fn() -> Option<axum::Router>;

/// Use the caller's embedded export in place of the standalone server's default
/// Next proxy. Host management commands never have to open the web app.
pub fn run_with_web(
    args: Vec<std::ffi::OsString>,
    embedded: Embedded,
) -> anyhow::Result<std::process::ExitCode> {
    run_with(args, Some(embedded))
}

fn run_with(
    args: Vec<std::ffi::OsString>,
    embedded: Option<Embedded>,
) -> anyhow::Result<std::process::ExitCode> {
    if let Some(code) = crate::api::apps::office::worker_entry(&args) {
        return Ok(code);
    }
    crate::install_tls_provider();
    let runtime = crate::threads::runtime().build()?;
    crate::threads::block_on(&runtime, "server", move || command_line(args, embedded))?
}

fn proxy_address(raw: &str) -> anyhow::Result<String> {
    let url = url::Url::parse(raw).map_err(|_| anyhow::anyhow!("Invalid --proxy address."))?;
    if url.password().is_some() {
        anyhow::bail!("This address has a password. Use a local Next server without credentials.");
    }
    // The existing frontend proxy uses an HTTP connector.
    if url.scheme() != "http"
        || !url.has_host()
        || !url.username().is_empty()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        anyhow::bail!("Use an HTTP address for --proxy without credentials, query or fragment.");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn frontend(config: &AppConfig, embedded: Option<Embedded>) -> anyhow::Result<RunOptions> {
    let Some(load) = embedded.filter(|_| config.roles.web) else {
        return Ok(RunOptions::default());
    };
    let frontend = match &config.server_proxy_url {
        Some(address) => Frontend::Proxy(proxy_address(address)?.into()),
        None => Frontend::Service(load().ok_or_else(|| {
            anyhow::anyhow!(
                "This build has no embedded web app. Use --proxy <url> or --mode api-only."
            )
        })?),
    };
    Ok(RunOptions {
        frontend: Some(frontend),
    })
}

/// Does what the command line asks for: a command, or the server until it is told to stop.
async fn command_line(
    args: Vec<std::ffi::OsString>,
    embedded: Option<Embedded>,
) -> anyhow::Result<std::process::ExitCode> {
    let (cli, proxy) = if embedded.is_some() {
        let mut matches = Cli::command()
            .bin_name("rchat-cli serve")
            .arg(clap::Arg::new("proxy")
                .long("proxy")
                .visible_alias("server-proxy-url")
                .value_name("URL")
                .help("Forward web pages to an HTTP Next server instead of using the embedded app"))
            .get_matches_from(args);
        let proxy = matches.remove_one::<String>("proxy");
        let cli = Cli::from_arg_matches_mut(&mut matches)?;
        if cli.command.is_some() && proxy.is_some() {
            anyhow::bail!("--proxy only applies when starting the server.");
        }
        (cli, proxy)
    } else {
        (Cli::parse_from(args), None)
    };
    if cli.plugins {
        if cli.command.is_some() || proxy.is_some() {
            anyhow::bail!("Use --plugins by itself or with --json.");
        }
        println!("{}", crate::server_plugins::plugin_list(cli.plugins_json));
        return Ok(std::process::ExitCode::SUCCESS);
    }
    let Cli {
        overrides, command, ..
    } = cli;
    let config = || load_config(&overrides);
    match command {
        Some(Command::Bridge) => {
            use rchat_p2p_native::bridge;
            bridge::run(bridge::Config::read(process_env)?, shutdown_signal()).await?;
        }
        Some(Command::Health { ready }) => {
            crate::server::probe::health(&config()?, ready).await?;
            println!("{}", if ready { "Ready" } else { "Healthy" });
        }
        Some(Command::Version { json }) => println!("{}", version(json)),
        Some(Command::Completions { shell }) => {
            std::io::stdout().lock().write_all(&completions(shell))?;
        }
        Some(Command::Doctor { json }) => {
            let (text, code) = crate::config::doctor::report(&overrides, json).await?;
            println!("{text}");
            return Ok(std::process::ExitCode::from(code));
        }
        Some(Command::Config { json, action }) => {
            use crate::config::effective::{self, ConfigCommand};
            let text = match action {
                Some(ConfigCommand::Explain { name }) => effective::explain(&name)?,
                Some(action) => effective::command(&config()?, action).await?,
                None => effective::show(&overrides, json).await?,
            };
            println!("{text}");
        }
        Some(Command::Audit { action }) => {
            let out = std::io::BufWriter::new(std::io::stdout().lock());
            admin_cli::audit::run(&config()?, action, out).await?;
        }
        Some(Command::Code { action }) => println!(
            "{}",
            crate::api::registration::cli::run(&config()?, action).await?
        ),
        Some(Command::Signup { mode }) => {
            println!("{}", admin_cli::signup(&config()?, mode).await?)
        }
        Some(Command::User { action }) => println!("{}", admin_cli::run(&config()?, action).await?),
        Some(Command::Admin { action }) => println!(
            "{}",
            crate::api::site_admins::run(&config()?, action).await?
        ),
        Some(Command::Keys { action }) => println!("{}", keys_cli::run(&config()?, action).await?),
        Some(Command::Storage { action }) => {
            let out = std::io::BufWriter::new(std::io::stdout().lock());
            let code = crate::api::media::cli::run(&config()?, action, out).await?;
            return Ok(std::process::ExitCode::from(code));
        }
        Some(Command::Db { action }) => {
            let (text, code) = db_cli::execute(&config()?, action).await?;
            println!("{text}");
            return Ok(std::process::ExitCode::from(code));
        }
        None => {
            let mut config = config()?;
            if let Some(address) = proxy {
                config.server_proxy_url = Some(proxy_address(&address)?);
            }
            let options = frontend(&config, embedded)?;
            serve(config, options).await?;
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn load_config(overrides: &CliOverrides) -> anyhow::Result<AppConfig> {
    crate::env_file::Sources::load()?;

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .event_format(crate::log::security::Format)
        .with_env_filter(
            process_env(rchat_settings::items::RUST_LOG.env())
                .and_then(|filter| tracing_subscriber::EnvFilter::try_new(filter).ok())
                .unwrap_or_else(|| "info".into())
                .add_directive("rchat::security=info".parse()?),
        )
        .init();

    AppConfig::load(overrides)
}

async fn serve(config: AppConfig, options: RunOptions) -> anyhow::Result<()> {
    let running = start(config, options).await?;
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut hangup = signal(SignalKind::hangup())?;
        tokio::select! {
            _ = shutdown_signal() => {},
            _ = async {
                while hangup.recv().await.is_some() {
                    running.reload_config().await;
                }
            } => {},
        }
    }
    #[cfg(not(unix))]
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
    use crate::api::admin_cli::UserCommand;
    use clap::{CommandFactory, Parser};
    use serde_json::{Value, json};

    use crate::crypt::cli::KeysCommand;
    use crate::db::cli::DbCommand;

    use super::{Cli, Command};

    #[test]
    fn only_the_clients_web_role_without_an_explicit_proxy_loads_the_export() {
        use super::{AppConfig, Frontend, frontend, proxy_address};
        let skip: super::Embedded = || panic!("unexpected export load");
        let mut config = AppConfig::defaults();
        assert!(frontend(&config, None).unwrap().frontend.is_none());
        assert!(matches!(
            frontend(&config, Some(|| Some(axum::Router::new())))
                .unwrap()
                .frontend,
            Some(Frontend::Service(_))
        ));
        assert!(frontend(&config, Some(|| None)).is_err());
        config.server_proxy_url = Some("http://localhost:3100/".into());
        assert!(matches!(
            frontend(&config, Some(skip)).unwrap().frontend,
            Some(Frontend::Proxy(url)) if &*url == "http://localhost:3100"
        ));
        config.roles.web = false;
        assert!(frontend(&config, Some(skip)).unwrap().frontend.is_none());
        let error = proxy_address("http://user:private@localhost/").unwrap_err();
        assert!(!error.to_string().contains("private"));
    }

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
    fn plugin_inventory_is_independent_of_server_configuration() {
        let text = parsed(&["--plugins"]).unwrap();
        assert!(text.plugins && !text.plugins_json && text.command.is_none());
        let json = parsed(&["--plugins", "--json"]).unwrap();
        assert!(json.plugins && json.plugins_json && json.command.is_none());
        assert!(parsed(&["--json"]).is_err());
        assert!(parsed(&["--plugins", "--port", "9001"]).is_err());
        assert!(!parsed(&["version", "--json"]).unwrap().plugins_json);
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
        assert_eq!(info["schema"], crate::db::SCHEMA_VERSION);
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
        assert!(parsed(&["config", "check", "--file", "access.toml"]).is_ok());
        assert!(parsed(&["config", "apply"]).is_ok());
        assert!(parsed(&["config", "apply", "--file"]).is_err());
        assert!(parsed(&["config", "export", "--users"]).is_ok());
        assert!(parsed(&["config", "export", "--file", "access.toml"]).is_err());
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
        for mode in ["open", "codes", "closed", "sso"] {
            let Some(Command::Signup { mode: chosen }) = parsed(&["signup", mode]).unwrap().command
            else {
                panic!("no signup command");
            };
            assert_eq!(chosen.as_str(), mode);
        }
        assert!(parsed(&["signup", "off"]).is_err());
    }

    #[test]
    fn admin_commands_require_an_explicit_action() {
        use crate::api::site_admins::AdminCommand;
        assert!(parsed(&["admin"]).is_err());
        assert!(matches!(
            parsed(&["admin", "list"]).unwrap().command,
            Some(Command::Admin {
                action: AdminCommand::List
            })
        ));
        assert!(matches!(
            parsed(&["admin", "grant", "Dana"]).unwrap().command,
            Some(Command::Admin { action: AdminCommand::Grant { name } }) if name == "Dana"
        ));
        assert!(parsed(&["admin", "grant", "Dana", "--confirm-last"]).is_err());
        assert!(matches!(
            parsed(&["admin", "revoke", "Dana", "--confirm-last"]).unwrap().command,
            Some(Command::Admin { action: AdminCommand::Revoke { name, confirm_last: true } }) if name == "Dana"
        ));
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
                profile: None,
                name: "Dana".to_string(),
                display_name: None
            }
        );
        let Some(Command::User { action }) = parsed(&[
            "user",
            "create",
            "dana",
            "--display-name",
            "Dana R.",
            "--profile",
            "class",
        ])
        .expect("display name")
        .command
        else {
            panic!("no user command");
        };
        assert_eq!(
            action,
            UserCommand::Create {
                profile: Some("class".to_string()),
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
                | Command::Admin { .. }
                | Command::Code { .. }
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
        use crate::api::media::cli::{Destination, StorageCommand};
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
                | Command::Admin { .. }
                | Command::Code { .. }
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
