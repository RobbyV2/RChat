#![forbid(unsafe_code)]
//! Interactive management of encrypted application access with a local device.
use clap::{Parser, Subcommand};
use console::Term;
use rchat_cli_core::{
    Exit,
    clean::{Mode, text},
    exit_for,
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
    about = "Manage encrypted access on this RChat device"
)]
struct Options {
    /// Host or origin of the RChat account.
    #[arg(long, env = "RCHAT_CLI_INSTANCE", global = true)]
    instance: Option<String>,
    /// Private RChat client data folder. Use a different folder for each account on a site.
    #[arg(long, env = "RCHAT_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up or sign out of this device.
    #[command(subcommand)]
    Account(Account),
    /// Manage connected applications.
    #[command(subcommand)]
    Apps(Apps),
}

#[derive(Subcommand)]
enum Account {
    /// Sign in and set up the local encryption device.
    Login { username: String },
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

async fn login(base: Client, username: String) -> Result<()> {
    eprintln!("Signing in as {} on {}", name(&username), base.origin());
    if let Some(saved) = base.restore_session().await.map_err(fail)? {
        match saved.account().await {
            Ok(user) if user.username == username => return enroll(saved, None).await,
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
    let signed = base
        .sign_in(&username, secret("Password  ")?, |_| async {
            let proof = secret("Authenticator code or recovery code  ").ok()?;
            Some(if proof.expose().bytes().all(|b| b.is_ascii_digit()) {
                SecondFactor::Code(proof)
            } else {
                SecondFactor::RecoveryCode(proof)
            })
        })
        .await
        .map_err(fail)?;
    if signed.user.username != username.to_lowercase() {
        let _ = signed.client.sign_out().await;
        eprintln!("The account name did not match. Enter the exact username.");
        return Err(Exit::Refused);
    }
    signed.client.save_session().await.map_err(fail)?;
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
    let mut device = client.encryption("rchat-cli", proof).await.map_err(fail)?;
    if let Some(approval) = device.approval() {
        eprintln!(
            "Paste the private approval request into RChat on another approved device of yours. Do not share it with an application."
        );
        if input("Type show to display it here, or press Enter to cancel.")? != "show" {
            return Err(Exit::Cancelled);
        }
        eprintln!("{}", name(approval.qr.expose()));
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

async fn run(options: Options) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        eprintln!("A full session and encryption approvals require an interactive terminal.");
        return Err(Exit::SignIn);
    }
    if env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some() {
        eprintln!("Personal tokens cannot manage encryption devices.");
        return Err(Exit::Refused);
    }
    let dir = options
        .data_dir
        .or_else(|| env::home_dir().map(|h| h.join(".rchat-cli")))
        .ok_or(Exit::Usage)?;
    let site = match options.instance {
        Some(site) => site,
        None => input("RChat instance host")?,
    };
    let base = Client::builder(site).data_dir(dir).build().map_err(fail)?;
    if let Command::Account(Account::Login { username }) = options.command {
        return login(base, username).await;
    }
    let client = base.restore_session().await.map_err(fail)?.ok_or_else(|| {
        eprintln!("Sign in first with rchat-cli account login <username>.");
        Exit::SignIn
    })?;
    let user = client.account().await.map_err(fail)?;
    eprintln!("Account {} on {}", name(&user.username), client.origin());
    if let Command::Apps(Apps::EncryptedAccess { app }) = options.command {
        let device = client.approved_encryption().await.map_err(fail)?;
        let outcome = authorize(&device, &app).await;
        device.close().await;
        outcome
    } else {
        if input("Type logout to sign out of this session.")? != "logout" {
            return Err(Exit::Cancelled);
        }
        client.sign_out().await.map_err(fail)?;
        eprintln!("Signed out.");
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    ExitCode::from(match run(Options::parse()).await {
        Ok(()) => Exit::Ok as u8,
        Err(code) => code as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
