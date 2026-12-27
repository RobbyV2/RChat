#![forbid(unsafe_code)]
//! RChat client commands, generated API access and local encryption approvals.
#[path = "rchat-cli/actions.rs"]
mod actions;
#[path = "rchat-cli/config.rs"]
mod config;
#[path = "rchat-cli/daemon.rs"]
mod daemon;
#[path = "rchat-cli/device.rs"]
mod device;
#[path = "rchat-cli/docs.rs"]
mod docs;
#[path = "rchat-cli/download.rs"]
mod download;
#[path = "rchat-cli/events.rs"]
mod events;
#[path = "rchat-cli/history.rs"]
mod history;
#[path = "rchat-cli/messages.rs"]
mod messages;
#[path = "rchat-cli/offline.rs"]
mod offline;
#[path = "rchat-cli/p2p.rs"]
mod p2p;
#[path = "rchat-cli/plugin.rs"]
mod plugin;
#[path = "rchat-cli/qr.rs"]
mod qr;
#[path = "rchat-cli/recovery.rs"]
mod recovery;
#[path = "rchat-cli/requests.rs"]
mod requests;
#[path = "rchat-cli/sso_loopback.rs"]
mod sso_loopback;
#[path = "rchat-cli/tui.rs"]
mod tui;
#[path = "rchat-cli/views.rs"]
mod views;
#[path = "rchat-cli/voice.rs"]
mod voice;
#[path = "rchat-cli/watch.rs"]
mod watch;
#[path = "rchat-cli/web.rs"]
mod web;
use clap::{CommandFactory, Parser, Subcommand};
use console::Term;
use rchat_cli_core::{
    Exit,
    account::{LocalAccount, LocalBook},
    clean::{Mode, text},
    exit_for,
    instance::{Instance, Origin},
};
use rchat_client::{Client, Error, SecondFactor, Secret, api, encryption::Device};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

#[derive(Parser)]
#[command(
    name = "rchat-cli",
    version,
    about = "Use RChat from a terminal",
    after_help = "Start with rchat-cli --instance chat.example account login alice.\nList API calls with rchat-cli api. For scripts use a scoped personal token in RCHAT_TOKEN_FILE.\nHelp topics: accounts, places, backups, output, secrets, plugins, daemon, exit-codes."
)]
struct Options {
    /// Host or origin of the RChat account.
    #[arg(
        long,
        env = "RCHAT_CLI_INSTANCE",
        global = true,
        hide_env_values = true
    )]
    instance: Option<String>,
    /// Account id, including the instance host.
    #[arg(long, env = "RCHAT_ACCOUNT", global = true, hide_env_values = true)]
    account: Option<String>,
    /// Read public API data without a saved account.
    #[arg(long, global = true)]
    guest: bool,
    /// Private RChat client data folder.
    #[arg(long, env = "RCHAT_DATA_DIR", global = true, hide_env_values = true)]
    data_dir: Option<PathBuf>,
    /// Format public API and view results. Private output always keeps its original format.
    #[arg(long, short = 'o', value_enum, global = true)]
    output: Option<rchat_cli_core::output::Format>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server or manage its data locally. Pass server flags after serve.
    #[cfg(feature = "serve")]
    #[command(disable_help_flag = true)]
    Serve {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Generate shell completion from the built-in commands.
    #[command(alias = "completions")]
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Print the manual page, or write a set of pages to a directory.
    Man {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Print live events as one JSON record per line.
    Events(events::Filter),
    /// Follow a realtime topic, starting with its current snapshot.
    Watch(watch::Args),
    /// List or clear local API operation names and outcomes.
    History(history::Args),
    /// Show a QR code, write a PNG or read a local QR image.
    Qr(qr::Args),
    #[command(flatten)]
    View(views::View),
    #[command(flatten)]
    Group(actions::Group),
    /// List servers joined by this account.
    Servers(Page),
    /// List direct messages.
    Dms(Page),
    /// List friends.
    Friends(Page),
    /// List members of a server.
    Members {
        server: String,
        #[command(flatten)]
        page: Page,
    },
    #[command(flatten)]
    Messages(messages::Action),
    /// Serve the embedded web client without connecting a local CLI account.
    Web(web::Args),
    /// Read and update this client’s local preferences.
    #[command(subcommand)]
    Config(config::Action),
    /// Manage background account notifications.
    Daemon(daemon::Args),
    /// Check and authorize encryption devices.
    Device(device::Args),
    /// Save attachments or keep a conversation for offline reading.
    Download(download::Args),
    /// List this account's saved offline conversations.
    Downloads,
    #[command(flatten)]
    Backup(offline::backup::Command),
    /// Read, refresh and release saved hosted and peer conversations.
    Offline(offline::Args),
    /// Manage local P2P identities and chat directly with peers.
    #[command(name = "p2p")]
    P2P(p2p::Args),
    /// Manage packages and run enabled plugins in isolation.
    #[command(alias = "plugins")]
    Plugin(plugin::Args),
    /// Join voice channels or calls from the terminal or a browser.
    Voice(voice::Args),
    /// Open full-screen chat.
    Tui(tui::Args),
    /// List API calls, or run an operation such as api channel-messages 42 --limit 10.
    Api(requests::ApiArgs),
    /// List or run site administrator API calls.
    Admin(requests::ApiArgs),
    /// Show the active account and instance.
    Whoami,
    /// Show the client version.
    Version {
        /// Include build features, platform, API digest and WebAssembly availability.
        #[arg(long)]
        verbose: bool,
    },
    /// Set up or sign out of this device.
    #[command(subcommand)]
    Account(Account),
    /// Manage connected applications.
    #[command(subcommand)]
    Apps(Apps),
}

#[derive(clap::Args)]
struct Page {
    /// Collect every page in a single JSON array.
    #[arg(long)]
    all: bool,
    /// Page size.
    #[arg(long)]
    limit: Option<u32>,
}

impl Page {
    fn command(self, id: &str, server: Option<String>) -> Command {
        let mut args = vec![id.to_owned()];
        if let Some(server) = server {
            args.push(server);
        }
        if let Some(limit) = self.limit {
            args.extend(["--limit".into(), limit.to_string()]);
        }
        if self.all {
            args.push("--all".into());
        }
        Command::Api(requests::ApiArgs::view(args))
    }
}

#[derive(Subcommand)]
enum Account {
    /// Add a site and sign in with a password on this device.
    Add {
        url: String,
        username: Option<String>,
        #[arg(long)]
        no_device: bool,
    },
    /// Sign out and remove this session from the account list.
    Remove { id: String },
    /// Sign in and set up the local encryption device.
    Login {
        username: String,
        /// Sign in without enrolling this device for end-to-end encryption.
        #[arg(long)]
        no_device: bool,
        /// Prompt for seven ordered account words instead of a password.
        #[arg(long)]
        words: bool,
        /// Sign in with an instance provider using the browser and a local callback.
        #[arg(long, conflicts_with = "words", value_name = "PROVIDER")]
        sso: Option<String>,
        /// Local callback port for SSH forwarding. Defaults to a free port.
        #[arg(long, requires = "sso", value_parser = clap::value_parser!(u16).range(1024..))]
        sso_port: Option<u16>,
        /// Print the sign-in URL without launching a browser.
        #[arg(long, requires = "sso")]
        no_browser: bool,
    },
    /// Reset your password using a twelve-word backup phrase.
    Recover {
        username: String,
        /// Skip enrollment for end-to-end encryption.
        #[arg(long)]
        no_device: bool,
    },
    /// Create a password account and sign in.
    Register {
        username: String,
        /// Prompt privately for a registration code.
        #[arg(long)]
        with_code: bool,
        /// Skip enrollment for end-to-end encryption.
        #[arg(long)]
        no_device: bool,
    },
    /// List local account ids. An asterisk marks the current account.
    List,
    /// Select an account by its complete id.
    Use { id: String },
    /// Show the active account and instance.
    Whoami,
    /// Sign out of the saved session.
    Logout,
}

#[derive(Subcommand)]
enum Apps {
    /// Review or change encrypted access by client ID or exact application name.
    EncryptedAccess { app: String },
}

type Result<T> = std::result::Result<T, Exit>;

fn fail(error: Error) -> Exit {
    match error {
        Error::Credential | Error::Encrypted => {
            eprintln!(
                "Use an approved device. Run rchat-cli account login <username> to set up this device."
            );
            Exit::NeedsApp
        }
        Error::Content => {
            eprintln!(
                "The application is ambiguous, expired or changed. Check Connected applications and review the client ID again."
            );
            Exit::Conflict
        }
        Error::Api(e) if e.api.status == 404 => {
            eprintln!(
                "No current request or device was found. Check Connected applications. Requests expire after 24 hours."
            );
            Exit::Missing
        }
        Error::Api(e) if e.api.status == 409 => {
            eprintln!("The selection changed. Review the application again.");
            Exit::Conflict
        }
        error => {
            eprintln!("{error}");
            match error {
                Error::Api(e) => exit_for(e.api.status, None),
                Error::Transport => Exit::Unreachable,
                Error::Origin => Exit::Usage,
                _ => Exit::Error,
            }
        }
    }
}

fn input(prompt: &str) -> Result<String> {
    eprint!("{prompt} ");
    io::stderr().flush().map_err(|_| Exit::Error)?;
    let mut value = String::new();
    io::stdin()
        .read_line(&mut value)
        .map_err(|_| Exit::Cancelled)?;
    Ok(value.trim().to_owned())
}

fn secret(prompt: &str) -> Result<Secret<String>> {
    let term = Term::stderr();
    term.write_str(prompt).map_err(|_| Exit::Error)?;
    let value = term.read_secure_line().map_err(|_| Exit::Cancelled)?;
    if value.is_empty() {
        return Err(Exit::Cancelled);
    }
    Ok(Secret::new(value))
}

fn name(s: &str) -> String {
    text(s, Mode::Name)
}

enum SignIn {
    Login {
        words: bool,
    },
    Sso {
        provider: String,
        port: Option<u16>,
        browser: bool,
    },
    Recover,
    Register {
        with_code: bool,
    },
}

async fn login(
    mode: SignIn,
    base: Client,
    username: String,
    no_device: bool,
    mut book: LocalBook,
    local: LocalAccount,
    instance_id: &str,
) -> Result<()> {
    eprintln!("Signing in as {} on {}", name(&username), base.origin());
    if let Some(saved) = base.restore_session().await.map_err(fail)? {
        match saved.account().await {
            Ok(_) if matches!(mode, SignIn::Register { .. }) => {
                eprintln!("Already signed in here. Choose account login or a different account.");
                return Err(Exit::Conflict);
            }
            Ok(user)
                if user.username == username.to_lowercase() && matches!(mode, SignIn::Recover) => {}
            Ok(user) if user.username == username.to_lowercase() => {
                book.remember(&local, instance_id)?;
                drop(book);
                return if no_device {
                    Ok(())
                } else {
                    enroll(saved, None).await
                };
            }
            Ok(_) => {
                eprintln!(
                    "This folder already holds another account on this site. Choose another --data-dir."
                );
                return Err(Exit::Conflict);
            }
            Err(Error::Api(e)) if e.api.status == 401 => {}
            Err(e) => return Err(fail(e)),
        }
    }
    let second = |methods: Vec<String>| async move {
        let prompt = if methods.iter().any(|m| m == "recovery_code") {
            "Authenticator code or recovery code  "
        } else {
            "Authenticator code  "
        };
        let proof = secret(prompt).ok()?;
        Some(if proof.expose().bytes().all(|b| b.is_ascii_digit()) {
            SecondFactor::Code(proof)
        } else {
            SecondFactor::RecoveryCode(proof)
        })
    };
    let signed = match mode {
        SignIn::Login { words: false } => {
            base.sign_in(&username, secret("Password  ")?, second).await
        }
        SignIn::Login { words: true } => {
            let line = secret("Seven account words  ")?;
            let words = Secret::new(
                line.expose()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            );
            if words.expose().len() != 7 {
                eprintln!("Enter exactly seven words in order.");
                return Err(Exit::Usage);
            }
            base.sign_in_words(&username, words, second).await
        }
        SignIn::Sso {
            provider,
            port,
            browser,
        } => {
            let (code, verifier) = sso_loopback::authorize(&base, &provider, port, browser).await?;
            base.sign_in_oidc(&username, code, verifier, second).await
        }
        SignIn::Recover => {
            let (nonce, signature, password) = recovery::prepare(&base, &username).await?;
            base.recover(&username, nonce, signature, password, second)
                .await
        }
        SignIn::Register { with_code } => {
            let code = with_code
                .then(|| secret("Registration code  "))
                .transpose()?;
            let password = secret("New account password  ")?;
            if password.expose() != secret("Repeat account password  ")?.expose() {
                eprintln!("The passwords do not match.");
                return Err(Exit::Usage);
            }
            base.register(&username, password, code).await
        }
    }
    .map_err(requests::failure)?;
    if signed.user.username != username.to_lowercase() {
        let _ = signed.client.sign_out().await;
        eprintln!("The account name did not match. Enter the exact username.");
        return Err(Exit::Refused);
    }
    if signed.client.save_session().await.is_err() || book.remember(&local, instance_id).is_err() {
        let _ = signed.client.sign_out().await;
        eprintln!("Could not save this account in the private data folder.");
        return Err(Exit::Error);
    }
    drop(book);
    if no_device {
        eprintln!("Signed in.");
        return Ok(());
    }
    let fresh = api::ReAuthBody {
        fresh_session: Some(Some(true)),
        code: None,
        idp: None,
        password: None,
        phrase: None,
        recovery_code: None,
        words: None,
    };
    enroll(signed.client, Some(fresh)).await
}

async fn enroll(client: Client, proof: Option<api::ReAuthBody>) -> Result<()> {
    if !client
        .api()
        .get_settings()
        .send()
        .await
        .map_err(requests::failure)?
        .value
        .settings
        .e2ee
    {
        eprintln!("Signed in. End-to-end encryption is off on this site.");
        return Ok(());
    }
    let mut device = client.encryption("rchat-cli", proof).await.map_err(fail)?;
    if let Some(approval) = device.approval() {
        eprintln!(
            "Paste the private approval request into RChat on another approved device of yours. Do not share it with an application."
        );
        if input("Type show to display it here, or press Enter to cancel.")? != "show" {
            return Err(Exit::Cancelled);
        }
        use rchat_cli_core::output::{Output, Reveal, Secret as Private, Sink};
        let screen = Sink::new(true, None)?;
        if screen.reveal() != Reveal::AlternateScreen {
            eprintln!("Use an interactive screen to reveal a device request.");
            return Err(Exit::Refused);
        }
        screen.write(Output::AlternateScreen(Private::new(name(
            approval.qr.expose(),
        ))))?;
        eprintln!("Waiting for approval…");
        tokio::time::timeout(Duration::from_secs(300), async {
            while !device.ready().await.map_err(fail)? {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            eprintln!("Approval timed out. Run account login again to resume.");
            Exit::Cancelled
        })??;
    }
    device.close().await;
    eprintln!("This device is ready.");
    Ok(())
}

fn select(line: &str, count: usize, editing: bool) -> Result<Vec<usize>> {
    if line.is_empty() {
        return Err(Exit::Cancelled);
    }
    if editing && line == "none" {
        return Ok(vec![]);
    }
    let mut selected = vec![];
    for word in line.split(',') {
        let i = word
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < count)
            .ok_or(Exit::Usage)?;
        selected.push(i);
    }
    selected.sort_unstable();
    if selected.windows(2).any(|w| w[0] == w[1]) {
        return Err(Exit::Usage);
    }
    Ok(selected)
}

async fn authorize(device: &Device, app: &str) -> Result<()> {
    let review = device.review_application(app).await.map_err(fail)?;
    let editing = review.review_until().is_none();
    let app = name(review.name());
    eprintln!("{} ({})", app, name(review.id()));
    eprintln!(
        "{} can {} in the chats you choose. Everyone in those chats will see it.",
        app,
        if review.can_send() {
            "read and send encrypted messages"
        } else {
            "read encrypted messages"
        }
    );
    eprintln!(
        "Older clients may show an unapproved device. Removing access cannot erase messages already copied."
    );
    if editing {
        eprintln!("Choose the complete replacement list. Any omitted chats will be removed.");
        let visible = review.chats().iter().filter(|c| c.current).count();
        if visible < review.current_count() {
            eprintln!(
                "{} current chats are unavailable on this device. Saving will also remove them.",
                review.current_count() - visible
            );
        }
    } else {
        let (used, max) = review.device_count();
        if used >= max {
            eprintln!("You have {used} of {max} encryption devices. Remove one first.");
            return Err(Exit::Limit);
        }
        eprintln!("This adds an encryption device ({} of {max}).", used + 1);
        if review.chats().is_empty() {
            eprintln!("This device has no live encrypted chats to approve.");
            return Err(Exit::Missing);
        }
    }
    for (i, c) in review.chats().iter().enumerate() {
        eprintln!(
            "  {}. DM with {} (DM {}){}",
            i + 1,
            name(&c.peer),
            c.dm,
            if c.current { " [current]" } else { "" }
        );
    }
    let prompt = if editing {
        "Enter chat numbers separated by commas, none to remove access, or Enter to cancel."
    } else {
        "Enter chat numbers separated by commas, or Enter to cancel."
    };
    let selected = select(&input(prompt)?, review.chats().len(), editing).inspect_err(|exit| {
        if *exit == Exit::Usage {
            eprintln!("Choose each listed chat number at most once.");
        }
    })?;
    let (word, outcome) = if selected.is_empty() {
        eprintln!("Remove all encrypted access for {app}?");
        ("remove", "Encrypted access removed.")
    } else {
        eprintln!("Share only these encrypted chats with {app}?");
        for &i in &selected {
            let c = &review.chats()[i];
            eprintln!("  {} (DM {})", name(&c.peer), c.dm);
        }
        if editing {
            ("save", "Encrypted access updated.")
        } else {
            ("allow", "Encrypted access approved.")
        }
    };
    if input(&format!(
        "Type {word} to confirm, or press Enter to cancel."
    ))? != word
    {
        return Err(Exit::Cancelled);
    }
    device
        .save_application(review, &selected)
        .await
        .map_err(fail)?;
    eprintln!("{outcome}");
    Ok(())
}

fn interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

// Register once before taking over a terminal or starting a live stream. A
// normal shell shutdown must also release the terminal and close the device.
#[cfg(unix)]
fn stop_signal() -> Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let listen = |kind| signal(kind).map_err(|_| Exit::Error);
    let mut term = listen(SignalKind::terminate())?;
    let mut hup = listen(SignalKind::hangup())?;
    let mut interrupt = listen(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => (),
            _ = hup.recv() => (),
            _ = interrupt.recv() => (),
        }
    })
}

#[cfg(not(unix))]
fn stop_signal() -> Result<impl Future<Output = ()>> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}

fn directory(dir: Option<PathBuf>) -> Result<PathBuf> {
    dir.or_else(|| env::home_dir().map(|h| h.join(".rchat-cli")))
        .ok_or(Exit::Usage)
}

async fn discover(client: &Client, expected: Option<&str>) -> Result<String> {
    // Never send an account credential until the instance matches its saved origin and id.
    let origin = Origin::parse(client.origin()).ok_or(Exit::Usage)?;
    let doc = client
        .api()
        .instance()
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    let bytes = serde_json::to_vec(&doc).map_err(|_| Exit::Error)?;
    let site = Instance::discover(&origin, expected, &bytes).map_err(|_| {
        eprintln!("Instance identity or endpoints do not match. Check the selected host.");
        Exit::Refused
    })?;
    Ok(site.id().to_owned())
}

fn keychain(book: &LocalBook) -> Result<bool> {
    match env::var_os("RCHAT_CLI_KEYSTORE").as_deref() {
        None => Ok(book.preferences()?.get("secrets")? == "keychain"),
        Some(s) if s == "passphrase" => Ok(false),
        _ => Err(Exit::Usage),
    }
}

fn unlock(
    book: &LocalBook,
    local: &LocalAccount,
) -> Result<std::sync::Arc<dyn rchat_client::StorageVault>> {
    let use_keychain = keychain(book)?;
    book.unlock(local, use_keychain, |new| {
        if new {
            eprintln!("This folder will use a local passphrase. Choose at least 12 characters. Keep it separate from your account password.");
        }
        let pass = secret("Local passphrase  ")?;
        if new && (pass.expose().trim().chars().count() < 12 || pass.expose() != secret("Repeat local passphrase  ")?.expose()) {
            eprintln!("Use at least 12 characters and enter the same passphrase twice.");
            return Err(Exit::Usage);
        }
        Ok(rchat_cli_core::output::Secret::new(pass.expose().clone()))
    }).inspect_err(|exit| {
        if *exit == Exit::Refused {
            eprintln!("Could not unlock this data folder. Check its system keychain or local passphrase.");
        }
    })
}

async fn local_client(book: &LocalBook, local: &LocalAccount) -> Result<(Client, String)> {
    let base = Client::builder(&local.origin)
        .data_dir(&local.data_dir)
        .storage_vault(unlock(book, local)?)
        .build()
        .map_err(requests::failure)?;
    let id = discover(&base, local.instance_id.as_deref()).await?;
    Ok((base, id))
}

async fn restored(book: &LocalBook, local: &LocalAccount) -> Result<Client> {
    let (base, _) = local_client(book, local).await?;
    restore_checked(base, local).await
}

async fn restore_checked(base: Client, local: &LocalAccount) -> Result<Client> {
    let client = base
        .restore_session()
        .await
        .map_err(requests::failure)?
        .ok_or_else(|| {
            eprintln!("Sign in first with rchat-cli account login <username>.");
            Exit::SignIn
        })?;
    let user = client.account().await.map_err(requests::failure)?;
    if local
        .username
        .as_ref()
        .is_some_and(|expected| expected != &user.username)
    {
        eprintln!("The session does not belong to the selected account.");
        return Err(Exit::Refused);
    }
    Ok(client)
}

async fn run(options: Options) -> Result<()> {
    let Options {
        instance,
        account,
        data_dir,
        output,
        command,
        guest,
    } = options;
    let command = match command {
        Command::View(view) => view.command(),
        Command::Group(group) => match group.command()? {
            Some(command) => command,
            None => return Ok(()),
        },
        Command::Servers(page) => page.command("list-my-servers", None),
        Command::Dms(page) => page.command("list-dms", None),
        Command::Friends(page) => page.command("list-friends", None),
        Command::Members { server, page } => page.command("list-members", Some(server)),
        Command::Backup(command) => Command::Offline(command.into()),
        other => other,
    };
    match command {
        Command::Messages(action) => {
            return action.run(instance, account, data_dir, guest, output).await;
        }
        Command::Qr(args) => return qr::run(args),
        Command::Config(action) => return action.run(data_dir, instance, account, guest).await,
        Command::Web(args) => return web::run(args).await,
        Command::Daemon(args) => {
            return daemon::run(args, instance, account, data_dir, guest).await;
        }
        Command::Device(args) => {
            return device::run(args, instance, account, data_dir, guest).await;
        }
        Command::Download(args) => {
            return download::run(args, instance, account, data_dir, guest).await;
        }
        Command::Downloads => {
            return offline::run(offline::Args::list(), instance, account, data_dir, guest).await;
        }
        Command::Offline(args) => {
            return offline::run(args, instance, account, data_dir, guest).await;
        }
        Command::P2P(args) => return p2p::run(args, instance, account, data_dir, guest).await,
        Command::Plugin(args) => {
            return plugin::run(args, instance, account, data_dir, guest).await;
        }
        Command::Voice(args) => return voice::run(args, instance, account, data_dir, guest).await,
        Command::Tui(args) => return tui::run(args, instance, account, data_dir, guest).await,
        Command::Watch(args) => return watch::run(args, instance, account, data_dir, guest).await,
        Command::Events(filter) => return filter.run(instance, account, data_dir, guest).await,
        Command::Completion { shell } => return docs::completion(shell),
        Command::Man { out } => return docs::man(out.as_deref()),
        Command::Version { verbose } => return docs::version(verbose),
        Command::Api(args) => {
            return requests::execute(false, args, instance, account, data_dir, guest, output)
                .await;
        }
        Command::Admin(args) => {
            return requests::execute(true, args, instance, account, data_dir, guest, output).await;
        }
        Command::Whoami | Command::Account(Account::Whoami) => {
            return requests::whoami(instance, account, data_dir, guest, output).await;
        }
        _ => {}
    }
    if guest || env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some() {
        eprintln!("Use an interactive local account for device management.");
        return Err(Exit::Refused);
    }
    if let Command::History(args) = command {
        return history::run(args, instance, account, data_dir);
    }
    let dir = directory(data_dir)?;
    let mut book = LocalBook::open(&dir)?;
    match command {
        Command::Account(Account::List) => {
            for (id, current) in book.list() {
                println!("{} {}", if current { "*" } else { " " }, name(&id));
            }
            return Ok(());
        }
        Command::Account(Account::Use { id }) => {
            if account.is_some() || instance.is_some() {
                return Err(Exit::Usage);
            }
            book.select(&id).inspect_err(|exit| {
                if *exit == Exit::Missing {
                    eprintln!("No such saved account. Run rchat-cli account list and use the full account id.");
                }
            })?;
            eprintln!("Selected {}.", name(&id));
            return Ok(());
        }
        _ => {}
    }
    if !interactive() {
        eprintln!("A full session and encryption approvals require an interactive terminal.");
        return Err(Exit::SignIn);
    }
    let mut account = account;
    let command = match command {
        Command::Account(Account::Add {
            url,
            username,
            no_device,
        }) => {
            if instance.is_some() || account.is_some() {
                return Err(Exit::Usage);
            }
            let username = match username {
                Some(name) => name,
                None => input("Username")?,
            };
            let local = book.login(&url, &username)?;
            let (base, id) = local_client(&book, &local).await?;
            return login(
                SignIn::Login { words: false },
                base,
                username,
                no_device,
                book,
                local,
                &id,
            )
            .await;
        }
        Command::Account(Account::Remove { id }) => {
            if account.is_some() {
                return Err(Exit::Usage);
            }
            account = Some(id);
            Command::Account(Account::Logout)
        }
        Command::Account(
            action @ (Account::Login { .. } | Account::Register { .. } | Account::Recover { .. }),
        ) => {
            let (mode, username, no_device) = match action {
                Account::Login {
                    username,
                    words,
                    sso,
                    sso_port,
                    no_browser,
                    no_device,
                } => {
                    let mode = match sso {
                        Some(provider) => SignIn::Sso {
                            provider,
                            port: match sso_port {
                                Some(port) => Some(port),
                                None => book.preferences()?.port("sso.port")?,
                            },
                            browser: !no_browser,
                        },
                        None => SignIn::Login { words },
                    };
                    (mode, username, no_device)
                }
                Account::Recover {
                    username,
                    no_device,
                } => (SignIn::Recover, username, no_device),
                Account::Register {
                    username,
                    with_code,
                    no_device,
                } => (SignIn::Register { with_code }, username, no_device),
                _ => unreachable!(),
            };
            if account.is_some() {
                return Err(Exit::Usage);
            }
            let site = match instance {
                Some(site) => site,
                None => input("RChat instance host")?,
            };
            let local = book.login(&site, &username)?;
            let (base, id) = local_client(&book, &local).await?;
            return login(mode, base, username, no_device, book, local, &id).await;
        }
        other => other,
    };
    let local =
        requests::local_account(&book, instance.as_deref(), account.as_deref(), true, None)?;
    let client = restored(&book, &local).await?;
    let user = client.account().await.map_err(fail)?;
    eprintln!("Account {} on {}", name(&user.username), client.origin());
    match command {
        Command::Apps(Apps::EncryptedAccess { app }) => {
            drop(book);
            let device = client.approved_encryption().await.map_err(fail)?;
            let outcome = authorize(&device, &app).await;
            device.close().await;
            outcome
        }
        Command::Account(Account::Logout) => {
            if input("Type logout to sign out of this session.")? != "logout" {
                return Err(Exit::Cancelled);
            }
            client.sign_out().await.map_err(fail)?;
            let offline = offline::purge(&local);
            let plugins = plugin::purge(&local);
            if let Some(id) = local.id {
                book.remove(&id)?;
            }
            if offline.is_err() || plugins.is_err() {
                eprintln!("Signed out. Some offline copies or local plugins could not be removed.");
                return Err(Exit::Partial);
            }
            eprintln!("Signed out.");
            Ok(())
        }
        _ => Err(Exit::Usage),
    }
}

fn main() -> ExitCode {
    #[cfg(feature = "serve")]
    if env::args_os().nth(1).is_some_and(|arg| arg == "serve") {
        // Give the host exactly the same parser and runtime as the server binary.
        // Never consult a client's account, credentials or data folder for this path.
        let args = std::iter::once("rchat-cli serve".into())
            .chain(env::args_os().skip(2))
            .collect();
        return rchat_server::cli::run_with_web(args, web::hosted).unwrap_or_else(|e| {
            eprintln!("{e}");
            ExitCode::FAILURE
        });
    }
    if env::args_os().len() == 3
        && env::args_os().nth(1).is_some_and(|a| a == "help")
        && let Some(topic) = env::args_os().nth(2).and_then(|a| docs::topic(a.to_str()?))
    {
        println!("{topic}");
        return ExitCode::SUCCESS;
    }
    if env::args_os().len() == 1 {
        if interactive()
            && io::stdout().is_terminal()
            && env::var_os("RCHAT_TOKEN").is_none()
            && env::var_os("RCHAT_TOKEN_FILE").is_none()
            && let Ok(options) = Options::try_parse_from(["rchat-cli", "tui"])
            && let Ok(root) = directory(options.data_dir.clone())
            && root.join("book.json").is_file()
            && LocalBook::open(&root).is_ok_and(|book| !book.list().is_empty())
        {
            return main_client(options);
        }
        let _ = Options::command().print_help();
        return ExitCode::SUCCESS;
    }
    // Clap cannot look up external subcommands on its own. Translate the help
    // spelling to the operation's own parser without opening client storage.
    let parsed = if env::args_os().len() == 4
        && env::args_os().nth(1).is_some_and(|arg| arg == "help")
        && let Some(group) = env::args_os().nth(2).and_then(|arg| arg.into_string().ok())
        && (matches!(group.as_str(), "api" | "admin") || actions::GROUPS.contains(&group.as_str()))
        && let Some(operation) = env::args_os().nth(3).and_then(|arg| arg.into_string().ok())
        && !operation.starts_with('-')
    {
        Options::try_parse_from(["rchat-cli", &group, &operation, "--help"])
    } else {
        Options::try_parse()
    };
    let options = match parsed {
        Ok(options) => options,
        Err(e) if !e.use_stderr() => e.exit(),
        Err(_) => {
            eprintln!("Invalid command. Run rchat-cli --help.");
            return ExitCode::from(Exit::Usage as u8);
        }
    };
    #[cfg(feature = "serve")]
    if matches!(options.command, Command::Serve { .. }) {
        eprintln!(
            "Use rchat-cli serve followed by server options. Client options do not apply to the host."
        );
        return ExitCode::from(Exit::Usage as u8);
    }
    main_client(options)
}

#[tokio::main(flavor = "current_thread")]
async fn main_client(options: Options) -> ExitCode {
    ExitCode::from(match run(options).await {
        Ok(()) => Exit::Ok as u8,
        Err(code) => code as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_follow_notifications_require_an_explicit_opt_in() {
        let parse = |args: &[&str]| {
            Options::try_parse_from(
                ["rchat-cli", "inbox"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        assert!(matches!(
            parse(&[]).unwrap().command,
            Command::View(views::View::Inbox { include: None, .. })
        ));
        assert!(parse(&["--include", "follows", "--kind", "following", "--unread"]).is_ok());
        assert!(parse(&["--include", "all"]).is_err());
        assert!(parse(&["--kind", "following"]).is_err());
        assert!(parse(&["--server", "garden", "--dms"]).is_err());
    }

    #[test]
    fn selection_requires_deliberate_unambiguous_input() {
        assert_eq!(select("2, 1", 2, false), Ok(vec![0, 1]));
        assert_eq!(select("", 2, true), Err(Exit::Cancelled));
        for line in ["none", "0", "3", "1,1", "1,", "-1", "all"] {
            assert_eq!(select(line, 2, false), Err(Exit::Usage));
        }
        assert_eq!(select("none", 0, true), Ok(vec![]));
        assert!(!name("bad\x1b[2J\n\u{202e}").contains(['\x1b', '\n', '\u{202e}']));
    }

    #[test]
    fn encrypted_access_never_accepts_secrets_or_confirmation_on_the_command_line() {
        let args = ["rchat-cli", "apps", "encrypted-access", "Pixel Board"];
        assert!(Options::try_parse_from(args).is_ok());
        for flag in ["--token=private", "--password=private", "--yes"] {
            assert!(Options::try_parse_from(args.into_iter().chain([flag])).is_err());
        }
    }
}
